use super::packet::Target;
use super::*;
use crate::ed2k::FileLink;
use flate2::{Compression, write::ZlibEncoder};
use std::io::Write;
use std::time::Duration;
use tokio::{net::UdpSocket, time::timeout};

// Wire IDs consist of four little-endian words in most-significant-first order.
const ID: [u8; 16] = [3, 2, 1, 0, 7, 6, 5, 4, 11, 10, 9, 8, 15, 14, 13, 12];

fn contact(ip: [u8; 4], port: u16, version: u8) -> Vec<u8> {
    let mut bytes = ID.to_vec();
    bytes.extend(ip.into_iter().rev());
    bytes.extend(port.to_le_bytes());
    bytes.extend([0x36, 0x12, version]);
    bytes
}

#[test]
fn reads_versioned_nodes_without_trusting_embedded_keys_or_tcp_ports() {
    for (version, edition, extra) in [(1, None, 0), (2, None, 9), (3, Some(1), 0), (3, Some(0), 9)]
    {
        let mut bytes = vec![0, 0, 0, 0, version, 0, 0, 0];
        if let Some(flag) = edition {
            bytes.extend([flag, 0, 0, 0]);
        }
        bytes.extend([1, 0, 0, 0]);
        bytes.extend(&ID);
        bytes.extend([78, 56, 34, 12, 0x40, 0x12, 0x36, 0x12, 8]);
        bytes.extend(vec![0xa5; extra]);
        let seeds = nodes(&bytes).expect("valid nodes.dat");
        assert_eq!(seeds.len(), 1);
        assert_eq!(seeds[0].id, ID);
        assert_eq!(seeds[0].addr, "12.34.56.78:4672".parse().unwrap());
        for n in 0..bytes.len() {
            assert!(nodes(&bytes[..n]).is_none());
        }
        bytes.push(0);
        assert!(nodes(&bytes).is_none());
    }
}

#[test]
fn skips_unsafe_seed_addresses_and_rejects_ambiguous_files() {
    let mut bytes = vec![0, 0, 0, 0, 1, 0, 0, 0, 7, 0, 0, 0];
    for (ip, port, version) in [
        ([10, 0, 0, 1], 4662, 8),
        ([127, 0, 0, 2], 4662, 8),
        ([169, 254, 1, 1], 4662, 8),
        ([224, 0, 0, 1], 4662, 8),
        ([12, 34, 56, 78], 53, 8),
        ([12, 34, 56, 78], 4662, 1),
        ([12, 34, 56, 78], 0, 8),
    ] {
        bytes.extend(contact(ip, port, version));
    }
    assert!(nodes(&bytes).unwrap().is_empty());
    for (offset, value) in [(0, 1), (4, 0), (4, 4), (8, 255)] {
        let mut bad = bytes.clone();
        bad[offset] = value;
        assert!(nodes(&bad).is_none());
    }
}

fn file() -> FileLink {
    FileLink {
        name: "private-name.bin".into(),
        hash: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
        size: 0x01_0203_0405,
    }
}

fn responder() -> Node {
    Node {
        id: [0x55; 16],
        addr: "12.34.56.78:4672".parse().unwrap(),
    }
}

#[test]
fn requests_use_kad_word_order_recipient_id_and_full_file_size() {
    let target = Target::new(&file());
    let mut expected = vec![0xe4, 0x21, 0x0b];
    expected.extend(ID);
    expected.extend([0x55; 16]);
    assert_eq!(target.lookup(responder()), expected);
    let mut expected = vec![0xe4, 0x34];
    expected.extend(ID);
    expected.extend([0, 0, 5, 4, 3, 2, 1, 0, 0, 0]);
    assert_eq!(target.search(), expected);
    let mut near = Node {
        id: ID,
        ..responder()
    };
    near.id[12] ^= 1;
    assert_eq!(target.distance(near), 1);
    let mut far = Node {
        id: ID,
        ..responder()
    };
    far.id[3] ^= 1;
    assert_eq!(target.distance(far), 1 << 120);
}

fn packed(packet: &[u8]) -> Vec<u8> {
    let mut stream = ZlibEncoder::new(vec![0xe5, packet[1]], Compression::fast());
    stream.write_all(&packet[2..]).unwrap();
    stream.finish().unwrap()
}

fn routes(count: u8) -> Vec<u8> {
    let mut bytes = vec![0xe4, 0x29];
    bytes.extend(ID);
    bytes.push(count);
    bytes
}

