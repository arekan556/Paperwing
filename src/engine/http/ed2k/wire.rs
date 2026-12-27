//! eDonkey and eMule TCP frames. The length counts the opcode and the
//! on-wire body. Only the body is zlib encoded in a packed frame.
//! Callers own deadlines and must drop the socket on cancellation or error.
use anyhow::{Context, Result, bail, ensure};
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use std::net::{Ipv4Addr, SocketAddrV4};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

const PACKED: u8 = 0xd4;
const MAX_LENGTH: usize = 2 * 1024 * 1024;

#[derive(Debug)]
pub(super) struct Packet {
    /// Preserve the wire ID. Servers and peers interpret packed opcodes differently.
    pub protocol: u8,
    pub opcode: u8,
    pub body: Vec<u8>,
}

fn check_protocol(protocol: u8) -> Result<()> {
    ensure!(
        matches!(protocol, 0xe3 | 0xc5 | PACKED),
        "不支持的 eD2k 协议"
    );
    Ok(())
}

pub(super) async fn send(
    stream: &mut TcpStream,
    protocol: u8,
    opcode: u8,
    body: &[u8],
) -> Result<()> {
    check_protocol(protocol)?;
    ensure!(body.len() < MAX_LENGTH, "eD2k 数据包过大");
    let capacity = if protocol == PACKED {
        MAX_LENGTH
    } else {
        body.len() + 1
    };
    let mut frame = Vec::with_capacity(5 + capacity);
    frame.extend_from_slice(&[protocol, 0, 0, 0, 0, opcode]);
    if protocol == PACKED {
        let mut encoder = Compress::new(Compression::fast(), true);
        let status = encoder.compress_vec(body, &mut frame, FlushCompress::Finish)?;
        ensure!(
            status == Status::StreamEnd && frame.len() <= MAX_LENGTH + 5,
            "eD2k 压缩包过大"
        );
    } else {
        frame.extend_from_slice(body);
    }
    let len = (frame.len() - 5) as u32;
    frame[1..5].copy_from_slice(&len.to_le_bytes());
    stream
        .write_all(&frame)
        .await
        .context("发送 eD2k 数据包失败")
}

pub(super) async fn recv(stream: &mut TcpStream) -> Result<Packet> {
    let mut header = [0; 5];
    stream
        .read_exact(&mut header)
        .await
        .context("读取 eD2k 包头失败")?;
    let [protocol, a, b, c, d] = header;
    check_protocol(protocol)?;
    let len = u32::from_le_bytes([a, b, c, d]) as usize;
    ensure!((1..=MAX_LENGTH).contains(&len), "eD2k 数据包长度无效");
    let opcode = stream.read_u8().await.context("读取 eD2k 操作码失败")?;
    let mut body = vec![0; len - 1];
    stream
        .read_exact(&mut body)
        .await
        .context("eD2k 数据包不完整")?;
    if protocol == PACKED {
        body = unpack(&body)?;
    }
    Ok(Packet {
        protocol,
        opcode,
        body,
    })
}

fn unpack(packed: &[u8]) -> Result<Vec<u8>> {
    // Require a complete zlib stream, including its checksum. A read-to-EOF
    // decoder may also stop at EOF when the trailer has been truncated.
    let mut decoder = Decompress::new(true);
    let mut body = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let start = decoder.total_in() as usize;
        let status = decoder
            .decompress(&packed[start..], &mut chunk, FlushDecompress::None)
            .context("eD2k 压缩包损坏")?;
        let len = decoder.total_out() as usize;
        ensure!(len < MAX_LENGTH, "eD2k 数据解压后过大");
        let produced = len - body.len();
        body.extend_from_slice(&chunk[..produced]);
        let end = decoder.total_in() as usize;
        if status == Status::StreamEnd {
            ensure!(end == packed.len(), "eD2k 压缩包包含多余数据");
            return Ok(body);
        }
        ensure!(end > start || produced > 0, "eD2k 压缩包不完整");
    }
}

/// Discovery results are untrusted. Exclude non-unicast and IANA special-use
/// ranges, including carrier NAT, benchmarks, documentation and anycast.
pub(super) fn public_peer(addr: SocketAddrV4) -> bool {
    if addr.port() == 0 {
        return false;
    }
    let ip = addr.ip();
    if cfg!(test) && *ip == Ipv4Addr::LOCALHOST {
        return true;
    }
    !ip.is_loopback()
        && !ip.is_private()
        && !ip.is_link_local()
        && !ip.is_documentation()
        && !matches!(
            ip.octets(),
            [0 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [192, 0, 0, _]
                | [192, 31, 196, _]
                | [192, 52, 193, _]
                | [192, 88, 99, _]
                | [192, 175, 48, _]
                | [198, 18 | 19, ..]
        )
}

// Use the original length-prefixed numeric names before negotiating features.
pub(super) fn tag_u32(out: &mut Vec<u8>, id: u8, value: u32) {
    out.extend_from_slice(&[0x03, 1, 0, id]);
    out.extend_from_slice(&value.to_le_bytes());
}

pub(super) fn tag_string(out: &mut Vec<u8>, id: u8, value: &str) -> Result<()> {
    let len = u16::try_from(value.len()).context("eD2k 字符串过长")?;
    out.extend_from_slice(&[0x02, 1, 0, id]);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(value.as_bytes());
    Ok(())
}

fn take<'a>(input: &mut &'a [u8], len: usize) -> Result<&'a [u8]> {
    let (data, rest) = input.split_at_checked(len).context("eD2k 标签不完整")?;
    *input = rest;
    Ok(data)
}

