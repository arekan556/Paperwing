//! Kad2 field layouts cross-checked against the aMule Kad UDP listener and
//! eMule opcodes.h. Only node lookup and file-source requests are emitted.
use super::{CONTACT_BYTES, Node, node, public, read, wire};
use crate::ed2k::FileLink;
use flate2::{Decompress, FlushDecompress, Status};
use std::{
    borrow::Cow,
    net::{Ipv4Addr, SocketAddrV4},
};

const KAD: u8 = 0xe4;
const PACKED: u8 = 0xe5;
const FIND_NODE: u8 = 11;
const MAX_BODY: usize = 16 * 1024;

// The raw file hash is big endian. Kad serializes the most significant
// 32-bit word first, with little-endian bytes inside each word.
fn swap_words(mut bytes: [u8; 16]) -> [u8; 16] {
    for word in bytes.as_chunks_mut::<4>().0 {
        word.reverse();
    }
    bytes
}

pub(super) struct Target {
    key: [u8; 16],
    size: u64,
}

impl Target {
    pub(super) fn new(file: &FileLink) -> Self {
        Self {
            key: swap_words(file.hash),
            size: file.size,
        }
    }

    pub(super) fn lookup(&self, node: Node) -> Vec<u8> {
        let mut bytes = vec![KAD, 0x21, FIND_NODE];
        bytes.extend(self.key);
        bytes.extend(node.id);
        bytes
    }

    pub(super) fn search(&self) -> Vec<u8> {
        let mut bytes = vec![KAD, 0x34];
        bytes.extend(self.key);
        bytes.extend([0, 0]); // First result page.
        bytes.extend(self.size.to_le_bytes());
        bytes
    }

    pub(super) fn distance(&self, node: Node) -> u128 {
        u128::from_be_bytes(swap_words(self.key)) ^ u128::from_be_bytes(swap_words(node.id))
    }

    pub(super) fn contacts(&self, bytes: &[u8]) -> Option<Vec<Node>> {
        let body = payload(bytes, 0x29)?;
        let mut rest = body.as_ref();
        if read::<16>(&mut rest)? != self.key {
            return None;
        }
        let [count] = read(&mut rest)?;
        let (records, trailing) = rest.as_chunks::<CONTACT_BYTES>();
        if count > FIND_NODE || records.len() != usize::from(count) || !trailing.is_empty() {
            return None;
        }
        Some(records.iter().filter_map(|record| node(record)).collect())
    }

    pub(super) fn sources(&self, sender: Node, bytes: &[u8]) -> Option<Vec<SocketAddrV4>> {
        let body = payload(bytes, 0x3b)?;
        let mut rest = body.as_ref();
        if read::<16>(&mut rest)? != sender.id || read::<16>(&mut rest)? != self.key {
            return None;
        }
        let count = u16::from_le_bytes(read(&mut rest)?);
        if count > 50 {
            return None;
        }
        let mut peers = Vec::new();
        for _ in 0..count {
            let id = read::<16>(&mut rest)?;
            let tags = Tags::parse(&mut rest)?;
            if id != [0; 16]
                && let Some(peer) = tags.peer(self.size, sender)
            {
                peers.push(peer);
            }
        }
        rest.is_empty().then_some(peers)
    }
}

fn payload(bytes: &[u8], opcode: u8) -> Option<Cow<'_, [u8]>> {
    let (&[protocol, op], body) = bytes.split_first_chunk()?;
    if op != opcode || body.len() > MAX_BODY {
        return None;
    }
    match protocol {
        KAD => Some(Cow::Borrowed(body)),
        PACKED => {
            // Only the body is compressed. Do not accept a partial zlib
            // stream, a second frame or an output larger than this buffer.
            let mut decoder = Decompress::new(true);
            let mut decoded = vec![0; MAX_BODY];
            let status = decoder
                .decompress(body, &mut decoded, FlushDecompress::Finish)
                .ok()?;
            if status != Status::StreamEnd || decoder.total_in() != body.len() as u64 {
                return None;
            }
            decoded.truncate(decoder.total_out() as usize);
            Some(Cow::Owned(decoded))
        }
        _ => None,
    }
}

#[derive(Default)]
struct Tags {
    kind: Option<u64>,
    ip: Option<u64>,
    tcp: Option<u64>,
    options: Option<u64>,
    size: Option<u64>,
}

impl Tags {
    fn parse(bytes: &mut &[u8]) -> Option<Self> {
        let [count] = read(bytes)?;
        if count > 32 {
            return None;
        }
        let mut fields = Self::default();
        for _ in 0..count {
            let raw = *bytes;
            let item = wire::read_tag_u64(bytes).ok()?;
            let (id, value) = match (item, raw) {
                (Some(pair), _) => pair,
                // Older Kad publishers encode a 64-bit size as a short blob.
                (None, [0x0a, 1, 0, 2, 8, data @ ..]) => {
                    (2, u64::from_le_bytes(data.first_chunk().copied()?))
                }
                (None, [0x80..=0xff, 0xff | 0xfe | 0xfd | 0xf3 | 2, ..])
                | (None, [0..=0x7f, 1, 0, 0xff | 0xfe | 0xfd | 0xf3 | 2, ..]) => return None,
                (None, _) => continue,
            };
            let field = match id {
                0xff => &mut fields.kind,
                0xfe => &mut fields.ip,
                0xfd => &mut fields.tcp,
                0xf3 => &mut fields.options,
                2 => &mut fields.size,
                _ => continue,
            };
            if field.replace(value).is_some() {
                return None;
            }
        }
        Some(fields)
    }

    fn peer(&self, size: u64, sender: Node) -> Option<SocketAddrV4> {
        // 3, 5 and 6 need a buddy or callback. Bit 2 requires obfuscation.
        if !matches!(self.kind?, 1 | 4)
            || u8::try_from(self.options.unwrap_or_default()).ok()? & 4 != 0
            || self.size.is_some_and(|n| n != 0 && n != size)
        {
            return None;
        }
        let ip = Ipv4Addr::from(u32::try_from(self.ip?).ok()?);
        let addr = SocketAddrV4::new(ip, u16::try_from(self.tcp?).ok()?);
        (public(addr) && addr.ip() != sender.addr.ip()).then_some(addr)
    }
}
