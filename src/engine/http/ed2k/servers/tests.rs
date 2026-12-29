use super::*;
use std::net::SocketAddr;
use tokio::{io::AsyncReadExt, net::TcpListener};

const IDENTITY: [u8; 16] = [0x29; 16];
const HASH: [u8; 16] = [0xab; 16];

#[test]
#[ignore = "requires a local server.met fixture"]
fn local_server_list_fixture() -> Result<()> {
    let data = std::fs::read(
        std::env::var_os("PEREGRINE_QA_SERVER_MET").context("missing fixture path")?,
    )?;
    let rows = parse_met(&data)?;
    ensure!(!rows.is_empty());
    eprintln!(
        "server.met parsed {} usable addresses without connecting",
        rows.len()
    );
    Ok(())
}

fn file(size: u64) -> FileLink {
    FileLink {
        name: "local.bin".into(),
        size,
        hash: HASH,
    }
}

#[test]
fn met_skips_tags_filters_addresses_and_preserves_order() {
    let mut data = vec![0xe0, 5, 0, 0, 0];
    data.extend_from_slice(&[44, 33, 22, 11, 0x35, 0x12, 3, 0, 0, 0]);
    data.extend_from_slice(&[2, 1, 0, 1, 2, 0, b'h', b'i']);
    data.extend_from_slice(&[3, 5, 0, b'u', b's', b'e', b'r', b's', 5, 0, 0, 0]);
    data.extend_from_slice(&[0x89, 0x0c, 42]);
    data.extend_from_slice(&[10, 1, 2, 3, 0x35, 0x12, 0, 0, 0, 0]);
    data.extend_from_slice(&[33, 44, 55, 66, 0, 0, 0, 0, 0, 0]);
    data.extend_from_slice(&[44, 33, 22, 11, 0x35, 0x12, 0, 0, 0, 0]);
    data.extend_from_slice(&[11, 22, 33, 44, 1, 2, 0, 0, 0, 0]);
    for header in [0xe0, 0x0e] {
        data[0] = header;
        assert_eq!(
            parse_met(&data).unwrap(),
            [
                "44.33.22.11:4661".parse().unwrap(),
                "11.22.33.44:513".parse().unwrap()
            ]
        );
    }
    for n in 0..data.len() {
        assert!(
            parse_met(&data[..n]).is_err(),
            "accepted prefix of {n} bytes"
        );
    }
    data.push(0);
    assert!(parse_met(&data).is_err());
}

#[test]
fn met_rejects_excessive_counts_and_malformed_tags() {
    assert!(parse_met(&[0xff, 0, 0, 0, 0]).is_err());
    assert!(parse_met(&[0xe0, 1, 4, 0, 0]).is_err());
    assert!(parse_met(&vec![0; MAX_MET_BYTES + 1]).is_err());
    let mut record = vec![0xe0, 1, 0, 0, 0, 11, 22, 33, 44, 1, 2, 129, 0, 0, 0];
    assert!(parse_met(&record).is_err());
    record[11] = 1;
    record.extend_from_slice(&[0x87, 1, 0xff, 0xff, 0xff, 0xff]);
    assert!(parse_met(&record).is_err());
    record[15] = 0xfe;
    assert!(parse_met(&record).is_err());
}

#[test]
fn request_switches_at_the_legacy_part_boundary() {
    assert_eq!(
        &request(&file(4_290_048_000))[16..],
        &4_290_048_000u32.to_le_bytes()
    );
    for size in [4_290_048_001, 1 << 32, 1 << 38] {
        let body = request(&file(size));
        assert_eq!(&body[..16], &HASH);
        assert_eq!(&body[16..20], &[0; 4]);
        assert_eq!(&body[20..], &size.to_le_bytes());
    }
}

