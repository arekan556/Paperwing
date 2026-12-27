//! Update payloads. A magic tag and exactly one zlib stream, all integers LE u32.
//! PFF1 = target size, bytes. PFD1 = base size, target size, operations.
//! Each operation is a tag byte, length, optional base offset and optional data.
//! The signed manifest authenticates the payload, base and reconstructed bytes.

use anyhow::{Context, Result, ensure};
use flate2::{Compression, Decompress, FlushDecompress, Status, write::ZlibEncoder};
use std::io::{self, BufReader, Read, Write};

const MAX_SIZE: usize = 192 << 20;
const MAX_WIRE: usize = 196 << 20;
// At most 3.375 MiB of instruction headers, even for adversarial inputs.
const MAX_OPS: usize = 384 << 10;
const FULL: &[u8; 4] = b"PFF1";
const DELTA: &[u8; 4] = b"PFD1";
const LITERAL: u8 = 0;
const COPY: u8 = 1;
const DIFF: u8 = 2;

type Encoder = ZlibEncoder<Vec<u8>>;

fn finish(encoder: Encoder) -> Result<Vec<u8>> {
    let bytes = encoder.finish()?;
    ensure!(bytes.len() <= MAX_WIRE, "更新包超过大小限制");
    Ok(bytes)
}

pub fn full_encode(target: &[u8]) -> Result<Vec<u8>> {
    ensure!(target.len() <= MAX_SIZE, "新版本超过大小限制");
    let mut out = Encoder::new(FULL.to_vec(), Compression::default());
    out.write_all(&(target.len() as u32).to_le_bytes())?;
    out.write_all(target)?;
    finish(out)
}

fn literal(out: &mut Encoder, bytes: &[u8]) -> Result<()> {
    if !bytes.is_empty() {
        out.write_all(&[LITERAL])?;
        out.write_all(&(bytes.len() as u32).to_le_bytes())?;
        out.write_all(bytes)?;
    }
    Ok(())
}

fn matched(out: &mut Encoder, base: &[u8], at: usize, bytes: &[u8]) -> Result<()> {
    let original = &base[at..at + bytes.len()];
    let op = if bytes == original { COPY } else { DIFF };
    out.write_all(&[op])?;
    out.write_all(&(bytes.len() as u32).to_le_bytes())?;
    out.write_all(&(at as u32).to_le_bytes())?;
    if op == DIFF {
        // PE relocations tend to change only a few bytes at regular intervals.
        let mut buf = [0u8; 8192];
        for (new, old) in bytes.chunks(buf.len()).zip(original.chunks(buf.len())) {
            for (i, (&a, &b)) in new.iter().zip(old).enumerate() {
                buf[i] = a.wrapping_sub(b);
            }
            out.write_all(&buf[..new.len()])?;
        }
    }
    Ok(())
}

// Index a sample of the base, scan every target byte to handle unaligned shifts.
// Two candidates per bucket keep both work and memory bounded (32 MiB maximum).
const STRIDE: usize = 16;
const MIN_MATCH: usize = 16;
const EMPTY: u32 = u32::MAX;

fn bucket(bytes: &[u8], mask: usize) -> usize {
    let word = u64::from_le_bytes(bytes[..8].try_into().unwrap());
    let mixed = (word ^ (word >> 32)).wrapping_mul(0x9e3779b97f4a7c15);
    (mixed >> 32) as usize & mask
}

fn match_len(a: &[u8], b: &[u8], aligned: bool) -> usize {
    let n = a.len().min(b.len());
    if n < MIN_MATCH || (!aligned && a[..8] != b[..8]) {
        return 0;
    }
    // The predicted offset can match even when every eight-byte anchor
    // contains a relocation. Other candidates must first confirm their hash.
    let mut end = 0;
    for (x, y) in a.as_chunks::<32>().0.iter().zip(b.as_chunks::<32>().0) {
        if x != y && x.iter().zip(y).filter(|(p, q)| p == q).count() < 18 {
            break;
        }
        end += 32;
    }
    while end < n && a[end] == b[end] {
        end += 1;
    }
    end
}