#[test]
fn accepts_only_matching_bounded_routes_and_complete_zlib_streams() {
    let target = Target::new(&file());
    let mut list = routes(2);
    list.extend(contact([12, 34, 56, 78], 4672, 8));
    list.extend(contact([192, 168, 1, 1], 4672, 8));
    for mut frame in [list.clone(), packed(&list)] {
        let found = target.contacts(&frame).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].addr, responder().addr);
        for n in 0..frame.len() {
            assert!(target.contacts(&frame[..n]).is_none(), "truncated at {n}");
        }
        frame.push(0);
        assert!(target.contacts(&frame).is_none());
    }
    for i in [0, 1, 2, 18] {
        let mut bad = list.clone();
        bad[i] ^= 1;
        assert!(target.contacts(&bad).is_none());
    }
    let mut excess = routes(12);
    excess.extend(contact([12, 34, 56, 78], 4672, 8).repeat(12));
    assert!(target.contacts(&excess).is_none());
    list.extend(vec![0; 65_536]);
    assert!(target.contacts(&packed(&list)).is_none());
}

fn reply(sender: Node, count: u16) -> Vec<u8> {
    let mut bytes = vec![0xe4, 0x3b];
    bytes.extend(sender.id);
    bytes.extend(ID);
    bytes.extend(count.to_le_bytes());
    bytes
}

fn direct(ip: [u8; 4], port: u16, kind: u8, options: u8) -> Vec<u8> {
    let mut record = vec![0xab; 16];
    record.extend([5, 9, 1, 0, 0xff, kind, 3, 1, 0, 0xfe]);
    record.extend(ip.into_iter().rev());
    record.extend([8, 1, 0, 0xfd]);
    record.extend(port.to_le_bytes());
    record.extend([9, 1, 0, 0xf3, options]);
    record.extend([11, 1, 0, 2, 5, 4, 3, 2, 1, 0, 0, 0]);
    record
}

#[test]
fn validates_responder_target_source_type_endpoint_encryption_and_file_size() {
    let target = Target::new(&file());
    let sender = responder();
    let mut frame = reply(sender, 10);
    for kind in 1..=6 {
        frame.extend(direct([23, 45, 67, 89], 4660 + kind as u16, kind, 3));
    }
    frame.extend(direct([46, 56, 33, 19], 4662, 1, 7));
    frame.extend(direct([10, 0, 0, 1], 4662, 1, 0));
    frame.extend(direct([12, 34, 56, 78], 4672, 1, 0));
    frame.extend(direct([23, 45, 67, 89], 53, 4, 0));
    for bytes in [&frame, &packed(&frame)] {
        let found = target.sources(sender, bytes).unwrap();
        assert_eq!(
            found,
            [
                "23.45.67.89:4661".parse().unwrap(),
                "23.45.67.89:4664".parse().unwrap(),
            ]
        );
    }
    for n in 0..frame.len() {
        assert!(target.sources(sender, &frame[..n]).is_none());
    }
    for index in [0, 1, 2, 18, 34] {
        let mut bad = frame.clone();
        bad[index] ^= 1;
        assert!(target.sources(sender, &bad).is_none());
    }
    let mut wrong_size = reply(sender, 1);
    wrong_size.extend(direct([23, 45, 67, 89], 4662, 4, 0));
    *wrong_size.last_mut().unwrap() = 1;
    assert!(target.sources(sender, &wrong_size).unwrap().is_empty());
    let mut duplicate = reply(sender, 1);
    let mut item = direct([23, 45, 67, 89], 4662, 4, 0);
    item[16] += 1;
    item.extend([9, 1, 0, 0xf3, 0]);
    duplicate.extend(item);
    assert!(target.sources(sender, &duplicate).is_none());
}

