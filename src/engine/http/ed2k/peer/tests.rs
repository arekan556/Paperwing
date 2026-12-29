use super::*;
use crate::ed2k::part_hash;
use flate2::{Compression, write::ZlibEncoder};
use std::{
    io::Write,
    net::{Ipv4Addr, SocketAddrV4},
};
use tokio::net::TcpListener;

fn link_for(data: &[u8]) -> FileLink {
    FileLink {
        name: "local.bin".to_owned(),
        hash: part_hash(data),
        size: data.len() as u64,
    }
}

fn compress(data: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(data)?;
    Ok(encoder.finish()?)
}

fn answer(options: u32) -> Vec<u8> {
    let mut hello = vec![7u8; 16];
    hello.extend([127, 0, 0, 1]);
    hello.extend(4662u16.to_le_bytes());
    hello.extend(1u32.to_le_bytes());
    tag_u32(&mut hello, 0xfe, options);
    hello.extend([0; 6]);
    hello
}

// Literal peer frames are independent of the writer under test. Capability
// bits 8..11 of CT_EMULE_MISCOPTIONS1 select the REQUESTFILENAME trailer.
fn answer_with_requests(version: u8) -> Vec<u8> {
    let mut hello = vec![0x42; 16];
    hello.extend([0, 0, 0, 0, 0x36, 0x12, 4, 0, 0, 0]);
    hello.extend([0x83, 0xf9, 0, 0, 0, 0]); // no listening UDP ports
    hello.extend([0x83, 0xfb, 0, 0, 2, 0xff]);
    hello.extend([0x83, 0xfa, 0, version, 0x10, 0x10]);
    hello.extend([0x83, 0xfe, 0x10, 0, 0, 0]);
    hello.extend([0; 6]);
    hello
}

#[test]
fn outbound_hello_declares_its_real_transport_capabilities() -> Result<()> {
    let bytes = hello([0x21; 16])?;
    let mut tags = &bytes[23..];
    let count = u32::from_le_bytes(take(&mut tags)?);
    let mut found = Vec::new();
    for _ in 0..count {
        if let Some(tag) = read_tag_u64(&mut tags)? {
            found.push(tag);
        }
    }
    assert!(
        found.contains(&(0xf9, 0)),
        "no UDP or Kad port is available"
    );
    assert!(
        found.contains(&(0xfa, 0x1010_4204)),
        "extended requests v2 with source exchange v4 byte ordering"
    );
    assert!(
        found.contains(&(0xfe, 0x410)),
        "large files and source exchange v2, no crypt or Kad"
    );
    assert_eq!(tags, &[0; 6]);
    Ok(())
}

#[tokio::test]
async fn filename_request_matches_negotiated_peer_version() -> Result<()> {
    let link = link_for(b"one complete part");
    for (version, extension) in [(0, &[][..]), (1, &[1, 0, 0][..]), (2, &[1, 0, 0, 0, 0][..])] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let client = async {
            let stream = TcpStream::connect(listener.local_addr()?).await?;
            Peer::negotiate(stream, [0x21; 16], &link).await
        };
        let remote = async {
            let (mut stream, _) = listener.accept().await?;
            frame(&mut stream, EDONKEY, HELLO).await?;
            send(
                &mut stream,
                EDONKEY,
                HELLO_ANSWER,
                &answer_with_requests(version),
            )
            .await?;
            let request = frame(&mut stream, EDONKEY, REQUEST_FILENAME).await?;
            assert_eq!(&request[..16], &link.hash);
            assert_eq!(&request[16..], extension, "peer version {version}");
            let mut name = link.hash.to_vec();
            name.extend(b"\x01\0x");
            send(&mut stream, EDONKEY, FILENAME_ANSWER, &name).await
        };
        let (peer, ()) = tokio::try_join!(client, remote)?;
        assert!(peer.has_part(0));
    }
    Ok(())
}

#[test]
fn filename_bitmap_uses_wire_part_count_and_never_offers_local_data() -> Result<()> {
    let mut link = link_for(b"small");
    for (size, count, bytes) in [
        (PART_SIZE, 2u16, 1),
        (PART_SIZE * 8 - 1, 8, 1),
        (PART_SIZE * 8, 9, 2),
        (7_005_589_504, 721, 91),
    ] {
        link.size = size;
        assert_eq!(filename_request(&link, 0)?, link.hash);
        let (version, _) = check_hello(&answer_with_requests(15), link.size)?;
        assert_eq!(version, 2);
        let request = filename_request(&link, version)?;
        assert_eq!(&request[..16], &link.hash);
        assert_eq!(&request[16..18], &count.to_le_bytes());
        assert_eq!(request.len(), 18 + bytes + 2);
        assert!(request[18..].iter().all(|&b| b == 0));
    }
    Ok(())
}