fn take_u16(input: &mut &[u8]) -> Result<usize> {
    Ok(u16::from_le_bytes(take(input, 2)?.try_into()?) as usize)
}

/// Read exactly one tag. Only integer values with a numeric ID are returned.
/// Other names/values are skipped in place, without allocating from peer lengths.
pub(super) fn read_tag_u64(input: &mut &[u8]) -> Result<Option<(u8, u64)>> {
    let raw = take(input, 1)?[0];
    let name_len = if raw & 0x80 != 0 { 1 } else { take_u16(input)? };
    ensure!(name_len > 0, "eD2k 标签名称为空");
    let name = take(input, name_len)?;
    let kind = raw & 0x7f;
    let len = match kind {
        0x01 => 16,
        0x02 => take_u16(input)?,
        0x03 | 0x04 => 4,
        0x05 | 0x09 => 1,
        0x06 => take_u16(input)? / 8 + 1,
        0x07 => u32::from_le_bytes(take(input, 4)?.try_into()?) as usize,
        0x08 => 2,
        0x0a => take(input, 1)?[0] as usize,
        0x0b => 8,
        0x11..=0x20 => (kind - 0x10) as usize,
        _ => bail!("无法确定 eD2k 标签长度"),
    };
    let value = take(input, len)?;
    if name_len != 1 || !matches!(kind, 0x03 | 0x08 | 0x09 | 0x0b) {
        return Ok(None);
    }
    let mut integer = [0; 8];
    integer[..len].copy_from_slice(value);
    Ok(Some((name[0], u64::from_le_bytes(integer))))
}