#[tokio::test]
async fn missing_or_empty_directory_is_distinct_from_a_corrupt_directory() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("nodes.dat");
    let (tx, mut rx) = mpsc::channel(1);
    let file = file();
    let lookup = || from_path(&path, &file, tx.clone(), HashSet::new());
    assert_eq!(lookup().await, KadState::NoBootstrap);
    std::fs::write(&path, [0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(lookup().await, KadState::NoBootstrap);
    std::fs::write(&path, [1, 2, 3]).unwrap();
    assert_eq!(lookup().await, KadState::Unavailable);
    std::fs::write(&path, vec![0; 200_000]).unwrap();
    assert_eq!(lookup().await, KadState::Unavailable);
    assert!(rx.try_recv().is_err());
}

// Every socket is a real loopback UDP socket. Synthetic source IPs are only
// observed on the output channel. No TCP transfer is started by these tests.
async fn local_seed(path: &Path, near: bool) -> (UdpSocket, Node) {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let mut id = ID;
    id[if near { 12 } else { 3 }] ^= 0x40;
    let port = socket.local_addr().unwrap().port();
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    let mut bytes = vec![0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0];
    let mut record = contact([127, 0, 0, 1], port, 8);
    record[..16].copy_from_slice(&id);
    bytes.extend(record);
    std::fs::write(path, bytes).unwrap();
    (socket, Node { id, addr })
}

async fn receive(socket: &UdpSocket) -> (Vec<u8>, std::net::SocketAddr) {
    let mut raw = [0; 100];
    let (n, from) = timeout(Duration::from_secs(2), socket.recv_from(&mut raw))
        .await
        .unwrap()
        .unwrap();
    assert!(from.ip().is_loopback());
    (raw[..n].to_vec(), from)
}

#[tokio::test]
async fn loopback_search_checks_port_id_key_and_prior_rejections_across_packets() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("nodes.dat");
    let (socket, seed) = local_seed(&path, true).await;
    let file = file();
    let (tx, mut rx) = mpsc::channel(4);
    let rejected = HashSet::from(["23.45.67.89:4663".parse().unwrap()]);
    let service = async {
        let (request, caller) = receive(&socket).await;
        assert_eq!(request, [&[0xe4, 0x21, 11][..], &ID, &seed.id].concat());
        let mut wrong_key = routes(0);
        wrong_key[2] ^= 1;
        socket.send_to(&wrong_key, caller).await.unwrap();
        socket.send_to(&packed(&routes(0)), caller).await.unwrap();
        let (request, caller) = receive(&socket).await;
        assert_eq!(
            request,
            [&[0xe4, 0x34][..], &ID, &[0, 0, 5, 4, 3, 2, 1, 0, 0, 0]].concat()
        );
        let mut fake = reply(seed, 1);
        fake.extend(direct([34, 56, 78, 90], 4662, 1, 0));
        let other_port = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        other_port.send_to(&fake, caller).await.unwrap();
        fake[2] ^= 1;
        socket.send_to(&fake, caller).await.unwrap();
        let mut good = reply(seed, 3);
        good.extend(direct([23, 45, 67, 89], 4663, 4, 0));
        good.extend(direct([23, 45, 67, 89], 4662, 4, 0).repeat(2));
        socket.send_to(&packed(&good), caller).await.unwrap();
        let mut another = reply(seed, 1);
        another.extend(direct([45, 67, 89, 23], 4664, 4, 0));
        socket.send_to(&another, caller).await.unwrap();
    };
    let (status, ()) = tokio::join!(from_path(&path, &file, tx, rejected), service);
    assert_eq!(status, KadState::Ready(2));
    assert_eq!(
        rx.recv().await.unwrap().peer,
        "23.45.67.89:4662".parse().unwrap()
    );
    assert_eq!(
        rx.recv().await.unwrap().peer,
        "45.67.89.23:4664".parse().unwrap()
    );
    assert!(rx.recv().await.is_none());
}

#[tokio::test]
async fn a_distant_routing_node_does_not_receive_file_size() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("nodes.dat");
    let (socket, _) = local_seed(&path, false).await;
    let (tx, _rx) = mpsc::channel(1);
    let file = file();
    let service = async {
        let (_, caller) = receive(&socket).await;
        socket.send_to(&routes(0), caller).await.unwrap();
    };
    let (status, ()) = tokio::join!(from_path(&path, &file, tx, HashSet::new()), service);
    assert_eq!(status, KadState::Ready(0));
    assert!(socket.try_recv_from(&mut [0; 32]).is_err());
}

#[tokio::test]
async fn closing_the_queue_cancels_a_silent_node_before_timeout() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("nodes.dat");
    let (socket, _) = local_seed(&path, true).await;
    let (tx, rx) = mpsc::channel(1);
    let file = file();
    let pending = from_path(&path, &file, tx, HashSet::new());
    tokio::pin!(pending);
    tokio::select! {
        _ = receive(&socket) => (),
        _ = &mut pending => panic!("lookup stopped before sending"),
    }
    drop(rx);
    timeout(Duration::from_millis(300), pending).await.unwrap();
}

