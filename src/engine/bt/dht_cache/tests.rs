use super::*;
use anyhow::Context;
use futures_util::StreamExt;
use librqbit::dht::{Dht, DhtBuilder, DhtConfig};
use std::time::{Instant, SystemTime};
use tokio::{net::UdpSocket, time::timeout};

#[test]
fn cache_is_profile_local_bounded_and_contains_only_public_node_pairs() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let other = tempfile::tempdir()?;
    let good = (Id20::new([1; 20]), "8.8.8.8:6881".parse()?);
    let mut nodes = vec![
        good,
        (good.0, "1.1.1.1:6881".parse()?),
        (Id20::new([2; 20]), "8.8.8.9:1234".parse()?),
        (Id20::default(), "9.9.9.9:6881".parse()?),
    ];
    for addr in [
        "127.0.0.1:80",
        "192.168.1.1:53",
        "10.1.1.1:1234",
        "172.16.1.2:80",
        "169.254.1.1:1",
        "100.64.0.1:2",
        "0.0.0.0:1",
        "224.0.0.251:5353",
        "192.0.2.1:1234",
        "8.8.4.4:0",
        "[::1]:80",
        "[::ffff:127.0.0.1]:80",
    ] {
        nodes.push((Id20::new([3; 20]), addr.parse()?));
    }
    write(profile.path(), nodes)?;
    let path = profile.path().join(FILE);
    let expected = serde_json::json!([[good.0.as_string(), good.1.to_string()]]);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(&path)?)?,
        expected
    );
    assert_eq!(read(profile.path())?, vec![good]);
    assert!(read(other.path()).is_err());
    write(profile.path(), vec![])?;
    assert_eq!(read(profile.path())?, vec![good]);
    let many = (1..=100)
        .map(|n| (Id20::new([n; 20]), SocketAddr::from(([8, 8, n, 1], 6881))))
        .collect();
    write(profile.path(), many)?;
    assert_eq!(read(profile.path())?.len(), MAX_NODES);
    assert!(fs::metadata(path)?.len() <= MAX_BYTES);
    Ok(())
}

#[test]
fn a_rejected_prefix_does_not_hide_an_alternate_endpoint_for_the_same_id() -> Result<()> {
    let first = (Id20::new([1; 20]), "8.8.8.8:6881".parse()?);
    let alternate = (Id20::new([2; 20]), "1.1.1.1:6881".parse()?);
    let rejected = (alternate.0, "8.8.8.9:6881".parse()?);
    assert_eq!(
        public_nodes([first, rejected, alternate]),
        [first, alternate]
    );
    Ok(())
}

#[test]
fn damaged_stale_or_local_addresses_never_become_bootstrap_hints() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(FILE);
    fs::write(&path, b"{")?;
    assert!(read(dir.path()).is_err());
    fs::write(&path, vec![b' '; MAX_BYTES as usize + 1])?;
    assert!(read(dir.path()).is_err());
    let bad = serde_json::json!([
        ["ab".repeat(20), "127.0.0.1:6881"],
        ["zz".repeat(20), "8.8.8.8:6881"]
    ]);
    fs::write(&path, serde_json::to_vec(&bad)?)?;
    assert!(read(dir.path())?.is_empty());
    write(
        dir.path(),
        vec![(Id20::new([1; 20]), "8.8.8.8:6881".parse()?)],
    )?;
    File::options()
        .write(true)
        .open(&path)?
        .set_modified(SystemTime::now() - MAX_AGE - Duration::from_secs(1))?;
    assert!(read(dir.path()).is_err());
    Ok(())
}

const DEADLINE: Duration = Duration::from_secs(3);
const NODE: [u8; 20] = [0x42; 20];
const PEER: &[u8] = b"6:valuesl6:\x7f\x00\x00\x01\x1a\xe1e";

