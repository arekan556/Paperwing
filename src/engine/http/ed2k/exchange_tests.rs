//! Source exchange over the normal downloader, using only loopback listeners.
use super::*;

// Simulate a peer with SX2 and classic multipackets, but no extended
// filename request. This works for both the original and the referred peer.
async fn await_start(file: &Fixture, peer: &TcpListener) -> Result<TcpStream> {
    let (mut socket, _) = timeout(Duration::from_secs(2), peer.accept()).await??;
    socket.set_nodelay(true)?;
    frame(&mut socket, 0x01).await?;
    let mut hello = vec![7; 16];
    hello.extend([127, 0, 0, 1, 0x36, 0x12, 2, 0, 0, 0]);
    hello.extend([0x83, 0xfa, 2, 0, 0, 0]);
    hello.extend([0x83, 0xfe, 0, 4, 0, 0]);
    hello.extend([0; 6]);
    send(&mut socket, 0xe3, 0x4c, &hello).await?;
    let hash = file.link.hash;
    assert_eq!(frame(&mut socket, 0x58).await?, hash);
    let mut name = hash.to_vec();
    name.extend(b"\x01\0x");
    send(&mut socket, 0xe3, 0x59, &name).await?;
    assert_eq!(frame(&mut socket, 0x54).await?, hash);
    Ok(socket)
}

async fn await_query(file: &Fixture, peer: &TcpListener) -> Result<TcpStream> {
    let mut socket = await_start(file, peer).await?;
    let packet = timeout(Duration::from_secs(2), recv(&mut socket)).await??;
    assert_eq!((packet.protocol, packet.opcode), (0xc5, 0x92));
    let mut expected = file.link.hash.to_vec();
    expected.extend([0x83, 4, 0, 0]);
    assert_eq!(packet.body, expected);
    Ok(socket)
}

fn referrals(hash: [u8; 16], peers: &[&TcpListener]) -> Result<Vec<u8>> {
    let mut answer = vec![4];
    answer.extend(hash);
    answer.extend((peers.len() as u16).to_le_bytes());
    for peer in peers {
        answer.extend([1, 0, 0, 127]); // Hybrid ID for 127.0.0.1.
        answer.extend(peer.local_addr()?.port().to_le_bytes());
        answer.extend([0; 23]);
    }
    Ok(answer)
}