pub(super) fn skip_tag(input: &mut &[u8]) -> Result<()> {
    read_tag_u64(input).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use std::io::Write;
    use tokio::net::TcpListener;

    async fn sockets() -> Result<(TcpStream, TcpStream)> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let (tx, (rx, _)) = tokio::try_join!(TcpStream::connect(addr), listener.accept())?;
        Ok((tx, rx))
    }

    #[tokio::test]
    async fn writes_exact_frames_and_rejects_invalid_sends_before_writing() -> Result<()> {
        let (mut tx, mut rx) = sockets().await?;
        assert!(send(&mut tx, 0x00, 1, &[]).await.is_err());
        assert!(send(&mut tx, 0xe3, 1, &vec![0; MAX_LENGTH]).await.is_err());
        send(&mut tx, 0xe3, 0x01, &[0x10, 0x20]).await?;
        send(&mut tx, 0xc5, 0x55, &[]).await?;
        tx.shutdown().await?;
        let mut raw = Vec::new();
        rx.read_to_end(&mut raw).await?;
        assert_eq!(raw, [0xe3, 3, 0, 0, 0, 1, 16, 32, 0xc5, 1, 0, 0, 0, 0x55]);
        Ok(())
    }

    #[tokio::test]
    async fn receives_split_headers_bodies_and_consecutive_frames() -> Result<()> {
        let (mut tx, mut rx) = sockets().await?;
        let producer = async {
            tx.write_all(&[0xe3, 3]).await?;
            tokio::task::yield_now().await;
            tx.write_all(&[0, 0, 0, 0x33, 9]).await?;
            tokio::task::yield_now().await;
            tx.write_all(&[8, 0xc5, 1, 0, 0, 0, 0x22]).await?;
            tx.shutdown().await?;
            Ok::<_, anyhow::Error>(())
        };
        let ((), first) = tokio::try_join!(producer, recv(&mut rx))?;
        assert_eq!(
            (first.protocol, first.opcode, first.body),
            (0xe3, 0x33, vec![9, 8])
        );
        let next = recv(&mut rx).await?;
        assert_eq!(
            (next.protocol, next.opcode, next.body),
            (0xc5, 0x22, vec![])
        );
        Ok(())
    }

    #[tokio::test]
    async fn rejects_unknown_truncated_and_oversized_frames() -> Result<()> {
        let cases: &[&[u8]] = &[
            &[0x42, 1, 0, 0, 0, 0],
            &[0xe3, 0, 0, 0, 0],
            &[0xe3, 1, 0, 0x20, 0],
            &[0xc5, 255, 255, 255, 255],
            &[0xe3, 2],
            &[0xe3, 1, 0, 0, 0],
            &[0xe3, 3, 0, 0, 0, 1, 9],
            &[PACKED, 1, 0, 0, 0, 1],
        ];
        for bytes in cases {
            let (mut tx, mut rx) = sockets().await?;
            tx.write_all(bytes).await?;
            tx.shutdown().await?;
            assert!(recv(&mut rx).await.is_err(), "{bytes:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn packed_keeps_opcode_in_clear_and_accepts_the_limit() -> Result<()> {
        let (mut tx, mut rx) = sockets().await?;
        // An independent zlib stream for "hello", prefixed by a clear opcode.
        tx.write_all(&[
            PACKED, 14, 0, 0, 0, 0x42, 0x78, 0x9c, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00, 0x06,
            0x2c, 0x02, 0x15,
        ])
        .await?;
        let p = recv(&mut rx).await?;
        assert_eq!((p.protocol, p.opcode), (PACKED, 0x42));
        assert_eq!(p.body, b"hello");
        let data = vec![3; MAX_LENGTH - 1];
        let ((), p) = tokio::try_join!(send(&mut tx, PACKED, 7, &data), recv(&mut rx))?;
        assert_eq!((p.protocol, p.opcode), (PACKED, 7));
        assert_eq!(p.body, data);
        Ok(())
    }

    #[test]
    fn packed_requires_one_complete_valid_bounded_stream() -> Result<()> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(b"payload")?;
        let mut packed = encoder.finish()?;
        for n in 0..packed.len() {
            assert!(unpack(&packed[..n]).is_err(), "prefix {n}");
        }
        assert!(unpack(&packed.repeat(2)).is_err());
        *packed.last_mut().unwrap() ^= 1;
        assert!(unpack(&packed).is_err());
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&vec![0; MAX_LENGTH])?;
        assert!(unpack(&encoder.finish()?).is_err());
        Ok(())
    }

    #[test]
    fn tags_preserve_utf8_lengths_and_numeric_values() -> Result<()> {
        let mut tags = Vec::new();
        tag_string(&mut tags, 1, "隼")?;
        tag_u32(&mut tags, 0x11, 60);
        assert_eq!(
            tags,
            [2, 1, 0, 1, 3, 0, 0xe9, 0x9a, 0xbc, 3, 1, 0, 17, 60, 0, 0, 0]
        );
        assert!(tag_string(&mut tags, 1, &"x".repeat(65536)).is_err());
        let mut input = tags.as_slice();
        skip_tag(&mut input)?;
        assert_eq!(read_tag_u64(&mut input)?, Some((17, 60)));
        assert!(input.is_empty());
        let mut input = &[
            0x89, 8, 9, 0x88, 2, 0x34, 0x12, 0x8b, 1, 0, 0, 0, 0, 1, 0, 0, 0,
        ][..];
        assert_eq!(read_tag_u64(&mut input)?, Some((8, 9)));
        assert_eq!(read_tag_u64(&mut input)?, Some((2, 0x1234)));
        assert_eq!(read_tag_u64(&mut input)?, Some((1, 1 << 32)));
        assert!(input.is_empty());
        Ok(())
    }

    #[test]
    fn skips_named_and_compact_tags_without_losing_alignment() -> Result<()> {
        let tags: &[&[u8]] = &[
            &[3, 2, 0, b'a', b'b', 1, 2, 3, 4],
            &[0x86, 1, 8, 0, 1, 2],
            &[0x87, 2, 3, 0, 0, 0, 4, 5, 6],
            &[0x8a, 3, 2, 1, 2],
            &[0x93, 4, b'a', b'b', b'c'],
        ];
        for tag in tags {
            for n in 0..tag.len() {
                assert!(skip_tag(&mut &tag[..n]).is_err());
            }
            let mut input = *tag;
            assert_eq!(read_tag_u64(&mut input)?, None);
            assert!(input.is_empty());
        }
        assert!(skip_tag(&mut &[0xff, 1][..]).is_err());
        assert!(skip_tag(&mut &[0x87, 1, 255, 255, 255, 255][..]).is_err());
        Ok(())
    }

    #[test]
    fn filters_special_ipv4_ranges_and_zero_ports() {
        for ip in [
            "0.0.0.1",
            "10.0.0.1",
            "100.64.0.0",
            "100.127.255.255",
            "127.0.0.2",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.1",
            "192.0.2.1",
            "192.88.99.2",
            "192.168.0.1",
            "198.18.0.1",
            "198.19.255.255",
            "198.51.100.2",
            "203.0.113.3",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
        ] {
            assert!(
                !public_peer(SocketAddrV4::new(ip.parse().unwrap(), 4662)),
                "{ip}"
            );
        }
        for ip in [
            "8.8.8.8",
            "100.63.255.255",
            "100.128.0.0",
            "172.32.0.1",
            "127.0.0.1",
        ] {
            let addr = ip.parse().unwrap();
            assert!(public_peer(SocketAddrV4::new(addr, 4662)), "{ip}");
            assert!(!public_peer(SocketAddrV4::new(addr, 0)));
        }
    }
}
