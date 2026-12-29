//! Outbound eMule source exchange. Peer hints are optional and untrusted.
use super::wire::public_peer;
use anyhow::{Context, Result, ensure};
use std::net::{Ipv4Addr, SocketAddrV4};

pub(super) const REQUEST: u8 = 0x92; // OP_MULTIPACKET
pub(super) const ANSWER: u8 = 0x84; // OP_ANSWERSOURCES2, sent separately
pub(super) const CAPABILITY: u32 = 1 << 10;
pub(super) const MULTI_CAPABILITY: u32 = 1 << 1;
const VERSION: u8 = 4;
// Some peers still consult the first hello options word to choose the
// byte order of the client ID, even when handling an SX2 request.
pub(super) const LEGACY_VERSION: u32 = (VERSION as u32) << 12;
const ENTRY_SIZE: usize = 29;
const REQUIRE_CRYPT: u8 = 1 << 2;
// aMule can emit a final record before checking its 500-source limit.
const MAX_RECORDS: usize = 501;
const MAX_CANDIDATES: usize = 16;

pub(super) fn supported(misc1: u32, misc2: u32) -> bool {
    misc1 & MULTI_CAPABILITY != 0 && misc2 & CAPABILITY != 0
}

/// A standalone OP_REQUESTSOURCES2 can disconnect older aMule peers.
/// The classic multipacket carries the hash just once, before the subcommand.
pub(super) fn request(hash: &[u8; 16]) -> Vec<u8> {
    let mut body = Vec::with_capacity(20);
    body.extend_from_slice(hash);
    body.extend([0x83, VERSION, 0, 0]); // No extended options.
    body
}

pub(super) fn parse_answer(payload: &[u8], hash: &[u8; 16]) -> Result<Vec<SocketAddrV4>> {
    let (header, records) = payload
        .split_first_chunk::<19>()
        .context("电驴来源交换响应不完整")?;
    ensure!(header[0] == VERSION, "电驴来源交换版本不支持");
    ensure!(&header[1..17] == hash, "电驴来源交换文件不匹配");
    let count = usize::from(u16::from_le_bytes([header[17], header[18]]));
    ensure!(
        count <= MAX_RECORDS && records.len() == count * ENTRY_SIZE,
        "电驴来源交换条目数量或长度无效"
    );

    // Check the entire frame before keeping a small, distinct prefix. The
    // reported server and user hash are never used as connection targets.
    let mut peers = Vec::with_capacity(count.min(MAX_CANDIDATES));
    for &[d, c, b, a, lo, hi, .., flags] in records.as_chunks::<ENTRY_SIZE>().0 {
        // The v4 hybrid ID is a little-endian integer whose numeric value
        // represents a big-endian IPv4 address. Low IDs need a callback.
        let id = u32::from_le_bytes([d, c, b, a]);
        if id < (1 << 24) || flags & REQUIRE_CRYPT != 0 {
            continue;
        }
        let peer = SocketAddrV4::new(Ipv4Addr::from(id), u16::from_le_bytes([lo, hi]));
        if public_peer(peer) && !peers.contains(&peer) {
            peers.push(peer);
            if peers.len() == MAX_CANDIDATES {
                break;
            }
        }
    }
    Ok(peers)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: [u8; 16] = *b"0123456789abcdef";

    #[test]
    fn uses_a_classic_multipacket_only_with_both_peer_capabilities() {
        assert!(!supported(0, 0));
        assert!(!supported(0x02, 0xffff_fbff));
        assert!(!supported(0xffff_fffd, 0x0410));
        assert!(supported(0x02, 0x0410));
        assert!(supported(0x02, 0x0400));
        assert_eq!(request(&HASH), b"0123456789abcdef\x83\x04\x00\x00");
    }

    const V4_RECORD: [u8; 29] = [
        1, 2, 4, 8, 0x36, 0x12, // Hybrid ID 8.4.2.1, TCP 4662.
        11, 12, 13, 14, 0x35, 0x12, // The reported server is not a candidate.
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, // User hash.
        3,  // Obfuscation preferred but optional.
    ];

    fn answer(records: &[[u8; 29]]) -> Vec<u8> {
        let mut bytes = b"\x040123456789abcdef".to_vec();
        bytes.extend((records.len() as u16).to_le_bytes());
        bytes.extend_from_slice(records.as_flattened());
        bytes
    }

    #[test]
    fn converts_hybrid_id_and_port_and_ignores_server_and_user_hash() -> Result<()> {
        let peers = parse_answer(&answer(&[V4_RECORD]), &HASH)?;
        assert_eq!(peers, ["8.4.2.1:4662".parse::<SocketAddrV4>()?]);
        assert!(parse_answer(&answer(&[]), &HASH)?.is_empty());
        Ok(())
    }

    #[test]
    fn rejects_wrong_hash_unknown_version_and_inconsistent_lengths() {
        let packet = answer(&[V4_RECORD]);
        assert!(parse_answer(&packet, &[0; 16]).is_err());
        for n in 0..packet.len() {
            assert!(parse_answer(&packet[..n], &HASH).is_err(), "prefix {n}");
        }
        for version in [0, 5, 255] {
            let mut invalid = packet.clone();
            invalid[0] = version;
            assert!(parse_answer(&invalid, &HASH).is_err());
        }
        let mut trailing = packet;
        trailing.push(1);
        assert!(parse_answer(&trailing, &HASH).is_err());
    }

    #[test]
    fn skips_low_ids_reserved_ranges_zero_ports_required_crypt_and_duplicates() -> Result<()> {
        let mut records = Vec::new();
        for id in [
            [8, 4, 2, 0], // Low ID.
            [9, 8, 7, 10],
            [1, 0, 168, 192],
            [2, 0, 0, 127],
            [254, 169, 254, 169],
            [2, 0, 64, 100],
            [8, 100, 51, 198],
            [1, 2, 3, 224],
        ] {
            let mut record = V4_RECORD;
            record[..4].copy_from_slice(&id);
            records.push(record);
        }
        let mut zero_port = V4_RECORD;
        zero_port[4..6].fill(0);
        for flags in [4, 7, 0x84] {
            let mut crypt = V4_RECORD;
            crypt[0] = 42;
            crypt[28] = flags;
            records.push(crypt);
        }
        records.extend([zero_port, V4_RECORD, V4_RECORD]);
        assert_eq!(
            parse_answer(&answer(&records), &HASH)?,
            ["8.4.2.1:4662".parse::<SocketAddrV4>()?]
        );
        Ok(())
    }

    #[test]
    fn bounds_both_wire_entries_and_distinct_candidates() -> Result<()> {
        let mut records = vec![V4_RECORD; 501];
        for (index, record) in records.iter_mut().skip(2).take(20).enumerate() {
            record[0] = index as u8 + 2;
        }
        let peers = parse_answer(&answer(&records), &HASH)?;
        assert_eq!(peers.len(), 16);
        assert_eq!(peers[15], "8.4.2.16:4662".parse::<SocketAddrV4>()?);
        let mut truncated = answer(&records);
        truncated.pop();
        assert!(parse_answer(&truncated, &HASH).is_err());
        records.push(V4_RECORD);
        assert!(parse_answer(&answer(&records), &HASH).is_err());
        Ok(())
    }
}