async fn frame(stream: &mut TcpStream, protocol: u8, opcode: u8) -> Result<Vec<u8>> {
    let packet = timeout(Duration::from_secs(5), recv(stream)).await??;
    assert_eq!((packet.protocol, packet.opcode), (protocol, opcode));
    Ok(packet.body)
}

// Exercise the real TCP client and wire codec. Only the loopback peer is fake.
async fn connect(link: &FileLink, hashes: &[[u8; 16]], bits: &[u8]) -> Result<(Peer, TcpStream)> {
    connect_with_name(link, hashes, bits, true).await
}

async fn connect_with_name(
    link: &FileLink,
    hashes: &[[u8; 16]],
    bits: &[u8],
    send_name: bool,
) -> Result<(Peer, TcpStream)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let source = Source {
        peer: SocketAddrV4::new(Ipv4Addr::LOCALHOST, listener.local_addr()?.port()),
        client_id: 0x11223344,
        server: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 4661),
    };
    let remote = async {
        let (mut stream, _) = listener.accept().await?;
        stream.set_nodelay(true)?;
        let hello = frame(&mut stream, 0xe3, 0x01).await?;
        assert_eq!(hello[0], 16);
        assert_eq!(&hello[1..17], &[3; 16]);
        assert_eq!(&hello[17..21], &[0; 4]);
        assert_eq!(&hello[21..23], &4662u16.to_le_bytes());
        assert_eq!(&hello[hello.len() - 6..], &[0; 6]);
        check_hello(&hello[1..], link.size)?;
        send(&mut stream, 0xe3, 0x4c, &answer(LARGE_FILES)).await?;
        assert_eq!(frame(&mut stream, 0xe3, 0x58).await?, link.hash);
        if link.size > PART_SIZE {
            assert_eq!(frame(&mut stream, 0xe3, 0x4f).await?, link.hash);
            let mut status = link.hash.to_vec();
            let count = if bits.is_empty() {
                0
            } else {
                link.size / PART_SIZE + 1
            };
            status.extend((count as u16).to_le_bytes());
            status.extend_from_slice(bits);
            send(&mut stream, 0xe3, 0x50, &status).await?;
        }
        if send_name {
            // The remote name is advisory, even when it is a relative path.
            let mut named = link.hash.to_vec();
            named.extend(b"\x04\0../x");
            send(&mut stream, 0xe3, 0x59, &named).await?;
        }
        if link.size >= PART_SIZE {
            assert_eq!(frame(&mut stream, 0xe3, 0x51).await?, link.hash);
            let mut reply = link.hash.to_vec();
            reply.extend((hashes.len() as u16).to_le_bytes());
            reply.extend_from_slice(hashes.as_flattened());
            send(&mut stream, 0xe3, 0x52, &reply).await?;
        }
        Ok::<_, anyhow::Error>(stream)
    };
    tokio::try_join!(Peer::connect(source, [3; 16], link), remote)
}

async fn grant(stream: &mut TcpStream, hash: [u8; 16]) -> Result<()> {
    assert_eq!(frame(stream, 0xe3, 0x54).await?, hash);
    send(stream, 0xe3, 0x5c, &7u32.to_le_bytes()).await?;
    let mut position = [0u8; 12];
    position[0] = 1;
    send(stream, 0xd4, 0x60, &position).await?;
    send(stream, 0xe3, 0x55, &[]).await
}

async fn request(
    stream: &mut TcpStream,
    hash: [u8; 16],
    offsets: [u64; 6],
    wide: bool,
) -> Result<()> {
    let mut body = hash.to_vec();
    for offset in offsets {
        body.extend_from_slice(&offset.to_le_bytes()[..if wide { 8 } else { 4 }]);
    }
    let (protocol, opcode) = if wide { (0xc5, 0xa3) } else { (0xe3, 0x47) };
    assert_eq!(frame(stream, protocol, opcode).await?, body);
    Ok(())
}