#[tokio::test]
async fn packed_answer_adds_one_peer_while_queued_without_recursive_queries() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let first = listener().await?;
    let next = listener().await?;
    let (result, done) = file
        .run(2, &[&first], async |progress, _| {
            let mut socket = await_query(&file, &first).await?;
            send(&mut socket, 0xc5, 0x60, &[11, 0]).await?;
            let body = referrals(file.link.hash, &[&first, &next, &next])?;
            send(&mut socket, 0xd4, 0x84, &body).await?;
            let mut referred = await_start(&file, &next).await?;
            let sample =
                live_state(progress, |s| s.confirmed == 2 && s.best_rank == Some(11)).await?;
            assert_eq!(sample.candidates, 2);
            send(&mut referred, 0xe3, 0x55, &[]).await?;
            // A recursive source query would displace the expected block request.
            file.send_part(referred, 0, b"good").await?;
            assert!(recv(&mut socket).await.is_err());
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    Ok(())
}

#[tokio::test]
async fn wrong_hash_consumes_the_request_without_interrupting_the_grant() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let first = listener().await?;
    let trap = listener().await?;
    let (result, done) = file
        .run(2, &[&first], async |progress, _| {
            let mut socket = await_query(&file, &first).await?;
            let mut unrelated = file.link.hash;
            unrelated[0] ^= 1;
            for hash in [unrelated, file.link.hash] {
                send(&mut socket, 0xc5, 0x84, &referrals(hash, &[&trap])?).await?;
            }
            // The rank is a barrier after both answers.
            send(&mut socket, 0xc5, 0x60, &[9, 0]).await?;
            let state = live_state(progress, |s| s.best_rank == Some(9)).await?;
            assert_eq!(state.candidates, 1);
            send(&mut socket, 0xe3, 0x55, &[]).await?;
            tokio::select! {
                biased;
                _ = trap.accept() => panic!("accepted a mismatched or unsolicited source"),
                result = file.send_part(socket, 0, b"good") => { result?; }
            }
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    Ok(())
}

#[tokio::test]
async fn silent_peer_cannot_elicit_sources_or_delay_a_granted_block() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let first = listener().await?;
    let (result, done) = file
        .run(1, &[&first], async |_, _| {
            let mut socket = await_query(&file, &first).await?;
            // The peer never replies to our query. Instead it asks for sources
            // in both wire formats and grants the original download request.
            let mut direct = vec![4, 0, 0];
            direct.extend(file.link.hash);
            send(&mut socket, 0xc5, 0x83, &direct).await?;
            let mut multi = file.link.hash.to_vec();
            multi.extend([0x83, 4, 0, 0]);
            send(&mut socket, 0xc5, 0x92, &multi).await?;
            send(&mut socket, 0xe3, 0x55, &[]).await?;
            let mut socket = file.send_part(socket, 0, b"good").await?;
            assert!(recv(&mut socket).await.is_err());
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    Ok(())
}

#[tokio::test]
async fn late_answer_survives_the_original_uploader_dropping_mid_block() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let first = listener().await?;
    let spare = listener().await?;
    let (result, done) = file
        .run_with(1, retry_settings(0), async |server, _, _| {
            file.discover(server, &[&first]).await?;
            let mut socket = await_query(&file, &first).await?;
            send(&mut socket, 0xe3, 0x55, &[]).await?;
            let request = frame(&mut socket, 0x47).await?;
            assert_eq!(&request[..16], &file.link.hash);
            let body = referrals(file.link.hash, &[&spare])?;
            send(&mut socket, 0xc5, 0x84, &body).await?;
            socket.shutdown().await?;
            timeout(Duration::from_secs(2), file.upload(&spare, 0, b"good")).await??;
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    Ok(())
}

#[tokio::test]
async fn reconnecting_to_a_ranked_peer_does_not_repeat_the_exchange() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let first = listener().await?;
    let (result, done) = file
        .run_until(
            1,
            retry_settings(1),
            Duration::from_secs(1900),
            async |server, progress, _| {
                file.discover(server, &[&first]).await?;
                let mut socket = await_query(&file, &first).await?;
                send(&mut socket, 0xc5, 0x60, &[12, 0]).await?;
                live_state(progress, |s| s.best_rank == Some(12)).await?;
                drop(socket);
                advance_queue_clock(65).await;
                timeout(Duration::from_secs(2), file.discover(server, &[])).await??;
                advance_queue_clock(1740).await;
                let mut socket =
                    timeout(Duration::from_secs(2), await_start(&file, &first)).await??;
                send(&mut socket, 0xe3, 0x55, &[]).await?;
                file.send_part(socket, 0, b"good").await?;
                Ok(())
            },
        )
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    Ok(())
}

#[tokio::test]
async fn exchange_budgets_leave_later_upload_slots_available() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let mut listeners = Vec::new();
    for _ in 0..10 {
        listeners.push(listener().await?);
    }
    let peers: Vec<_> = listeners.iter().collect();
    let (result, done) = file
        .run_until(
            1,
            retry_settings(2),
            Duration::from_secs(240),
            async |server, progress, _| {
                // Five candidates in round one, then four new ones in round two.
                // Only the first four of each round may receive a source query.
                for (batch, cooling, delay) in [(&peers[..5], 5, 65), (&peers[5..9], 9, 125)] {
                    timeout(Duration::from_secs(2), file.discover(server, batch)).await??;
                    for (index, peer) in batch.iter().enumerate() {
                        let mut socket = if index < 4 {
                            await_query(&file, peer).await?
                        } else {
                            await_start(&file, peer).await?
                        };
                        send(&mut socket, 0xc5, 0x60, &[0, 0]).await?;
                        assert!(
                            timeout(Duration::from_secs(2), recv(&mut socket))
                                .await?
                                .is_err()
                        );
                    }
                    live_state(progress, |s| s.cooling == cooling).await?;
                    advance_queue_clock(delay).await;
                }
                // The job has already sent eight queries. Its next peer can
                // still grant a slot and complete the download without another.
                timeout(Duration::from_secs(2), file.discover(server, &peers[9..])).await??;
                let mut socket = await_start(&file, peers[9]).await?;
                send(&mut socket, 0xe3, 0x55, &[]).await?;
                file.send_part(socket, 0, b"good").await?;
                Ok(())
            },
        )
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    Ok(())
}