#[test]
fn source_ids_and_extended_records_are_validated_before_delivery() {
    let server = "42.43.44.45:4661".parse().unwrap();
    let own = u32::from_le_bytes([21, 22, 23, 24]);
    let data = [
        5, 11, 22, 33, 0, 1, 2, // Low ID. The last octet is the high byte.
        21, 22, 23, 24, 0x36, 0x12, // Own endpoint.
        42, 43, 44, 45, 0x35, 0x12, // The server itself.
        10, 99, 99, 99, 1, 2, 45, 44, 43, 42, 1, 2,
    ];
    let found = sources(&data, false, own, server).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].peer, "45.44.43.42:513".parse().unwrap());
    let mut extended = vec![2, 11, 22, 33, 44, 1, 2, 0x87];
    extended.extend_from_slice(&[1; 16]);
    extended.extend_from_slice(&[44, 33, 22, 11, 2, 1, 1]);
    let found = sources(&extended, true, own, server).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].peer, "44.33.22.11:258".parse().unwrap());
    for n in 0..extended.len() {
        assert!(sources(&extended[..n], true, own, server).is_err());
    }
    extended.push(0);
    assert!(sources(&extended, true, own, server).is_err());
}

async fn listener() -> (TcpListener, SocketAddrV4) {
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let SocketAddr::V4(address) = socket.local_addr().unwrap() else {
        unreachable!()
    };
    (socket, address)
}

async fn accept_login(listener: &TcpListener) -> TcpStream {
    let (mut socket, _) = listener.accept().await.unwrap();
    // Check exact wire bytes independently of the production tag decoder.
    let mut expected = IDENTITY.to_vec();
    expected.extend_from_slice(&[0, 0, 0, 0, 0x36, 0x12, 4, 0, 0, 0]);
    expected.extend_from_slice(&[2, 1, 0, 1, 9, 0]);
    expected.extend_from_slice(b"Paperwing");
    expected.extend_from_slice(&[3, 1, 0, 0x11, 60, 0, 0, 0]);
    expected.extend_from_slice(&[3, 1, 0, 0x20, 0x19, 1, 0, 0]);
    expected.extend_from_slice(&[3, 1, 0, 0xfb, 0, 0, 2, 0xff]);
    assert_eq!(socket.read_u8().await.unwrap(), 0xe3);
    assert_eq!(
        socket.read_u32_le().await.unwrap(),
        expected.len() as u32 + 1
    );
    assert_eq!(socket.read_u8().await.unwrap(), 1);
    let mut received = vec![0; expected.len()];
    socket.read_exact(&mut received).await.unwrap();
    assert_eq!(received, expected);
    socket
}

#[tokio::test]
async fn real_tcp_login_and_packed_reply_match_only_the_requested_file() {
    let (listener, address) = listener().await;
    let (tx, mut rx) = mpsc::channel(2);
    let size = (1 << 33) + 123;
    let link = file(size);
    let servers = [address, address];
    let session = async {
        let mut socket = accept_login(&listener).await;
        wire::send(&mut socket, 0xe3, 0x38, &[1, 0, b'!'])
            .await
            .unwrap();
        wire::send(&mut socket, 0xe3, 0x40, &[7, 0, 0, 0, 0, 1, 0, 0])
            .await
            .unwrap();
        let packet = wire::recv(&mut socket).await.unwrap();
        assert_eq!((packet.protocol, packet.opcode), (0xe3, 0x19));
        assert_eq!(&packet.body[..16], &HASH);
        assert_eq!(&packet.body[16..20], &[0; 4]);
        assert_eq!(&packet.body[20..], &size.to_le_bytes());
        let mut reply = vec![0x55; 16];
        reply.extend_from_slice(&[1, 11, 12, 13, 14, 1, 2]);
        wire::send(&mut socket, 0xe3, 0x42, &reply).await.unwrap();
        let mut reply = HASH.to_vec();
        reply.extend_from_slice(&[2, 44, 33, 22, 11, 2, 1, 44, 33, 22, 11, 2, 1]);
        wire::send(&mut socket, 0xd4, 0x42, &reply).await.unwrap();
        assert_eq!(socket.read(&mut [0; 1]).await.unwrap(), 0);
    };
    let (outcome, ()) = tokio::join!(discover(&link, IDENTITY, &servers, tx), session);
    outcome.unwrap();
    let found = rx.recv().await.unwrap();
    assert_eq!(found.peer, "44.33.22.11:258".parse().unwrap());
    assert_eq!(found.client_id, 7);
    assert_eq!(found.server, address);
    assert!(rx.recv().await.is_none());
}