#[test]
fn iterative_lookup_prioritizes_closer_referrals_and_limits_repeated_hosts() {
    let target = Target::new(&file());
    let mut frontier = Frontier::default();
    let candidate = |distance: u8, last: u8, port: u16| {
        let mut id = ID;
        id[12] ^= distance;
        Node {
            id,
            addr: SocketAddrV4::new(Ipv4Addr::new(23, 45, 67, last), port),
        }
    };
    frontier.offer(&target, responder());
    frontier.offer(&target, candidate(2, 2, 4662));
    let first = frontier.next().unwrap();
    assert_eq!(first.addr, "23.45.67.2:4662".parse().unwrap());
    frontier.offer(&target, candidate(1, 2, 4700)); // Same host, different port/ID.
    frontier.offer(&target, candidate(2, 3, 4662)); // Same node ID, different IP.
    frontier.offer(&target, candidate(3, 4, 4662));
    frontier.offer(&target, candidate(4, 5, 4662));
    assert_eq!(
        frontier.next().unwrap().addr,
        "23.45.67.4:4662".parse().unwrap()
    );
    assert_eq!(frontier.next().unwrap().addr, responder().addr);
    assert!(frontier.next().is_none());
}

#[test]
fn a_large_seed_list_cannot_expand_the_per_lookup_contact_budget() {
    let target = Target::new(&file());
    let mut frontier = Frontier::default();
    for n in (1..=120).rev() {
        let mut id = ID;
        id[12] ^= n;
        frontier.offer(
            &target,
            Node {
                id,
                addr: SocketAddrV4::new(Ipv4Addr::new(23, 45, n, 1), 4662),
            },
        );
    }
    let reached = std::iter::from_fn(|| frontier.next()).collect::<Vec<_>>();
    assert_eq!(reached.len(), 24);
    assert_eq!(reached[0].addr, "23.45.1.1:4662".parse().unwrap());
    assert_eq!(reached[23].addr, "23.45.24.1:4662".parse().unwrap());
}

#[test]
fn a_crowded_subnet_cannot_evict_every_independent_seed() {
    let target = Target::new(&file());
    let mut frontier = Frontier::default();
    frontier.offer(&target, responder());
    for n in (1..=100).rev() {
        let mut id = ID;
        id[12] ^= n;
        frontier.offer(
            &target,
            Node {
                id,
                addr: SocketAddrV4::new(Ipv4Addr::new(23, 45, 1, n), 4662),
            },
        );
    }
    let reached = std::iter::from_fn(|| frontier.next())
        .map(|node| node.addr)
        .collect::<Vec<_>>();
    assert_eq!(
        reached,
        [
            "23.45.1.1:4662".parse().unwrap(),
            "23.45.1.2:4662".parse().unwrap(),
            responder().addr,
        ]
    );
}

#[test]
fn ignores_low_ids_directed_broadcasts_and_udp_discovery_ports() {
    for ip in [[23, 45, 67, 0], [23, 45, 67, 255]] {
        assert!(node(&contact(ip, 4672, 8)).is_none());
        let mut frame = reply(responder(), 1);
        frame.extend(direct(ip, 4662, 4, 0));
        assert!(
            Target::new(&file())
                .sources(responder(), &frame)
                .unwrap()
                .is_empty()
        );
    }
    for port in [53, 123, 1900, 3702, 5353, 5355, 11211] {
        assert!(node(&contact([23, 45, 67, 89], port, 8)).is_none());
    }
}

#[test]
fn handles_short_blob_sizes_but_rejects_malformed_compact_flags() {
    let target = Target::new(&file());
    let mut frame = reply(responder(), 1);
    frame.extend([0x21; 16]);
    frame.extend([
        5, 0x89, 0xff, 4, 0x83, 0xfe, 89, 67, 45, 23, 0x88, 0xfd, 0x36, 0x12,
    ]);
    frame.extend([0x0a, 1, 0, 2, 8, 5, 4, 3, 2, 1, 0, 0, 0]);
    let mut good = frame.clone();
    good.extend([0x89, 0xf3, 0x03]);
    assert_eq!(
        target.sources(responder(), &good).unwrap(),
        ["23.45.67.89:4662".parse().unwrap()]
    );
    frame.extend([0x82, 0xf3, 1, 0, 7]);
    assert!(target.sources(responder(), &frame).is_none());
}

#[tokio::test]
async fn unanswered_request_expires_without_a_second_packet_or_candidates() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("nodes.dat");
    let (socket, _) = local_seed(&path, true).await;
    let (tx, mut rx) = mpsc::channel(1);
    let file = file();
    let pending = from_path(&path, &file, tx, HashSet::new());
    tokio::pin!(pending);
    tokio::select! {
        _ = receive(&socket) => (),
        _ = &mut pending => panic!("lookup stopped before sending"),
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(2)).await;
    assert_eq!(
        timeout(Duration::from_millis(100), pending).await.unwrap(),
        KadState::Unavailable
    );
    assert!(socket.try_recv_from(&mut [0; 32]).is_err());
    assert!(rx.recv().await.is_none());
}