pub fn make(base: &[u8], target: &[u8]) -> Result<Vec<u8>> {
    ensure!(base.len().max(target.len()) <= MAX_SIZE, "版本超过大小限制");
    let mut out = Encoder::new(DELTA.to_vec(), Compression::default());
    out.write_all(&(base.len() as u32).to_le_bytes())?;
    out.write_all(&(target.len() as u32).to_le_bytes())?;

    let slots = base.len().div_ceil(STRIDE).next_power_of_two().min(1 << 22);
    let mut index = vec![[EMPTY; 2]; slots];
    for (i, bytes) in base.as_chunks::<STRIDE>().0.iter().enumerate() {
        let pair = &mut index[bucket(bytes, slots - 1)];
        let at = (i * STRIDE) as u32;
        if pair[0] == EMPTY {
            pair[0] = at;
        } else {
            pair[1] = at;
        }
    }

    let (mut old, mut from, mut pos, mut ops) = (0, 0, 0, 0);
    while pos + MIN_MATCH <= target.len() && ops + 2 < MAX_OPS {
        let rest = &target[pos..];
        let [first, last] = index[bucket(rest, slots - 1)];
        let (mut at, mut len) = (0, 0);
        let predicted = old + (pos - from);
        for candidate in [predicted, first as usize, last as usize] {
            if candidate < base.len() {
                let n = match_len(&base[candidate..], rest, candidate == predicted);
                if n > len {
                    (at, len) = (candidate, n);
                    if len >= 1024 {
                        break;
                    }
                }
            }
        }
        if len < MIN_MATCH {
            pos += 1;
            continue;
        }
        // Include any matching bytes before the sampled anchor.
        let mut start = pos;
        while start > from && at > 0 && base[at - 1] == target[start - 1] {
            at -= 1;
            start -= 1;
        }
        if start > from {
            literal(&mut out, &target[from..start])?;
            ops += 1;
        }
        pos += len;
        matched(&mut out, base, at, &target[start..pos])?;
        ops += 1;
        old = at + (pos - start);
        from = pos;
    }
    literal(&mut out, &target[from..])?;
    finish(out)
}

// A normal EOF is insufficient: require the end marker and checksum, and
// reject concatenated streams. Never decompress an entire instruction stream
// into a secondary buffer.
struct Stream<'a> {
    codec: Decompress,
    data: &'a [u8],
    done: bool,
}

impl Read for Stream<'_> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        while !self.done && !dst.is_empty() {
            let start = self.codec.total_in() as usize;
            let written = self.codec.total_out();
            let status = self
                .codec
                .decompress(&self.data[start..], dst, FlushDecompress::None)?;
            self.done = status == Status::StreamEnd;
            let end = self.codec.total_in() as usize;
            if self.done && end != self.data.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "更新包包含多余数据",
                ));
            }
            let n = (self.codec.total_out() - written) as usize;
            if n != 0 || self.done {
                return Ok(n);
            }
            if end == start {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        Ok(0)
    }
}

fn read_size(src: &mut impl Read) -> io::Result<usize> {
    let mut buf = [0; 4];
    src.read_exact(&mut buf)?;
    Ok(u32::from_le_bytes(buf) as usize)
}

fn decode(base: Option<&[u8]>, payload: &[u8], size: usize) -> Result<Vec<u8>> {
    ensure!(
        size <= MAX_SIZE && payload.len() <= MAX_WIRE,
        "更新包超过大小限制"
    );
    let magic = if base.is_some() { DELTA } else { FULL };
    let data = payload.strip_prefix(magic).context("无效的更新包格式")?;
    let mut src = BufReader::new(Stream {
        codec: Decompress::new(true),
        data,
        done: false,
    });
    if let Some(base) = base {
        ensure!(
            base.len() <= MAX_SIZE && read_size(&mut src)? == base.len(),
            "增量包与当前版本不匹配"
        );
    }
    ensure!(read_size(&mut src)? == size, "更新包目标大小不匹配");
    let mut out = Vec::new();
    out.try_reserve_exact(size)?;
    if let Some(base) = base {
        let mut ops = 0;
        while out.len() < size {
            ops += 1;
            ensure!(ops <= MAX_OPS, "增量包指令过多");
            let mut tag = [0];
            src.read_exact(&mut tag)?;
            let len = read_size(&mut src)?;
            ensure!(len > 0 && len <= size - out.len(), "增量包指令长度无效");
            let start = out.len();
            match tag[0] {
                LITERAL => {
                    out.resize(start + len, 0);
                    src.read_exact(&mut out[start..])?;
                }
                COPY | DIFF => {
                    let at = read_size(&mut src)?;
                    let end = at.checked_add(len).context("增量包偏移溢出")?;
                    let bytes = base.get(at..end).context("增量包引用越界")?;
                    if tag[0] == COPY {
                        out.extend_from_slice(bytes);
                    } else {
                        out.resize(start + len, 0);
                        src.read_exact(&mut out[start..])?;
                        for (value, &old) in out[start..].iter_mut().zip(bytes) {
                            *value = value.wrapping_add(old);
                        }
                    }
                }
                _ => anyhow::bail!("未知的增量包指令"),
            }
        }
    } else {
        out.resize(size, 0);
        src.read_exact(&mut out)?;
    }
    ensure!(src.read(&mut [0])? == 0, "更新包包含多余指令或数据");
    Ok(out)
}

pub fn apply(base: &[u8], patch: &[u8], expected_size: usize) -> Result<Vec<u8>> {
    decode(Some(base), patch, expected_size)
}