#[tokio::test]
async fn one_login_streams_matching_batches_without_waiting_for_the_server_to_close() {
    let (server, address) = listener().await;
    let link = file(7_005_589_504);
    let (tx, mut rx) = mpsc::channel(1);
    let addresses = [address];
    let lookup = discover(&link, IDENTITY, &addresses, tx);
    let answer = async {
        let mut socket = accept_login(&server).await;
        wire::send(&mut socket, EDONKEY, ID_CHANGE, &[7, 0, 0, 0, 0, 1, 0, 0])
            .await
            .unwrap();
        let packet = wire::recv(&mut socket).await.unwrap();
        assert_eq!(packet.opcode, GET_SOURCES);
        assert_eq!(&packet.body[16..20], &[0; 4]);
        assert_eq!(&packet.body[20..], &link.size.to_le_bytes());
        // A matching response can be entirely unusable (a server-local Low ID).
        let mut first = HASH.to_vec();
        first.extend_from_slice(&[1, 11, 22, 33, 0, 0x36, 0x12]);
        wire::send(&mut socket, EDONKEY, FOUND_SOURCES, &first)
            .await
            .unwrap();
        // Wait until the client has had an opportunity to process the first frame.
        tokio::task::yield_now().await;
        let mut other = vec![0xee; 16];
        other.extend_from_slice(&[1, 11, 22, 33, 88, 0x36, 0x12]);
        wire::send(&mut socket, EDONKEY, FOUND_SOURCES, &other)
            .await
            .unwrap();
        let mut second = HASH.to_vec();
        second.extend_from_slice(&[1, 11, 22, 33, 44, 0x36, 0x12]);
        wire::send(&mut socket, PACKED, FOUND_SOURCES, &second)
            .await
            .unwrap();
        // The server will only send another batch once this candidate is delivered.
        assert_eq!(
            rx.recv().await.expect("second batch not delivered").peer,
            "11.22.33.44:4662".parse().unwrap()
        );
        let mut third = HASH.to_vec();
        third.extend_from_slice(&[2, 11, 22, 33, 44, 0x36, 0x12, 11, 22, 33, 55, 0x36, 0x12]);
        wire::send(&mut socket, EDONKEY, FOUND_SOURCES, &third)
            .await
            .unwrap();
        assert_eq!(
            rx.recv().await.expect("third batch not delivered").peer,
            "11.22.33.55:4662".parse().unwrap()
        );
        // EOF after a valid result is not a failed lookup.
        drop(socket);
        assert!(rx.recv().await.is_none());
    };
    let (result, ()) = timeout(Duration::from_secs(3), async {
        tokio::join!(lookup, answer)
    })
    .await
    .unwrap();
    result.unwrap();
}

#[tokio::test]
async fn valid_empty_batches_are_retryable_but_invalid_responses_are_rejected() {
    for valid in [true, false] {
        let (server, addr) = listener().await;
        let addresses = [addr];
        let link = file(7_005_589_504);
        let mut rejected = HashSet::new();
        let (tx, mut rx) = mpsc::channel(1);
        let lookup = search(&link, IDENTITY, &addresses, tx, &mut rejected);
        let answer = async {
            let mut socket = accept_login(&server).await;
            wire::send(&mut socket, EDONKEY, ID_CHANGE, &[7, 0, 0, 0, 0, 1, 0, 0])
                .await
                .unwrap();
            let packet = wire::recv(&mut socket).await.unwrap();
            assert_eq!(packet.opcode, GET_SOURCES);
            let mut reply = HASH.to_vec();
            reply.push(if valid { 0 } else { 1 });
            wire::send(&mut socket, EDONKEY, FOUND_SOURCES, &reply)
                .await
                .unwrap();
        };
        let (outcome, ()) = tokio::join!(lookup, answer);
        let reason = outcome.unwrap_err();
        assert_eq!(
            network::retry_delay(&reason, 0, 1, 100).is_some(),
            valid,
            "{reason:#}"
        );
        assert!(network::retry_delay(&reason, 1, 1, 100).is_none());
        assert_eq!(rejected.contains(&addr), !valid);
        assert!(rx.recv().await.is_none());
    }
}