fn raw(hash: [u8; 16], start: u64, payload: &[u8], wide: bool) -> Vec<u8> {
    let len = if wide { 8 } else { 4 };
    let mut body = hash.to_vec();
    body.extend_from_slice(&start.to_le_bytes()[..len]);
    body.extend_from_slice(&(start + payload.len() as u64).to_le_bytes()[..len]);
    body.extend_from_slice(payload);
    body
}

#[tokio::test]
async fn three_blocks_in_flight_refill_on_completion_and_accept_interleaving() -> Result<()> {
    let n = BLOCK_SIZE as usize;
    let data: Vec<u8> = (0..3 * n + 17).map(|i| (i % 251) as u8).collect();
    let link = link_for(&data);
    let (mut peer, mut stream) = connect(&link, &[], &[]).await?;
    assert!(peer.has_part(0));
    assert!(!peer.has_part(1));
    assert!(peer.hashes().is_none());
    let received = AtomicU64::default();
    let zipped = compress(&data[n..2 * n])?;
    let mock = async {
        let hash = link.hash;
        grant(&mut stream, hash).await?;
        let b = 184_320u64;
        request(&mut stream, hash, [0, b, 2 * b, b, 2 * b, 3 * b], false).await?;
        // Finish block 2 first. The next request must contain only block 3.
        send(
            &mut stream,
            0xe3,
            0x46,
            &raw(hash, 2 * b + 5, &data[2 * n + 5..3 * n], false),
        )
        .await?;
        send(
            &mut stream,
            0xe3,
            0x46,
            &raw(hash, 2 * b, &data[2 * n..2 * n + 5], false),
        )
        .await?;
        request(&mut stream, hash, [3 * b, 0, 0, 3 * b + 17, 0, 0], false).await?;
        assert_eq!(received.load(Ordering::Relaxed), b);
        let mut header = hash.to_vec();
        header.extend((b as u32).to_le_bytes());
        header.extend((zipped.len() as u32).to_le_bytes());
        send(
            &mut stream,
            0xc5,
            0x40,
            &[&header[..], &zipped[..5]].concat(),
        )
        .await?;
        send(&mut stream, 0xe3, 0x46, &raw(hash, 0, &data[..n], false)).await?;
        send(
            &mut stream,
            0xc5,
            0x40,
            &[&header[..], &zipped[5..]].concat(),
        )
        .await?;
        send(
            &mut stream,
            0xe3,
            0x46,
            &raw(hash, 3 * b, &data[3 * n..], false),
        )
        .await
    };
    let limiter = Limiter::new(0);
    let (got, ()) = tokio::try_join!(peer.read_part(0, &limiter, &received), mock)?;
    assert_eq!(got, data);
    assert_eq!(
        received.load(Ordering::Relaxed),
        (2 * n + zipped.len() + 17) as u64
    );
    Ok(())
}

#[tokio::test]
async fn large_file_uses_64_bit_offsets_and_32_bit_compressed_length() -> Result<()> {
    let index = 442;
    let start = index as u64 * PART_SIZE;
    assert!(start > u64::from(u32::MAX));
    let data = vec![0x87; BLOCK_SIZE as usize + 41];
    let mut hashes = vec![[11u8; 16]; index + 1];
    hashes[index] = part_hash(&data);
    let link = FileLink {
        name: "large.bin".into(),
        size: start + data.len() as u64,
        hash: part_hash(hashes.as_flattened()),
    };
    let mut bits = vec![0; index / 8 + 1];
    bits[index / 8] = 1 << (index % 8);
    let (mut peer, mut stream) = connect(&link, &hashes, &bits).await?;
    assert_eq!(peer.hashes(), Some(hashes.as_slice()));
    assert!(peer.has_part(index));
    assert!(!peer.has_part(index + 1));
    assert!(!peer.has_part(usize::MAX));
    let limiter = Limiter::new(0);
    let received = AtomicU64::default();
    assert!(peer.read_part(0, &limiter, &received).await.is_err());
    let mock = async {
        let hash = link.hash;
        grant(&mut stream, hash).await?;
        let middle = start + BLOCK_SIZE;
        request(
            &mut stream,
            hash,
            [start, middle, 0, middle, link.size, 0],
            true,
        )
        .await?;
        let zipped = compress(&data[..BLOCK_SIZE as usize])?;
        let mut body = hash.to_vec();
        body.extend(start.to_le_bytes());
        body.extend((zipped.len() as u32).to_le_bytes());
        body.extend(zipped);
        send(&mut stream, 0xc5, 0xa1, &body).await?;
        send(
            &mut stream,
            0xc5,
            0xa2,
            &raw(hash, middle, &data[BLOCK_SIZE as usize..], true),
        )
        .await
    };
    let (got, ()) = tokio::try_join!(peer.read_part(index, &limiter, &received), mock)?;
    assert_eq!(data, got);
    Ok(())
}