#[tokio::test]
async fn follows_a_referral_to_a_second_local_node_without_revisiting_the_first() {
    let temp = tempfile::tempdir().unwrap();
    let (first, seed) = local_seed(&temp.path().join("first.dat"), false).await;
    let (second, next) = local_seed(&temp.path().join("second.dat"), true).await;
    let first_host = [12, 34, 56, 78];
    let second_host = [23, 45, 67, 89];
    let mut remote = seed;
    remote.addr.set_ip(first_host.into());
    let target = Target::new(&file());
    let (tx, mut rx) = mpsc::channel(2);
    let service = async {
        let (_, caller) = receive(&first).await;
        let mut list = routes(1);
        list.extend(next.id);
        list.extend(&contact(second_host, next.addr.port(), 8)[16..]);
        first.send_to(&list, caller).await.unwrap();
        let (lookup, caller) = receive(&second).await;
        assert_eq!(lookup, [&[0xe4, 0x21, 11][..], &ID, &next.id].concat());
        let mut cycle = routes(1);
        cycle.extend(seed.id);
        cycle.extend(&contact(first_host, seed.addr.port(), 8)[16..]);
        second.send_to(&cycle, caller).await.unwrap();
        let (query, caller) = receive(&second).await;
        assert_eq!(&query[..2], [0xe4, 0x34]);
        let mut response = reply(next, 1);
        response.extend(direct([45, 67, 89, 23], 4664, 4, 0));
        second.send_to(&response, caller).await.unwrap();
    };
    // Preserve the synthetic IPs for the routing policy, then redirect
    // the two known test endpoints to loopback at the transport boundary.
    let redirect = |mut n: Node| {
        assert!(matches!(
            n.addr.ip().octets(),
            [12, 34, 56, 78] | [23, 45, 67, 89]
        ));
        n.addr.set_ip(Ipv4Addr::LOCALHOST);
        probe(&target, n)
    };
    let lookup = walk(
        &target,
        vec![remote],
        tx,
        HashSet::new(),
        Instant::now() + Duration::from_secs(4),
        redirect,
    );
    let (status, ()) = tokio::join!(lookup, service);
    assert_eq!(status, KadState::Ready(1));
    assert_eq!(
        rx.recv().await.unwrap().peer,
        "45.67.89.23:4664".parse().unwrap()
    );
    assert!(first.try_recv_from(&mut [0; 100]).is_err());
}

#[tokio::test(start_paused = true)]
async fn walk_stops_at_three_outstanding_queries_even_with_a_full_frontier() {
    let target = Target::new(&file());
    let seeds = (1..=20)
        .map(|n| Node {
            id: [n; 16],
            addr: SocketAddrV4::new(Ipv4Addr::new(23, 45, n, 1), 4662),
        })
        .collect();
    let (tx, _rx) = mpsc::channel(1);
    let count = std::cell::Cell::new(0);
    let query = |_: Node| {
        count.set(count.get() + 1);
        std::future::pending()
    };
    let state = walk(
        &target,
        seeds,
        tx,
        HashSet::new(),
        Instant::now() + Duration::from_secs(1),
        query,
    )
    .await;
    assert_eq!(state, KadState::Unavailable);
    assert_eq!(count.get(), 3);
}

#[tokio::test(start_paused = true)]
async fn counts_only_delivered_peers_on_backpressure_and_enforces_the_source_budget() {
    let target = Target::new(&file());
    let query = |node: Node| {
        let peers = (1..=100)
            .map(|n| Source {
                peer: SocketAddrV4::new(Ipv4Addr::new(23, 45, n, 1), 4662),
                client_id: 0,
                server: node.addr,
            })
            .collect();
        std::future::ready(Some((Vec::new(), peers)))
    };
    for (capacity, count) in [(1, 1), (128, 64)] {
        let (tx, mut rx) = mpsc::channel(capacity);
        let end = Instant::now() + Duration::from_secs(1);
        let lookup = walk(&target, vec![responder()], tx, HashSet::new(), end, query);
        let state = timeout(Duration::from_secs(2), lookup).await.unwrap();
        assert_eq!(state, KadState::Ready(count));
        assert_eq!(rx.len(), count as usize);
        assert_eq!(
            rx.recv().await.unwrap().peer,
            "23.45.1.1:4662".parse().unwrap()
        );
    }
}