// Only numeric loopback addresses are supplied. No system DNS, public
// bootstrap servers, TCP listener, announcing or real torrent is involved.
async fn local_dht(bootstrap: &UdpSocket) -> Result<Dht> {
    Ok(DhtBuilder::with_config(DhtConfig {
        listen_addr: Some("127.0.0.1:0".parse()?),
        bootstrap_addrs: Some(vec![bootstrap.local_addr()?.to_string()]),
        ..Default::default()
    })
    .await?)
}

struct Query {
    bytes: Vec<u8>,
    sender: SocketAddr,
}

impl Query {
    async fn receive(socket: &UdpSocket) -> Result<Self> {
        timeout(DEADLINE, Self::read(socket)).await?
    }

    async fn read(socket: &UdpSocket) -> Result<Self> {
        let mut bytes = vec![0; 512];
        let (n, sender) = socket.recv_from(&mut bytes).await?;
        bytes.truncate(n);
        ensure!(sender.ip().is_loopback());
        Ok(Self { bytes, sender })
    }

    fn contains(&self, value: &[u8]) -> bool {
        self.bytes.windows(value.len()).any(|w| w == value)
    }

    async fn reply(self, socket: &UdpSocket, body: &[u8]) -> Result<()> {
        self.reply_as(socket, body, NODE).await
    }

    fn transaction(&self) -> Result<&[u8]> {
        self.bytes
            .windows(7)
            .find(|w| w.starts_with(b"1:t2:"))
            .context("missing DHT transaction id")
    }

    async fn reply_as(self, socket: &UdpSocket, body: &[u8], id: [u8; 20]) -> Result<()> {
        let tid = self.transaction()?;
        let reply = [b"d1:rd2:id20:".as_slice(), &id, body, b"e", tid, b"1:y1:re"].concat();
        socket.send_to(&reply, self.sender).await?;
        Ok(())
    }
}

#[tokio::test]
async fn missed_bootstrap_packet_retries_before_short_magnet_deadline() -> Result<()> {
    let bootstrap = UdpSocket::bind("127.0.0.1:0").await?;
    let dht = local_dht(&bootstrap).await?;
    let _stop = dht.cancellation_token().clone().drop_guard();
    let first = Query::receive(&bootstrap).await?;
    assert!(first.contains(b"9:find_node"));
    assert!(!first.contains(b"9:info_hash"));
    tokio::time::pause();
    // Advance through a five-second UDP timeout and randomized initial backoff.
    for _ in 0..10 {
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
    }
    tokio::time::resume();
    let retry = Query::receive(&bootstrap).await?;
    assert!(retry.contains(b"9:find_node"));
    assert!(!retry.contains(b"9:info_hash"));
    assert_ne!(first.bytes, retry.bytes);
    Ok(())
}