#[tokio::test]
async fn multipart_status_without_name_still_checks_hashset_and_late_name() -> Result<()> {
    let hashes = [[1; 16], part_hash(b"x")];
    let link = FileLink {
        name: "multipart.bin".into(),
        size: PART_SIZE + 1,
        hash: part_hash(hashes.as_flattened()),
    };
    let (mut peer, mut stream) = connect_with_name(&link, &hashes, &[2], false).await?;
    assert!(!peer.has_part(0) && peer.has_part(1));
    assert_eq!(peer.hashes(), Some(hashes.as_slice()));
    let mock = async {
        assert_eq!(frame(&mut stream, 0xe3, 0x54).await?, link.hash);
        let mut late = link.hash.to_vec();
        late.extend(b"\x01\0x");
        send(&mut stream, 0xe3, 0x59, &late).await?;
        send(&mut stream, 0xe3, 0x55, &[]).await
    };
    tokio::try_join!(peer.acquire_slot(), mock)?;

    let bad = [[3; 16], hashes[1]];
    let error = connect_with_name(&link, &bad, &[], false)
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("哈希表与链接不符"));
    let (mut peer, mut stream) = connect_with_name(&link, &hashes, &[], false).await?;
    let mut wrong = link.hash.to_vec();
    wrong[0] ^= 1;
    wrong.extend(b"\x01\0x");
    send(&mut stream, 0xe3, 0x59, &wrong).await?;
    let error = peer.acquire_slot().await.unwrap_err();
    assert!(error.to_string().contains("其他文件"));
    Ok(())
}

#[tokio::test]
async fn exact_boundary_requires_valid_hashes_and_never_requests_phantom_tail() -> Result<()> {
    let hashes = [[4; 16], part_hash(&[])];
    let link = FileLink {
        name: "one-part.bin".into(),
        size: PART_SIZE,
        hash: part_hash(hashes.as_flattened()),
    };
    let (peer, _) = connect(&link, &hashes, &[]).await?;
    assert!(peer.has_part(0));
    assert!(!peer.has_part(1));
    assert_eq!(peer.hashes(), Some(hashes.as_slice()));
    let bad = [[3; 16], hashes[1]];
    assert!(connect(&link, &bad, &[]).await.is_err());
    Ok(())
}

#[test]
fn status_and_hello_reject_malformed_or_incompatible_peers() {
    let mut link = link_for(b"sample");
    link.size = 8 * PART_SIZE;
    let mut status = link.hash.to_vec();
    status.extend([9, 0, 128, 0]);
    assert_eq!(part_status(&status, &link).unwrap(), [128, 0]);
    status[16] = 10;
    assert!(part_status(&status, &link).is_err());
    status[16] = 9;
    status.pop();
    assert!(part_status(&status, &link).is_err());
    status[16] = 8;
    status[0] ^= 1;
    assert!(part_status(&status, &link).is_err());
    assert!(check_hello(&answer(0), LEGACY_MAX_SIZE + 1).is_err());
    assert!(check_hello(&answer(REQUIRE_CRYPT), 1).is_err());
    assert!(check_hello(&answer(LARGE_FILES)[..31], 1).is_err());
}