// Simulate a server assigning a Low ID after the callback check. The
// synthetic addresses are only read from the channel, never dialed.
async fn respond_with_sources(mut socket: TcpStream, last_octets: &[u8]) {
    wire::send(&mut socket, 0xe3, 0x40, &[7, 0, 0, 0, 0, 1, 0, 0])
        .await
        .unwrap();
    let packet = wire::recv(&mut socket).await.unwrap();
    assert_eq!((packet.protocol, packet.opcode), (0xe3, 0x19));
    let mut reply = HASH.to_vec();
    reply.push(u8::try_from(last_octets.len()).unwrap());
    for &octet in last_octets {
        reply.extend_from_slice(&[11, 22, 33, octet, 0x36, 0x12]);
    }
    wire::send(&mut socket, 0xe3, 0x42, &reply).await.unwrap();
}

#[tokio::test]
async fn first_candidate_does_not_cut_off_a_slow_low_id_login() {
    let (fast, first) = listener().await;
    let (slow, second) = listener().await;
    let servers = [first, second];
    let link = file(1 << 33);
    let (tx, mut rx) = mpsc::channel(2);
    let mut pending = Box::pin(discover(&link, IDENTITY, &servers, tx));
    let delayed = tokio::select! {
        result = &mut pending => panic!("discovery ended before the second login: {result:?}"),
        delayed = async {
            let (early, delayed) = tokio::join!(accept_login(&fast), accept_login(&slow));
            respond_with_sources(early, &[1]).await;
            assert_eq!(rx.recv().await.unwrap().peer, "11.22.33.1:4662".parse().unwrap());
            delayed
        } => delayed,
    };

    // No socket I/O while time is paused. The first address is unverified,
    // so a server taking six seconds to assign an ID must still be queried.
    tokio::time::pause();
    let early_end = timeout(Duration::from_secs(6), &mut pending).await;
    tokio::time::resume();
    assert!(
        early_end.is_err(),
        "dropped the pending login: {early_end:?}"
    );
    let (result, ()) = tokio::join!(pending, respond_with_sources(delayed, &[2]));
    result.unwrap();
    assert_eq!(
        rx.recv().await.unwrap().peer,
        "11.22.33.2:4662".parse().unwrap()
    );
    assert!(rx.recv().await.is_none());
}

#[tokio::test]
async fn previously_rejected_peers_do_not_consume_the_source_limit() {
    let (server, address) = listener().await;
    let servers = [address];
    let link = file(1 << 33);
    let (tx, mut rx) = mpsc::channel(255);
    let mut rejected_servers = HashSet::new();
    let rejected_peers = (1..=128)
        .map(|n| SocketAddrV4::new(Ipv4Addr::new(11, 22, 33, n), 4662))
        .collect();
    let lookup = search_filtered(
        &link,
        IDENTITY,
        &servers,
        tx,
        &mut rejected_servers,
        rejected_peers,
    );
    let answer = async {
        let socket = accept_login(&server).await;
        respond_with_sources(socket, &(1..=129).collect::<Vec<_>>()).await;
    };
    let (result, ()) = tokio::join!(lookup, answer);
    result.unwrap();
    assert_eq!(
        rx.recv().await.unwrap().peer,
        "11.22.33.129:4662".parse().unwrap()
    );
    assert!(rx.recv().await.is_none());
}