pub fn full_decode(full: &[u8], expected_size: usize) -> Result<Vec<u8>> {
    decode(None, full, expected_size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(n: usize, mut seed: u32) -> Vec<u8> {
        (0..n)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as u8
            })
            .collect()
    }

    fn round_trip(base: &[u8], target: &[u8]) -> (usize, usize) {
        let patch = make(base, target).unwrap();
        let full = full_encode(target).unwrap();
        assert_eq!(patch, make(base, target).unwrap());
        assert_eq!(apply(base, &patch, target.len()).unwrap(), target);
        assert_eq!(full_decode(&full, target.len()).unwrap(), target);
        (patch.len(), full.len())
    }

    #[test]
    fn handles_empty_small_repeated_and_unrelated_inputs() {
        for len in [0, 1, 7, 8, 15, 16, 17, 31, 32, 33, 8192, 65_537] {
            let base = sample(len, 1);
            round_trip(&base, &base);
            round_trip(&[], &base);
            round_trip(&base, &[]);
            round_trip(&base, &sample(len, 9));
        }
        round_trip(&[255; 100_000], &[255; 80_000]);
    }

    #[test]
    fn compact_after_unaligned_moves_inserts_deletions_and_relocations() {
        let base = sample(256 << 10, 7);
        let mut target = [b"new header".as_slice(), &base[100_053..], &base[7..99_997]].concat();
        for byte in target.iter_mut().skip(26).step_by(19) {
            *byte = byte.wrapping_add(129);
        }
        let (patch, full) = round_trip(&base, &target);
        assert!(patch < full / 8, "{patch} vs {full}");
    }

    #[test]
    fn rejects_truncation_bad_checksum_appended_bytes_and_concatenated_streams() {
        let base = sample(512, 123);
        let target = [&base[..200], b"changed", &base[201..]].concat();
        for (old, payload) in [
            (Some(base.as_slice()), make(&base, &target).unwrap()),
            (None, full_encode(&target).unwrap()),
        ] {
            for i in 0..payload.len() {
                assert!(
                    decode(old, &payload[..i], target.len()).is_err(),
                    "accepted {i}/{}",
                    payload.len()
                );
            }
            for suffix in [b"\0".as_slice(), &payload[4..]] {
                let bad = [payload.as_slice(), suffix].concat();
                assert!(decode(old, &bad, target.len()).is_err());
            }
            assert!(decode(old, &payload, target.len() + 1).is_err());
            assert!(decode(old, &payload, usize::MAX).is_err());
            let mut bad = payload;
            *bad.last_mut().unwrap() ^= 1;
            assert!(decode(old, &bad, target.len()).is_err());
        }
    }

    fn forged(magic: &[u8; 4], sizes: &[u32], bytes: &[u8]) -> Vec<u8> {
        let mut out = Encoder::new(magic.to_vec(), Compression::fast());
        for n in sizes {
            out.write_all(&n.to_le_bytes()).unwrap();
        }
        out.write_all(bytes).unwrap();
        finish(out).unwrap()
    }

    #[test]
    fn rejects_invalid_base_lengths_operations_offsets_and_overruns() {
        let payload = make(b"base", b"x").unwrap();
        assert!(apply(b"", &payload, 1).is_err());
        assert!(full_decode(&payload, 1).is_err());
        for cmd in [
            [LITERAL, 0, 0, 0, 0].as_slice(),
            &[LITERAL, 1, 0, 0, 0],
            &[LITERAL, 1, 0, 0, 0, 1, 2],
            &[LITERAL, 255, 255, 255, 255],
            &[COPY, 1, 0, 0, 0, 255, 255, 255, 255],
            &[COPY, 1, 0, 0, 0, 4, 0, 0, 0],
            &[DIFF, 1, 0, 0, 0, 0, 0, 0, 0],
            &[99, 1, 0, 0, 0, 0],
        ] {
            assert!(
                apply(b"base", &forged(DELTA, &[4, 1], cmd), 1).is_err(),
                "{cmd:?}"
            );
        }
    }

    #[test]
    fn bounds_expansion_and_command_count() {
        let excess = forged(FULL, &[1], &vec![0; 1 << 20]);
        assert!(full_decode(&excess, 1).is_err());
        let n = MAX_OPS + 1;
        let bytes = [LITERAL, 1, 0, 0, 0, 0].repeat(n);
        assert!(apply(&[], &forged(DELTA, &[0, n as u32], &bytes), n).is_err());
    }

    #[test]
    fn handles_dense_relocations_without_a_single_unchanged_anchor() {
        let base = sample(128 << 10, 13);
        let mut target = base.clone();
        for byte in target.iter_mut().step_by(5) {
            *byte = byte.wrapping_sub(1);
        }
        let (patch, full) = round_trip(&base, &target);
        assert!(patch < full / 32, "{patch} vs {full}");
    }

    #[test]
    fn explicit_commands_preserve_wrapping_math_and_order() {
        // A fixed v1 stream independent of the encoder's matching heuristics.
        let commands = [
            LITERAL, 1, 0, 0, 0, 5, COPY, 2, 0, 0, 0, 1, 0, 0, 0, DIFF, 2, 0, 0, 0, 0, 0, 0, 0, 1,
            255,
        ];
        let patch = forged(DELTA, &[3, 5], &commands);
        assert_eq!(apply(&[255, 0, 8], &patch, 5).unwrap(), [5, 0, 8, 0, 255]);
    }
}