#[test]
fn bounded_zlib_requires_exact_length_checksum_and_no_trailing_bytes() -> Result<()> {
    let packed = compress(b"1234")?;
    let mut broken = packed.clone();
    *broken.last_mut().unwrap() ^= 1;
    for data in [
        compress(b"123")?,
        compress(&[0; 4096])?,
        broken,
        packed[..packed.len() - 1].to_vec(),
        [packed, vec![0]].concat(),
    ] {
        let mut block = Block {
            end: 4,
            ..Block::default()
        };
        assert!(
            block
                .append(&mut [0; 4], 0, data.len() as u64, true, &data)
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn rejects_overlap_bad_ranges_and_conflicting_fragments() -> Result<()> {
    let mut block = Block {
        start: 16,
        end: 20,
        ..Block::default()
    };
    let mut data = [0; 4];
    assert!(!block.append(&mut data, 17, 19, false, &[1, 2])?);
    for (start, end) in [
        (16, 18),
        (17, 19),
        (18, 20),
        (19, 21),
        (19, 20),
        (20, 18),
        (0, 2),
    ] {
        assert!(block.append(&mut data, start, end, false, &[3, 4]).is_err());
    }
    assert!(block.append(&mut data, 16, 5, true, &[3]).is_err());
    let mut packed = Block {
        end: 4,
        ..Block::default()
    };
    assert!(
        packed
            .append(&mut data, 0, u32::MAX as u64, true, &[1])
            .is_err()
    );
    assert!(!packed.append(&mut data, 0, 20, true, &[1])?);
    assert!(packed.append(&mut data, 0, 19, true, &[2]).is_err());
    assert!(packed.append(&mut data, 0, 2, false, &[1, 2]).is_err());
    Ok(())
}

#[tokio::test]
async fn unexpected_bytes_or_closed_slot_discard_socket() -> Result<()> {
    let link = link_for(b"abc");
    for (opcode, data) in [
        (0x46, raw([0; 16], 0, b"abc", false)),
        (0x46, raw(link.hash, 3, b"x", false)),
        (0x46, raw(link.hash, 0, b"abcd", false)),
        (0x56, Vec::new()),
        (0x57, Vec::new()),
        (0x57, vec![1]),
    ] {
        let (mut peer, mut stream) = connect(&link, &[], &[]).await?;
        let closes_while_queued = opcode == 0x57 && data.is_empty();
        let mock = async move {
            grant(&mut stream, link.hash).await?;
            request(&mut stream, link.hash, [0, 0, 0, 3, 0, 0], false).await?;
            send(&mut stream, 0xe3, opcode, &data).await
        };
        let limiter = Limiter::new(0);
        let received = AtomicU64::default();
        let (result, sent) = tokio::join!(peer.read_part(0, &limiter, &received), mock);
        sent?;
        let error = result.unwrap_err();
        // Only a valid requeue can progress to waiting for a new grant.
        assert_eq!(
            error.is::<std::io::Error>(),
            closes_while_queued,
            "{error:#}"
        );
        assert_eq!(received.load(Ordering::Relaxed), 0);
        assert!(peer.stream.is_none());
    }
    Ok(())
}

#[tokio::test]
async fn requeue_waits_for_grant_and_only_requests_missing_large_file_ranges() -> Result<()> {
    let index = 442;
    let start = index as u64 * PART_SIZE;
    let b = 184_320usize;
    let data: Vec<u8> = (0..2 * b + 4).map(|i| (i % 251) as u8).collect();
    let mut hashes = vec![[3; 16]; index + 1];
    hashes[index] = part_hash(&data);
    let hash = part_hash(hashes.as_flattened());
    let end = start + data.len() as u64;
    let link = FileLink {
        name: "requeue.bin".into(),
        size: end,
        hash,
    };
    let (mut peer, mut stream) = connect(&link, &hashes, &[]).await?;
    let limiter = Limiter::new(0);
    let received = AtomicU64::default();
    let mock = async {
        grant(&mut stream, hash).await?;
        let middle = start + b as u64;
        let tail = middle + b as u64;
        request(
            &mut stream,
            hash,
            [start, middle, tail, middle, tail, end],
            true,
        )
        .await?;
        // The first block is complete. The next has a fragment in its middle.
        for range in [b + 2..b + 7, 0..b] {
            let body = raw(hash, start + range.start as u64, &data[range], true);
            send(&mut stream, 0xc5, 0xa2, &body).await?;
        }
        send(&mut stream, 0xe3, 0x57, &[]).await?;
        let mut rank = [0; 12];
        rank[0] = 8;
        send(&mut stream, 0xc5, 0x60, &rank).await?;
        assert!(
            timeout(Duration::from_millis(25), recv(&mut stream))
                .await
                .is_err()
        );
        send(&mut stream, 0xe3, 0x55, &[]).await?;
        request(
            &mut stream,
            hash,
            [middle, middle + 7, tail, middle + 2, tail, end],
            true,
        )
        .await?;
        for range in [2 * b..data.len(), b..b + 2, b + 7..2 * b] {
            let body = raw(hash, start + range.start as u64, &data[range], true);
            send(&mut stream, 0xc5, 0xa2, &body).await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let (got, ()) = tokio::try_join!(peer.read_part(index, &limiter, &received), mock)?;
    assert_eq!(got, data);
    assert_eq!(received.load(Ordering::Relaxed), data.len() as u64);
    Ok(())
}

#[tokio::test]
async fn requeue_discards_incomplete_zlib_stream_before_restarting_block() -> Result<()> {
    let data = [42u8; 4096];
    let link = link_for(&data);
    let (mut peer, mut stream) = connect(&link, &[], &[]).await?;
    let limiter = Limiter::new(0);
    let received = AtomicU64::default();
    let zipped = compress(&data)?;
    let mock = async {
        grant(&mut stream, link.hash).await?;
        let mut body = link.hash.to_vec();
        body.extend(0u32.to_le_bytes());
        body.extend((zipped.len() as u32).to_le_bytes());
        body.extend_from_slice(&zipped);
        request(&mut stream, link.hash, [0, 0, 0, 4096, 0, 0], false).await?;
        send(&mut stream, 0xc5, 0x40, &body[..29]).await?;
        send(&mut stream, 0xe3, 0x57, &[]).await?;
        send(&mut stream, 0xe3, 0x55, &[]).await?;
        request(&mut stream, link.hash, [0, 0, 0, 4096, 0, 0], false).await?;
        send(&mut stream, 0xc5, 0x40, &body).await
    };
    let (got, ()) = tokio::try_join!(peer.read_part(0, &limiter, &received), mock)?;
    assert_eq!(got, data);
    // The speed counter measures actual payload on the wire, including the
    // abandoned five bytes. No bytes from that stream enter the result.
    assert_eq!(received.load(Ordering::Relaxed), zipped.len() as u64 + 5);
    Ok(())
}

#[tokio::test]
async fn requeue_reports_new_rank_if_the_uploader_disconnects() -> Result<()> {
    let link = link_for(b"abc");
    let (mut peer, mut stream) = connect(&link, &[], &[]).await?;
    let limiter = Limiter::new(0);
    let received = AtomicU64::default();
    let mock = async move {
        grant(&mut stream, link.hash).await?;
        request(&mut stream, link.hash, [0, 0, 0, 3, 0, 0], false).await?;
        send(&mut stream, 0xe3, 0x57, &[]).await?;
        send(&mut stream, 0xc5, 0x60, &42u16.to_le_bytes()).await
    };
    let (result, sent) = tokio::join!(peer.read_part(0, &limiter, &received), mock);
    sent?;
    let error = result.unwrap_err();
    assert_eq!(error.downcast_ref::<Queued>().map(|q| q.rank), Some(42));
    assert_eq!(received.load(Ordering::Relaxed), 0);
    assert!(peer.stream.is_none());
    Ok(())
}

#[tokio::test]
async fn requeue_repeated_revocations_without_progress_are_bounded() -> Result<()> {
    let link = link_for(b"abc");
    let (mut peer, mut stream) = connect(&link, &[], &[]).await?;
    let limiter = Limiter::new(0);
    let received = AtomicU64::default();
    let mock = async {
        grant(&mut stream, link.hash).await?;
        request(&mut stream, link.hash, [0, 0, 0, 3, 0, 0], false).await?;
        for _ in 0..2 {
            send(&mut stream, 0xe3, 0x57, &[]).await?;
            send(&mut stream, 0xe3, 0x55, &[]).await?;
            request(&mut stream, link.hash, [0, 0, 0, 3, 0, 0], false).await?;
        }
        send(&mut stream, 0xe3, 0x57, &[]).await?;
        assert!(
            timeout(Duration::from_secs(2), recv(&mut stream))
                .await?
                .is_err()
        );
        Ok::<_, anyhow::Error>(())
    };
    let (result, sent) = tokio::join!(peer.read_part(0, &limiter, &received), mock);
    sent?;
    assert!(result.is_err());
    assert_eq!(received.load(Ordering::Relaxed), 0);
    assert!(peer.stream.is_none());
    Ok(())
}

#[tokio::test]
async fn queued_rank_allows_delayed_grant_and_acquiring_twice_sends_one_start() -> Result<()> {
    let link = link_for(b"abc");
    let (mut peer, mut stream) = connect(&link, &[], &[]).await?;
    let limiter = Limiter::new(0);
    let received = AtomicU64::default();
    let client = async {
        peer.acquire_slot().await?;
        peer.acquire_slot().await?;
        peer.read_part(0, &limiter, &received).await
    };
    let mock = async {
        assert_eq!(frame(&mut stream, 0xe3, 0x54).await?, link.hash);
        send(&mut stream, 0xe3, 0x5c, &7u16.to_le_bytes()).await?;
        assert!(
            timeout(Duration::from_millis(25), recv(&mut stream))
                .await
                .is_err()
        );
        send(&mut stream, 0xe3, 0x55, &[]).await?;
        request(&mut stream, link.hash, [0, 0, 0, 3, 0, 0], false).await?;
        send(&mut stream, 0xe3, 0x46, &raw(link.hash, 0, b"abc", false)).await
    };
    let (bytes, ()) = tokio::try_join!(client, mock)?;
    assert_eq!(bytes, b"abc");
    assert_eq!(received.load(Ordering::Relaxed), 3);
    Ok(())
}

#[tokio::test]
async fn queued_eof_reports_latest_rank_only_after_valid_positive_notice() -> Result<()> {
    let link = link_for(b"abc");
    for (protocol, opcode, body, rank) in [
        (0xe3, 0x5c, 12u16.to_le_bytes().to_vec(), Some(12)),
        (0xe3, 0x5c, 70_001u32.to_le_bytes().to_vec(), Some(70_001)),
        (0xc5, 0x60, 45u16.to_le_bytes().to_vec(), Some(45)),
        (0xe3, 0x5c, vec![1, 2, 3], None),
        (0xe3, 0x5c, vec![0, 0], None),
    ] {
        let (mut peer, mut stream) = connect(&link, &[], &[]).await?;
        let mock = async move {
            assert_eq!(frame(&mut stream, 0xe3, 0x54).await?, link.hash);
            send(&mut stream, 0xe3, 0x5c, &99u32.to_le_bytes()).await?;
            send(&mut stream, protocol, opcode, &body).await
        };
        let (result, sent) = tokio::join!(peer.acquire_slot(), mock);
        sent?;
        let err = result.unwrap_err();
        assert_eq!(
            err.downcast_ref::<Queued>().map(|q| q.rank),
            rank,
            "{err:#}"
        );
        assert!(!err.is::<std::io::Error>());
        assert!(peer.stream.is_none());
    }
    Ok(())
}

#[tokio::test]
async fn eof_before_a_rank_or_after_a_grant_remains_a_transport_error() -> Result<()> {
    let link = link_for(b"abc");
    for granted in [false, true] {
        let (mut peer, mut stream) = connect(&link, &[], &[]).await?;
        let limiter = Limiter::new(0);
        let received = AtomicU64::default();
        let mock = async move {
            if granted {
                grant(&mut stream, link.hash).await?;
                request(&mut stream, link.hash, [0, 0, 0, 3, 0, 0], false).await?;
            } else {
                assert_eq!(frame(&mut stream, 0xe3, 0x54).await?, link.hash);
            }
            Ok::<_, anyhow::Error>(())
        };
        let (result, sent) = tokio::join!(peer.read_part(0, &limiter, &received), mock);
        sent?;
        let error = result.unwrap_err();
        assert!(error.is::<std::io::Error>(), "{error:#}");
        assert!(!error.is::<Queued>());
        assert_eq!(received.load(Ordering::Relaxed), 0);
    }
    Ok(())
}

#[tokio::test]
async fn queue_is_finite_without_retrying_or_sending_data_requests() -> Result<()> {
    let link = link_for(b"abc");
    let (mut peer, mut stream) = connect(&link, &[], &[]).await?;
    let limiter = Limiter::new(0);
    let received = AtomicU64::default();
    let read = peer.read_part(0, &limiter, &received);
    tokio::pin!(read);
    tokio::select! {
        result = &mut read => panic!("unexpected completion {result:?}"),
        packet = frame(&mut stream, 0xe3, 0x54) => assert_eq!(packet?, link.hash),
    }
    send(&mut stream, 0xe3, 0x5c, &12u32.to_le_bytes()).await?;
    // Let the loopback socket report the rank before auto-advancing time.
    assert!(timeout(Duration::from_millis(25), &mut read).await.is_err());
    tokio::time::pause();
    let err = read.await.unwrap_err();
    assert_eq!(err.downcast_ref::<Queued>().unwrap().rank, 12);
    assert!(err.to_string().contains("来源正在排队"));
    assert_eq!(received.load(Ordering::Relaxed), 0);
    assert!(recv(&mut stream).await.is_err());
    Ok(())
}

#[tokio::test]
async fn full_part_crosses_4_gib_and_next_part_reuses_the_slot() -> Result<()> {
    let start = 441 * PART_SIZE;
    let end = start + PART_SIZE;
    let data = vec![0x4b; PART_SIZE as usize];
    let tail = b"tail";
    let mut hashes = vec![[1; 16]; 443];
    hashes[441] = part_hash(&data);
    hashes[442] = part_hash(tail);
    let link = FileLink {
        name: "crossing.bin".into(),
        size: end + tail.len() as u64,
        hash: part_hash(hashes.as_flattened()),
    };
    let hash = link.hash;
    let (mut peer, mut stream) = connect(&link, &hashes, &[]).await?;
    assert!(peer.has_part(0) && peer.has_part(441) && peer.has_part(442));
    let client = async {
        let limiter = Limiter::new(0);
        let received = AtomicU64::default();
        let got = peer.read_part(441, &limiter, &received).await?;
        assert_eq!(got.len(), PART_SIZE as usize);
        assert!(got.iter().all(|byte| *byte == 0x4b));
        assert_eq!(peer.read_part(442, &limiter, &received).await?, tail);
        assert_eq!(
            received.load(Ordering::Relaxed),
            PART_SIZE + tail.len() as u64
        );
        Ok::<_, anyhow::Error>(())
    };
    let mock = async {
        grant(&mut stream, hash).await?;
        let b = 184_320;
        request(
            &mut stream,
            hash,
            [
                start,
                start + b,
                start + 2 * b,
                start + b,
                start + 2 * b,
                start + 3 * b,
            ],
            false,
        )
        .await?;
        for from in (start..end).step_by(b as usize) {
            let refill = from + 2 * b;
            if from != start && refill < end {
                let stop = (refill + b).min(end);
                request(
                    &mut stream,
                    hash,
                    [refill, 0, 0, stop, 0, 0],
                    stop >= 1 << 32,
                )
                .await?;
            }
            let to = (from + b).min(end);
            let wide = to >= 1 << 32;
            let (protocol, opcode) = if wide { (0xc5, 0xa2) } else { (0xe3, 0x46) };
            let bytes = raw(hash, from, &data[..(to - from) as usize], wide);
            send(&mut stream, protocol, opcode, &bytes).await?;
        }
        // No duplicate START_UPLOAD on a connection with an open upload slot.
        request(&mut stream, hash, [end, 0, 0, link.size, 0, 0], true).await?;
        send(&mut stream, 0xc5, 0xa2, &raw(hash, end, tail, true)).await
    };
    tokio::try_join!(client, mock)?;
    Ok(())
}

#[tokio::test]
async fn limiter_blocks_progress_and_cancelling_drops_the_socket() -> Result<()> {
    let data = [0x48; 512];
    let link = link_for(&data);
    let (mut peer, mut stream) = connect(&link, &[], &[]).await?;
    let limiter = Limiter::new(1);
    let received = AtomicU64::default();
    {
        let read = peer.read_part(0, &limiter, &received);
        tokio::pin!(read);
        let mock = async {
            grant(&mut stream, link.hash).await?;
            request(&mut stream, link.hash, [0, 0, 0, 512, 0, 0], false).await?;
            send(&mut stream, 0xe3, 0x46, &raw(link.hash, 0, &data, false)).await
        };
        tokio::select! {
            result = &mut read => panic!("unexpected completion {result:?}"),
            sent = mock => sent?,
        }
        assert!(timeout(Duration::from_millis(25), &mut read).await.is_err());
    }
    assert_eq!(received.load(Ordering::Relaxed), 0);
    assert!(peer.stream.is_none());
    assert!(recv(&mut stream).await.is_err());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_limited_frame_updates_the_rate_counter_before_the_whole_frame_is_paid() {
    let limiter = Limiter::new(1024);
    let received = AtomicU64::default();
    let transfer = account_payload(&limiter, &received, 4096);
    tokio::pin!(transfer);
    assert!(
        timeout(Duration::from_millis(200), &mut transfer)
            .await
            .is_err()
    );
    let first = received.load(Ordering::Relaxed);
    assert!((128..=224).contains(&first), "{first}");
    limiter.set_limit(0);
    transfer.await;
    assert_eq!(received.load(Ordering::Relaxed), 4096);
}