#[tokio::test]
async fn refusal_or_missing_large_file_support_stops_before_lookup() {
    let (listener, address) = listener().await;
    let link = file(1 << 33);
    for (opcode, body) in [
        (0x05, &[][..]),
        (0x40, &[0; 4]),
        (0x40, &[1, 0, 0, 0, 1, 0, 0, 0]),
    ] {
        let session = async {
            let mut socket = accept_login(&listener).await;
            wire::send(&mut socket, 0xe3, opcode, body).await.unwrap();
            assert_eq!(socket.read(&mut [0; 1]).await.unwrap(), 0);
        };
        let (tx, _rx) = mpsc::channel(1);
        let (outcome, ()) = tokio::join!(query(&link, IDENTITY, address, &tx), session);
        assert!(outcome.is_err());
    }
}

#[tokio::test]
async fn dropping_discovery_closes_all_stalled_sockets() {
    let (first, one) = listener().await;
    let (second, two) = listener().await;
    let servers = [one, two];
    let (tx, mut rx) = mpsc::channel(1);
    let link = file(8);
    let mut pending = Box::pin(discover(&link, IDENTITY, &servers, tx));
    let (mut a, mut b) = tokio::select! {
        result = &mut pending => panic!("unexpected completion {result:?}"),
        pair = async { tokio::join!(accept_login(&first), accept_login(&second)) } => pair,
    };
    drop(pending);
    timeout(Duration::from_secs(2), async {
        assert!(rx.recv().await.is_none());
        assert_eq!(a.read(&mut [0; 1]).await.unwrap(), 0);
        assert_eq!(b.read(&mut [0; 1]).await.unwrap(), 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn stalled_server_and_closed_receiver_both_release_the_socket() {
    for stall in [true, false] {
        let (listener, address) = listener().await;
        let (tx, rx) = mpsc::channel(1);
        let servers = [address];
        let link = file(8);
        let mut pending = Box::pin(discover(&link, IDENTITY, &servers, tx));
        let mut socket = tokio::select! {
            result = &mut pending => panic!("unexpected completion {result:?}"),
            socket = accept_login(&listener) => socket,
        };
        if stall {
            // Advance only after real loopback I/O has completed.
            tokio::time::pause();
            tokio::time::advance(SESSION_TIMEOUT + Duration::from_secs(1)).await;
            let result = timeout(Duration::from_secs(1), pending).await.unwrap();
            assert!(result.is_err());
            tokio::time::resume();
        } else {
            drop(rx);
            timeout(Duration::from_secs(2), pending)
                .await
                .unwrap()
                .unwrap();
        }
        let closed = timeout(Duration::from_secs(2), socket.read(&mut [0; 1])).await;
        assert_eq!(closed.unwrap().unwrap(), 0);
    }
}

#[tokio::test]
async fn valid_small_file_reply_survives_server_refusal_and_limits_source_count() {
    let (refusing, first) = listener().await;
    let (serving, second) = listener().await;
    let servers = [first, second];
    let link = file(1234);
    let (tx, mut rx) = mpsc::channel(255);
    let reject = async {
        let mut socket = accept_login(&refusing).await;
        wire::send(&mut socket, 0xe3, 0x05, &[]).await.unwrap();
    };
    let answer = async {
        let mut socket = accept_login(&serving).await;
        wire::send(&mut socket, 0xe3, 0x40, &[9, 0, 0, 0])
            .await
            .unwrap();
        let packet = wire::recv(&mut socket).await.unwrap();
        assert_eq!((packet.protocol, packet.opcode), (0xe3, 0x19));
        assert_eq!(&packet.body[..16], &HASH);
        assert_eq!(&packet.body[16..], &1234u32.to_le_bytes());
        let mut reply = HASH.to_vec();
        reply.push(255);
        for i in 1..=255 {
            reply.extend_from_slice(&[11, 22, 33, i, 0x36, 0x12]);
        }
        wire::send(&mut socket, 0xe3, 0x42, &reply).await.unwrap();
    };
    let (outcome, (), ()) = tokio::join!(discover(&link, IDENTITY, &servers, tx), reject, answer);
    outcome.unwrap();
    assert_eq!(rx.len(), MAX_SOURCES);
    while let Some(found) = rx.recv().await {
        assert_eq!(found.client_id, 9);
        assert_eq!(found.server, second);
    }
}