#[tokio::test]
async fn empty_bootstrap_reply_retries_until_there_is_a_route() -> Result<()> {
    let bootstrap = UdpSocket::bind("127.0.0.1:0").await?;
    let dht = local_dht(&bootstrap).await?;
    let _stop = dht.cancellation_token().clone().drop_guard();
    Query::receive(&bootstrap)
        .await?
        .reply(&bootstrap, b"5:nodes0:")
        .await?;
    timeout(DEADLINE, async {
        while dht.stats().responses == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert!(dht.responsive_nodes().is_empty());
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(5)).await;
    tokio::time::resume();
    let retry = Query::receive(&bootstrap).await?;
    assert!(retry.contains(b"9:find_node"));
    assert!(!retry.contains(b"9:info_hash"));
    Ok(())
}

#[tokio::test]
async fn protocol_errors_and_wrong_ids_cannot_verify_routing_contacts() -> Result<()> {
    let bootstrap = UdpSocket::bind("127.0.0.1:0").await?;
    let dht = local_dht(&bootstrap).await?;
    let _stop = dht.cancellation_token().clone().drop_guard();
    let wrong_id = UdpSocket::bind("127.0.0.1:0").await?;
    let error = UdpSocket::bind("127.0.0.1:0").await?;
    let mut contacts = b"5:nodes52:".to_vec();
    for (id, socket) in [(1, &wrong_id), (2, &error)] {
        contacts.extend([id; 20]);
        contacts.extend([127, 0, 0, 1]);
        contacts.extend(socket.local_addr()?.port().to_be_bytes());
    }
    Query::receive(&bootstrap)
        .await?
        .reply(&bootstrap, &contacts)
        .await?;
    for socket in [&wrong_id, &error] {
        let query = loop {
            let query = Query::receive(socket).await?;
            if query.contains(b"9:find_node") {
                break query;
            }
            ensure!(query.contains(b"4:ping"));
        };
        if socket.local_addr()? == wrong_id.local_addr()? {
            query.reply(socket, b"5:nodes0:").await?;
        } else {
            let reply = [
                b"d1:eli201e3:bade".as_slice(),
                query.transaction()?,
                b"1:y1:ee",
            ]
            .concat();
            socket.send_to(&reply, query.sender).await?;
        }
    }
    // Protocol errors still count as network activity for MDM's network watch.
    timeout(DEADLINE, async {
        while dht.stats().responses < 3 {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert_eq!(dht.stats().routing_table_size, 2);
    assert!(dht.responsive_nodes().is_empty());
    Ok(())
}

#[tokio::test]
async fn late_hints_are_private_and_requery_resets_deduplication() -> Result<()> {
    let dht = DhtBuilder::with_config(DhtConfig {
        listen_addr: Some("127.0.0.1:0".parse()?),
        bootstrap_addrs: Some(Vec::new()),
        ..Default::default()
    })
    .await?;
    let _stop = dht.cancellation_token().clone().drop_guard();
    let mut peers = dht.get_peers_for_metadata(Id20::new(NODE));
    let hint = UdpSocket::bind("127.0.0.1:0").await?;
    tokio::task::yield_now().await;
    dht.set_routing_hints(vec![(Id20::new(NODE), hint.local_addr()?); 8]);
    let query = Query::receive(&hint).await?;
    assert!(query.contains(b"9:get_peers"));
    let client = UdpSocket::bind("127.0.0.1:0").await?;
    let find = b"d1:ad2:id20:abcdefghijklmnopqrst6:target20:01234567890123456789e1:q9:find_node1:t2:ok1:y1:qe";
    client.send_to(find, query.sender).await?;
    let reply = Query::receive(&client).await?;
    assert!(reply.contains(b"5:nodes0:") && reply.contains(b"1:t2:ok"));
    assert_eq!(dht.stats().routing_table_size, 0);

    let alternate = UdpSocket::bind("127.0.0.1:0").await?;
    let mut body = b"5:nodes26:".to_vec();
    body.extend([9; 20]);
    body.extend([127, 0, 0, 1]);
    body.extend(alternate.local_addr()?.port().to_be_bytes());
    // A token from a node right on target must not trigger announce_peer.
    body.extend_from_slice(b"5:token1:t6:valuesl6:\x00\x00\x00\x00\x1a\xe16:\xe0\x00\x00\x01\x1a\xe16:\x7f\x00\x00\x01\x1a\xe16:\x7f\x00\x00\x01\x1a\xe1e");
    query.reply(&hint, &body).await?;
    let expected = Some("127.0.0.1:6881".parse()?);
    assert_eq!(timeout(DEADLINE, peers.next()).await?, expected);
    assert!(
        timeout(Duration::from_millis(40), peers.next())
            .await
            .is_err()
    );
    assert!(
        timeout(Duration::from_millis(40), Query::receive(&hint))
            .await
            .is_err()
    );
    let first = Query::receive(&alternate).await?;
    assert!(first.contains(b"9:get_peers"));
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(5100)).await;
    tokio::time::resume();
    timeout(DEADLINE, async {
        while dht.stats().timeouts == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    dht.requery_now();
    let retry = Query::receive(&hint).await?;
    assert!(retry.contains(b"9:get_peers"));
    retry.reply(&hint, &body).await?;
    assert_eq!(timeout(DEADLINE, peers.next()).await?, expected);
    let second = Query::receive(&alternate).await?;
    assert!(second.contains(b"9:get_peers"));
    assert_ne!(first.bytes, second.bytes);
    assert!(dht.responsive_nodes().is_empty());
    Ok(())
}

#[tokio::test]
async fn oversized_udp_datagram_does_not_stop_dht_replies() -> Result<()> {
    let bootstrap = UdpSocket::bind("127.0.0.1:0").await?;
    let dht = local_dht(&bootstrap).await?;
    let _stop = dht.cancellation_token().clone().drop_guard();
    let first = Query::receive(&bootstrap).await?;
    assert!(first.contains(b"9:find_node"));
    let client = UdpSocket::bind("127.0.0.1:0").await?;
    // WinSock reports WSAEMSGSIZE for this datagram. The next one is a valid ping.
    let oversized = client.send_to(&vec![0; 20 * 1024], first.sender).await;
    #[cfg(target_os = "macos")]
    let oversized = match oversized {
        // Darwin's default UDP send limit is smaller than the DHT read
        // buffer. Still exercise malformed datagram recovery on that host.
        Err(e) if e.raw_os_error() == Some(libc::EMSGSIZE) => {
            client.send_to(&vec![0; 8192], first.sender).await
        }
        result => result,
    };
    oversized?;
    let ping = b"d1:ad2:id20:abcdefghijklmnopqrste1:q4:ping1:t2:ok1:y1:qe";
    client.send_to(ping, first.sender).await?;
    let reply = Query::receive(&client).await?;
    assert_eq!(reply.sender, first.sender);
    assert!(reply.contains(b"1:t2:ok") && reply.contains(b"1:y1:r"));
    Ok(())
}

#[tokio::test]
async fn stale_or_invalid_dht_peers_do_not_hide_later_roots() -> Result<()> {
    let bootstrap = UdpSocket::bind("127.0.0.1:0").await?;
    let dht = local_dht(&bootstrap).await?;
    let _stop = dht.cancellation_token().clone().drop_guard();
    let mut sockets = Vec::new();
    let mut hints = Vec::new();
    for i in 1..=24 {
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        hints.push((Id20::new([i; 20]), socket.local_addr()?));
        sockets.push(socket);
    }
    dht.set_routing_hints(hints);
    let mut peers = dht.get_peers_for_metadata(Id20::default());
    for (wave, batch) in sockets.as_chunks::<8>().0.iter().enumerate() {
        if wave > 0 {
            tokio::time::pause();
            tokio::time::advance(Duration::from_millis(if wave == 1 { 2100 } else { 4100 })).await;
            tokio::time::resume();
        }
        for (i, socket) in batch.iter().enumerate() {
            let query = Query::receive(socket).await?;
            assert!(query.contains(b"9:get_peers"));
            if i == 0 {
                // The first candidate goes nowhere. The second batch only knows
                // port zero. A useful alternate is available in the last batch.
                let values: &[u8] = match wave {
                    0 => b"6:valuesl6:\x7f\x00\x00\x01\x00\x01e",
                    1 => b"6:valuesl6:\x7f\x00\x00\x01\x00\x00e",
                    _ => PEER,
                };
                query
                    .reply_as(socket, values, [(wave * 8 + 1) as u8; 20])
                    .await?;
            }
        }
        if wave == 0 {
            assert_eq!(
                timeout(DEADLINE, peers.next()).await?,
                Some("127.0.0.1:1".parse()?)
            );
        }
    }
    assert_eq!(
        timeout(DEADLINE, peers.next()).await?,
        Some("127.0.0.1:6881".parse()?)
    );
    Ok(())
}

#[tokio::test]
async fn all_cached_hints_reach_the_only_live_node_at_the_end() -> Result<()> {
    let bootstrap = UdpSocket::bind("127.0.0.1:0").await?;
    let dht = local_dht(&bootstrap).await?;
    let _stop = dht.cancellation_token().clone().drop_guard();
    check_hint_tail(&dht, 0).await
}

async fn check_hint_tail(dht: &Dht, live_roots: usize) -> Result<()> {
    let sockets = full_hint_list(dht).await?;
    let mut peers = dht.get_peers_for_metadata(Id20::default());
    // Only the last cached contact has an answer. A live routing-table
    // contact, when present, must not displace the final hint indefinitely.
    let mut checked = 0;
    for (advance_ms, slots) in [(0, 8), (2100, 16), (4000, 24), (2000, 32), (2000, 40)] {
        if advance_ms != 0 {
            tokio::time::pause();
            tokio::time::advance(Duration::from_millis(advance_ms)).await;
            tokio::time::resume();
        }
        let end = (slots - live_roots).min(sockets.len());
        for (index, socket) in sockets.iter().enumerate().take(end).skip(checked) {
            let query = Query::receive(socket)
                .await
                .with_context(|| format!("cached contact {} was skipped", index + 1))?;
            assert!(query.contains(b"9:get_peers"));
            if index == 31 {
                query.reply_as(socket, PEER, [32; 20]).await?;
            }
        }
        checked = end;
        if checked == sockets.len() {
            break;
        }
        assert!(
            timeout(Duration::from_millis(20), Query::receive(&sockets[checked]))
                .await
                .is_err(),
            "next wave was sent before its turn"
        );
    }
    assert_eq!(
        timeout(DEADLINE, peers.next()).await?,
        Some("127.0.0.1:6881".parse()?)
    );
    for (idx, socket) in sockets.iter().enumerate() {
        let mut packet = [0; 512];
        match socket.try_recv_from(&mut packet) {
            Ok((len, _)) => anyhow::bail!(
                "extra frame on hint {}: {:?}",
                idx + 1,
                String::from_utf8_lossy(&packet[..len])
            ),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

async fn full_hint_list(dht: &Dht) -> Result<Vec<UdpSocket>> {
    let mut hints = Vec::new();
    let mut sockets = Vec::new();
    for i in 1..=32 {
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        hints.push((Id20::new([i; 20]), socket.local_addr()?));
        sockets.push(socket);
    }
    dht.set_routing_hints(hints);
    Ok(sockets)
}

#[tokio::test]
async fn a_live_route_does_not_permanently_displace_the_last_cached_hint() -> Result<()> {
    let bootstrap = UdpSocket::bind("127.0.0.1:0").await?;
    let live = UdpSocket::bind("127.0.0.1:0").await?;
    let dht = local_dht(&bootstrap).await?;
    let _stop = dht.cancellation_token().clone().drop_guard();
    let mut contact = b"5:nodes26:".to_vec();
    contact.extend(NODE);
    contact.extend([127, 0, 0, 1]);
    contact.extend(live.local_addr()?.port().to_be_bytes());
    Query::receive(&bootstrap)
        .await?
        .reply(&bootstrap, &contact)
        .await?;
    let ready = tokio::sync::Notify::new();
    let exercise = async {
        timeout(DEADLINE, ready.notified()).await?;
        check_hint_tail(&dht, 1).await
    };
    tokio::pin!(exercise);
    let (mut finds, mut lookups, mut pings) = (0, 0, 0);
    // The worker's first health check can race the FIND_NODE response while
    // this route is still Unknown. Serve it separately from the file lookup.
    loop {
        tokio::select! {
            biased;
            query = Query::read(&live) => {
                let query = query?;
                if query.contains(b"1:q4:ping") {
                    pings += 1;
                    assert_eq!(pings, 1, "repeated maintenance ping");
                    assert!(!query.contains(b"9:info_hash"));
                    query.reply(&live, b"").await?;
                } else if query.contains(b"1:q9:find_node") {
                    finds += 1;
                    assert_eq!(finds, 1, "repeated bootstrap lookup");
                    query.reply(&live, b"5:nodes0:").await?;
                    ready.notify_one();
                } else {
                    assert!(query.contains(b"1:q9:get_peers") && query.contains(b"9:info_hash"));
                    lookups += 1;
                    assert_eq!(lookups, 1, "repeated GET_PEERS on the live route");
                    query.reply(&live, b"5:nodes0:").await?;
                }
            }
            result = &mut exercise => { result?; break; }
        }
    }
    assert_eq!((finds, lookups), (1, 1));
    Ok(())
}

#[tokio::test]
async fn ending_a_lookup_after_first_result_cancels_remaining_hint_waves() -> Result<()> {
    let bootstrap = UdpSocket::bind("127.0.0.1:0").await?;
    let dht = local_dht(&bootstrap).await?;
    let _stop = dht.cancellation_token().clone().drop_guard();
    let sockets = full_hint_list(&dht).await?;
    let mut peers = dht.get_peers_for_metadata(Id20::default());
    for (index, socket) in sockets[..8].iter().enumerate() {
        let query = Query::receive(socket).await?;
        if index == 0 {
            query.reply_as(socket, PEER, [1; 20]).await?;
        }
    }
    assert_eq!(
        timeout(DEADLINE, peers.next()).await?,
        Some("127.0.0.1:6881".parse()?)
    );
    drop(peers);
    tokio::task::yield_now().await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(64)).await;
    tokio::time::resume();
    tokio::time::sleep(Duration::from_millis(40)).await;
    for socket in &sockets {
        assert!(matches!(socket.try_recv_from(&mut [0; 512]), Err(e)
            if e.kind() == std::io::ErrorKind::WouldBlock));
    }
    Ok(())
}

#[tokio::test]
async fn eight_silent_roots_allow_a_fresh_ninth_contact() -> Result<()> {
    let bootstrap = UdpSocket::bind("127.0.0.1:0").await?;
    let dht = local_dht(&bootstrap).await?;
    let _stop = dht.cancellation_token().clone().drop_guard();
    let mut sockets = Vec::new();
    let mut hints = Vec::new();
    for i in 1..=9 {
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        hints.push((Id20::new([i; 20]), socket.local_addr()?));
        sockets.push(socket);
    }
    dht.set_routing_hints(hints);
    let mut peers = dht.get_peers(Id20::default(), None);
    for socket in &sockets[..8] {
        assert!(Query::receive(socket).await?.contains(b"9:get_peers"));
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(2100)).await;
    tokio::time::resume();
    let query = Query::receive(&sockets[8]).await?;
    assert!(query.contains(b"9:get_peers"));
    query.reply_as(&sockets[8], PEER, [9; 20]).await?;
    assert_eq!(
        timeout(DEADLINE, peers.next()).await?,
        Some("127.0.0.1:6881".parse()?)
    );
    Ok(())
}

#[tokio::test]
async fn a_chain_of_closer_dht_contacts_can_reach_a_peer_past_four_hops() -> Result<()> {
    let bootstrap = UdpSocket::bind("127.0.0.1:0").await?;
    let dht = local_dht(&bootstrap).await?;
    let _stop = dht.cancellation_token().clone().drop_guard();
    let mut socket = UdpSocket::bind("127.0.0.1:0").await?;
    dht.set_routing_hints(vec![(Id20::new(NODE), socket.local_addr()?)]);
    let mut peers = dht.get_peers(Id20::default(), None);
    for hop in 0..=6 {
        let query = Query::receive(&socket).await?;
        assert!(query.contains(b"9:get_peers"));
        let id = [NODE[0] - hop; 20];
        if hop == 6 {
            query.reply_as(&socket, PEER, id).await?;
            break;
        }
        let next = UdpSocket::bind("127.0.0.1:0").await?;
        let mut contact = b"5:nodes26:".to_vec();
        contact.extend([id[0] - 1; 20]);
        contact.extend([127, 0, 0, 1]);
        contact.extend(next.local_addr()?.port().to_be_bytes());
        query.reply_as(&socket, &contact, id).await?;
        socket = next;
    }
    assert_eq!(
        timeout(DEADLINE, peers.next()).await?,
        Some("127.0.0.1:6881".parse()?)
    );
    Ok(())
}

#[tokio::test]
async fn cancelling_discovery_releases_unanswered_queries_without_stopping_bootstrap() -> Result<()>
{
    let bootstrap = UdpSocket::bind("127.0.0.1:0").await?;
    let silent = UdpSocket::bind("127.0.0.1:0").await?;
    let dht = local_dht(&bootstrap).await?;
    let _stop = dht.cancellation_token().clone().drop_guard();
    dht.set_routing_hints(vec![(Id20::new(NODE), silent.local_addr()?)]);
    assert!(Query::receive(&bootstrap).await?.contains(b"9:find_node"));
    for i in 1..=4 {
        let stream = dht.get_peers(Id20::new([i; 20]), None);
        assert!(Query::receive(&silent).await?.contains(b"9:get_peers"));
        assert_eq!(dht.stats().outstanding_requests, 2);
        drop(stream);
        timeout(DEADLINE, async {
            while dht.stats().outstanding_requests != 1 {
                tokio::task::yield_now().await;
            }
        })
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn cached_route_finds_a_peer_from_one_reply_while_bootstrap_is_silent() -> Result<()> {
    let bootstrap = UdpSocket::bind("127.0.0.1:0").await?;
    let hint = UdpSocket::bind("127.0.0.1:0").await?;
    let dht = local_dht(&bootstrap).await?;
    let _stop = dht.cancellation_token().clone().drop_guard();
    dht.set_routing_hints(vec![(Id20::new(NODE), hint.local_addr()?)]);
    let started = Instant::now();
    let mut peers = dht.get_peers(Id20::new([1; 20]), None);
    let query = Query::receive(&hint).await?;
    assert!(query.contains(b"9:get_peers"));
    query.reply(&hint, PEER).await?;
    assert_eq!(
        timeout(DEADLINE, peers.next()).await?,
        Some("127.0.0.1:6881".parse()?)
    );
    eprintln!(
        "DHT cached lookup, one request and one reply in {:?}",
        started.elapsed()
    );
    assert!(dht.responsive_nodes().is_empty());
    assert!(
        timeout(Duration::from_millis(40), Query::receive(&hint))
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn stale_hint_cannot_delay_live_bootstrap_and_only_verified_contacts_are_exported()
-> Result<()> {
    let bootstrap = UdpSocket::bind("127.0.0.1:0").await?;
    let stale = UdpSocket::bind("127.0.0.1:0").await?;
    let live = UdpSocket::bind("127.0.0.1:0").await?;
    let dht = local_dht(&bootstrap).await?;
    let _stop = dht.cancellation_token().clone().drop_guard();
    dht.set_routing_hints(vec![(Id20::new([3; 20]), stale.local_addr()?)]);
    let mut peers = dht.get_peers(Id20::new([1; 20]), None);
    assert!(Query::receive(&stale).await?.contains(b"9:get_peers"));
    let bootstrap_query = Query::receive(&bootstrap).await?;
    assert!(bootstrap_query.contains(b"9:find_node"));
    let mut contact = b"5:nodes26:".to_vec();
    contact.extend(NODE);
    contact.extend([127, 0, 0, 1]);
    contact.extend(live.local_addr()?.port().to_be_bytes());
    let started = Instant::now();
    bootstrap_query.reply(&bootstrap, &contact).await?;
    let (mut find, mut lookup) = (0, 0);
    while find == 0 || lookup == 0 {
        let query = Query::receive(&live).await?;
        if query.contains(b"9:find_node") {
            find += 1;
            assert!(dht.responsive_nodes().is_empty());
            query.reply(&live, b"5:nodes0:").await?;
        } else if query.contains(b"9:get_peers") {
            lookup += 1;
            query.reply(&live, PEER).await?;
        } else {
            ensure!(query.contains(b"4:ping"));
        }
    }
    assert_eq!(
        timeout(DEADLINE, peers.next()).await?,
        Some("127.0.0.1:6881".parse()?)
    );
    eprintln!(
        "DHT fresh bootstrap after stale hint in {:?}",
        started.elapsed()
    );
    timeout(DEADLINE, async {
        while dht.responsive_nodes().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert_eq!((find, lookup), (1, 1));
    assert_eq!(
        dht.responsive_nodes(),
        vec![(Id20::new(NODE), live.local_addr()?)]
    );
    Ok(())
}
