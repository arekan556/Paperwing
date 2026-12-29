//! The virtual clock only advances between real loopback exchanges.
use super::*;

// Exercise the scheduler's request budget without opening hundreds of TCP
// connections. Each new directory round supplies different addresses.
#[tokio::test(start_paused = true)]
async fn queue_maintenance_per_peer_backoff_cannot_multiply_the_job_request_limit() {
    use super::super::{Source, Stage, queue::Queue};
    let settings = retry_settings(1);
    let mut queue = Queue::new(&settings);
    let server = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 4661);
    let mut attempts = 0;
    for round in 0..2 {
        queue.new_round();
        for n in 0..128 {
            queue.add(
                Source {
                    peer: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 5000 + round * 128 + n),
                    client_id: 1,
                    server,
                },
                true,
            );
        }
        while let Some(source) = queue.next(false) {
            attempts += 1;
            let error = std::io::Error::from(std::io::ErrorKind::ConnectionReset);
            queue.failed(source, Stage::Handshake, error.into(), &settings);
        }
        tokio::time::advance(Duration::from_millis(150)).await;
    }
    assert_eq!(
        attempts, 256,
        "all new sources take precedence over stale ones"
    );
    assert!(
        queue.next(false).is_none(),
        "one retry cannot launch a third batch"
    );
    assert!(queue.deferred_at(false).is_none());
}

#[tokio::test]
async fn queue_maintenance_keeps_a_live_rank_when_no_reader_can_take_a_replacement() -> Result<()> {
    let block = vec![0x23; PART_SIZE as usize];
    let file = Fixture::new(&[&block, &block, &block, &block, b"tail"])?;
    let (a, b, c, d, ranked, next) = (
        listener().await?,
        listener().await?,
        listener().await?,
        listener().await?,
        listener().await?,
        listener().await?,
    );
    let (result, done) = file
        .run(
            5,
            &[&a, &b, &c, &d, &ranked, &next],
            async |progress, pause| {
                let mut held = Vec::new();
                for (index, source) in [&a, &b, &c, &d].into_iter().enumerate() {
                    let mut stream = file.slot(source, index).await?;
                    frame(&mut stream, 0x47).await?;
                    held.push(stream);
                }
                let mut stream = file.await_upload(&ranked, 4).await?;
                send(&mut stream, 0xe3, 0x5c, &2u32.to_le_bytes()).await?;
                live_state(progress, |s| s.queued == 1 && s.transferring == 4).await?;
                advance_queue_clock(4).await;
                assert!(
                    timeout(Duration::from_millis(75), recv(&mut stream))
                        .await
                        .is_err(),
                    "abandoning a rank cannot free one of the four busy readers"
                );
                assert_eq!(progress.connections.load(Relaxed), 5);
                pause.send(true)?;
                assert!(recv(&mut stream).await.is_err());
                Ok(())
            },
        )
        .await?;
    assert!(!result?);
    assert_eq!(done, 0);
    Ok(())
}

#[tokio::test]
async fn queue_maintenance_a_parked_rank_remains_visible_until_the_reask() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let peer = listener().await?;
    let (result, done) = file
        .run_until(
            1,
            retry_settings(1),
            Duration::from_secs(120),
            async |server, progress, pause| {
                file.discover(server, &[&peer]).await?;
                let mut stream = file.await_upload(&peer, 0).await?;
                send(&mut stream, 0xe3, 0x5c, &43u32.to_le_bytes()).await?;
                drop(stream);
                advance_queue_clock(65).await;
                timeout(Duration::from_secs(1), file.discover(server, &[])).await??;
                let status =
                    live_state(progress, |s| s.queued == 1 && s.next_retry.is_some()).await?;
                assert_eq!(status.best_rank, Some(43));
                assert_eq!(progress.connections.load(Relaxed), 0);
                assert!(matches!(
                    progress.ed2k_phase(),
                    crate::model::PeerPhase::Ed2k {
                        waiting: 1,
                        transferring: 0,
                        ..
                    }
                ));
                pause.send(true)?;
                Ok(())
            },
        )
        .await?;
    assert!(!result?);
    assert_eq!(done, 0);
    Ok(())
}

#[tokio::test]
async fn queue_maintenance_repeated_priority_updates_do_not_hide_a_malformed_grant() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let peer = listener().await?;
    let (result, done) = file
        .run_with(1, retry_settings(0), async |server, _, _| {
            file.discover(server, &[&peer]).await?;
            let mut stream = file.await_upload(&peer, 0).await?;
            send(&mut stream, 0xe3, 0x5c, &8u32.to_le_bytes()).await?;
            send(&mut stream, 0xe3, 0x55, &[1]).await?;
            Ok(())
        })
        .await?;
    assert_eq!(done, 0);
    let err = result.unwrap_err();
    assert!(!err.is::<super::super::peer::Queued>(), "{err:#}");
    assert!(err.root_cause().to_string().contains("无效"), "{err:#}");
    Ok(())
}

#[tokio::test]
async fn queue_maintenance_an_unranked_revocation_can_also_free_a_busy_part() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let revoked = listener().await?;
    let spare = listener().await?;
    let (result, done) = file
        .run(2, &[&revoked, &spare], async |progress, _| {
            let mut stream = file.slot(&revoked, 0).await?;
            frame(&mut stream, 0x47).await?;
            let other = file.slot(&spare, 0).await?;
            send(&mut stream, 0xe3, 0x57, &[]).await?;
            live_state(progress, |s| s.confirmed == 2 && s.transferring == 0).await?;
            advance_queue_clock(4).await;
            timeout(Duration::from_secs(1), file.send_part(other, 0, b"good"))
                .await
                .expect("a revoked slot cannot hold the only part hostage")?;
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    Ok(())
}

#[tokio::test]
async fn queue_maintenance_reports_only_real_ranks_and_stops_on_pause() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let waiting = listener().await?;
    let failed = listener().await?;
    let options = Network {
        retry_delay_ms: 30_000,
        ..retry_settings(1)
    };
    let (result, done) = file
        .run_until(
            2,
            options,
            Duration::from_secs(3700),
            async |server, progress, pause| {
                file.discover(server, &[&waiting, &failed, &waiting])
                    .await?;
                let mut stream = file.await_upload(&waiting, 0).await?;
                let initial = live_state(progress, |s| s.confirmed == 1).await?;
                assert_eq!(initial.candidates, 2);
                assert_eq!(initial.queued, 0);
                assert_eq!(initial.best_rank, None);
                assert_eq!(initial.transferring, 0);
                assert_eq!(initial.kad, crate::model::KadState::Off);
                send(&mut stream, 0xe3, 0x5c, &33u32.to_le_bytes()).await?;
                send(&mut stream, 0xc5, 0x60, &12u16.to_le_bytes()).await?;
                drop_during_login(&failed).await?;
                let state =
                    live_state(progress, |s| s.best_rank == Some(12) && s.cooling == 1).await?;
                assert_eq!(state.confirmed, 1);
                assert_eq!(state.queued, 1);
                assert_eq!(state.connecting, 0);
                assert!(
                    (28..=30).contains(
                        &state
                            .next_retry
                            .unwrap()
                            .saturating_duration_since(std::time::Instant::now())
                            .as_secs()
                    )
                );
                pause.send(true)?;
                assert!(recv(&mut stream).await.is_err());
                advance_queue_clock(3600).await;
                tokio::select! {
                    _ = failed.accept() => panic!("a cooling peer was contacted after pause"),
                    _ = waiting.accept() => panic!("a queue position was renewed after pause"),
                    _ = server.accept() => panic!("discovery continued after pause"),
                    _ = sleep(Duration::from_millis(30)) => {}
                }
                Ok(())
            },
        )
        .await?;
    assert!(!result?);
    assert_eq!(done, 0);
    Ok(())
}

#[tokio::test]
async fn queue_maintenance_full_queue_cools_without_a_fictitious_rank() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let full = listener().await?;
    let ready = listener().await?;
    let (result, done) = file
        .run_until(1, retry_settings(1), Duration::from_secs(100), async |server, progress, _| {
            file.discover(server, &[&full]).await?;
            let mut stream = file.await_upload(&full, 0).await?;
            send(&mut stream, 0xe3, 0x5c, &[0, 0]).await?;
            drop(stream);
            let state = live_state(progress, |s| s.cooling == 1).await?;
            assert_eq!((state.queued, state.best_rank), (0, None));
            advance_queue_clock(65).await;
            timeout(Duration::from_secs(2), file.discover(server, &[&full, &ready])).await??;
            tokio::select! {
                _ = full.accept() => panic!("queue full triggered an immediate reconnect"),
                sent = timeout(Duration::from_secs(2), file.upload(&ready, 0, b"good")) => { sent??; }
            }
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    Ok(())
}

#[tokio::test]
async fn queue_maintenance_refresh_keeps_live_grant_and_clears_old_rank() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let held = listener().await?;
    let (result, done) = file
        .run_until(
            2,
            retry_settings(1),
            Duration::from_secs(100),
            async |server, progress, _| {
                file.discover(server, &[&held]).await?;
                let mut stream = file.await_upload(&held, 0).await?;
                send(&mut stream, 0xe3, 0x5c, &6u32.to_le_bytes()).await?;
                let sample = live_state(progress, |s| s.best_rank == Some(6)).await?;
                assert!(sample.next_retry.is_some());
                advance_queue_clock(65).await;
                timeout(Duration::from_secs(2), file.discover(server, &[&held])).await??;
                assert!(
                    timeout(Duration::from_millis(40), held.accept())
                        .await
                        .is_err()
                );
                send(&mut stream, 0xe3, 0x55, &[]).await?;
                let data = live_state(progress, |s| s.transferring == 1).await?;
                assert_eq!(
                    (data.queued, data.best_rank, data.next_retry),
                    (0, None, None)
                );
                file.send_part(stream, 0, b"good").await?;
                Ok(())
            },
        )
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    Ok(())
}

#[tokio::test]
async fn queue_maintenance_revoked_grant_frees_the_part_for_an_idle_peer() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let revoked = listener().await?;
    let spare = listener().await?;
    let (result, done) = file
        .run(2, &[&revoked, &spare], async |progress, _| {
            let mut stream = file.slot(&revoked, 0).await?;
            frame(&mut stream, 0x47).await?;
            let other = file.slot(&spare, 0).await?;
            send(&mut stream, 0xe3, 0x57, &[]).await?;
            send(&mut stream, 0xe3, 0x5c, &4u32.to_le_bytes()).await?;
            let state = live_state(progress, |s| s.best_rank == Some(4)).await?;
            assert_eq!(state.transferring, 0);
            assert_eq!(state.queued, 1);
            advance_queue_clock(4).await;
            assert!(
                timeout(Duration::from_secs(1), recv(&mut stream))
                    .await?
                    .is_err()
            );
            timeout(Duration::from_secs(1), file.send_part(other, 0, b"good")).await??;
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    Ok(())
}

#[tokio::test]
async fn queue_maintenance_unranked_timeout_tries_a_new_source_without_inventing_a_rank()
-> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let silent = listener().await?;
    let ready = listener().await?;
    let (result, done) = file
        .run_until(
            1,
            retry_settings(1),
            Duration::from_secs(100),
            async |server, progress, _| {
                file.discover(server, &[&silent, &ready]).await?;
                let mut stream = file.await_upload(&silent, 0).await?;
                advance_queue_clock(65).await;
                assert!(
                    timeout(Duration::from_secs(1), recv(&mut stream))
                        .await?
                        .is_err()
                );
                let mut next =
                    timeout(Duration::from_secs(1), file.await_upload(&ready, 0)).await??;
                let sample = live_state(progress, |s| s.cooling == 1).await?;
                assert_eq!(
                    (sample.queued, sample.best_rank, sample.transferring),
                    (0, None, 0)
                );
                send(&mut next, 0xe3, 0x55, &[]).await?;
                file.send_part(next, 0, b"good").await?;
                Ok(())
            },
        )
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    Ok(())
}

#[tokio::test]
async fn queue_maintenance_an_incomplete_source_does_not_end_the_lookup() -> Result<()> {
    let head = vec![0x5c; PART_SIZE as usize];
    let file = Fixture::new(&[&head, b"tail"])?;
    let partial = listener().await?;
    let replacement = listener().await?;
    let (result, done) = file
        .run_with(1, retry_settings(1), async |server, progress, _| {
            file.discover(server, &[&partial]).await?;
            file.upload(&partial, 1, b"tail").await?;
            timeout(
                Duration::from_secs(2),
                file.discover(server, &[&partial, &replacement]),
            )
            .await
            .expect("a verified tail still leaves a missing head")?;
            assert_eq!(progress.done.load(Relaxed), 4);
            tokio::select! {
                _ = partial.accept() => panic!("recontacted the known tail-only source"),
                result = file.upload(&replacement, 0, &head) => { result?; }
            }
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, file.link.size);
    Ok(())
}

#[tokio::test]
async fn queue_maintenance_revocation_without_a_rank_is_not_downloading() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let peer = listener().await?;
    let (result, done) = file
        .run(1, &[&peer], async |progress, _| {
            let mut stream = file.slot(&peer, 0).await?;
            frame(&mut stream, 0x47).await?;
            live_state(progress, |s| s.transferring == 1).await?;
            send(&mut stream, 0xe3, 0x57, &[]).await?;
            let revoked = live_state(progress, |s| s.transferring == 0).await?;
            assert_eq!((revoked.queued, revoked.best_rank), (0, None));
            send(&mut stream, 0xe3, 0x55, &[]).await?;
            file.send_part(stream, 0, b"good").await?;
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    Ok(())
}

#[tokio::test]
async fn queue_maintenance_yields_a_ranked_socket_when_every_slot_is_taken() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let (a, b, c, d, ready) = (
        listener().await?,
        listener().await?,
        listener().await?,
        listener().await?,
        listener().await?,
    );
    let (result, done) = file
        .run(4, &[&a, &b, &c, &d, &ready], async |progress, _| {
            let mut queued = Vec::new();
            for (host, rank) in [(&a, 83u32), (&b, 7), (&c, 12), (&d, 9)] {
                let mut stream = file.await_upload(host, 0).await?;
                send(&mut stream, 0xe3, 0x5c, &rank.to_le_bytes()).await?;
                queued.push(stream);
            }
            assert!(
                timeout(Duration::from_millis(100), ready.accept())
                    .await
                    .is_err()
            );
            assert_eq!(progress.connections.load(Relaxed), 4);
            advance_queue_clock(4).await;
            let stream = timeout(Duration::from_secs(2), file.await_upload(&ready, 0))
                .await
                .expect("a confirmed queue must leave room for untried sources")?;
            assert!(
                timeout(Duration::from_secs(1), recv(&mut queued[0]))
                    .await?
                    .is_err()
            );
            assert!(progress.connections.load(Relaxed) <= 4);
            let mut stream = stream;
            send(&mut stream, 0xe3, 0x55, &[]).await?;
            file.send_part(stream, 0, b"good").await?;
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    assert_eq!(fs::read(&file.part)?, b"good");
    Ok(())
}

#[tokio::test]
async fn queue_maintenance_refreshes_while_ranked_and_skips_an_early_reask() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let queued = listener().await?;
    let ready = listener().await?;
    let (result, done) = file
        .run_until(1, retry_settings(1), Duration::from_secs(100), async |server, progress, _| {
            file.discover(server, &[&queued]).await?;
            let mut stream = file.await_upload(&queued, 0).await?;
            send(&mut stream, 0xe3, 0x5c, &13u32.to_le_bytes()).await?;
            drop(stream);
            live_state(progress, |s| s.best_rank == Some(13) && progress.connections.load(Relaxed) == 0).await?;
            advance_queue_clock(65).await;
            timeout(Duration::from_secs(2), file.discover(server, &[&queued, &ready]))
                .await
                .expect("a peer retaining our rank must not stop discovery")?;
            tokio::select! {
                _ = queued.accept() => panic!("reconnected before the queue reask interval"),
                sent = timeout(Duration::from_secs(2), file.upload(&ready, 0, b"good")) => { sent??; }
            }
            Ok(())
        })
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    Ok(())
}

#[tokio::test]
async fn queue_maintenance_reasks_the_same_peer_after_an_empty_refresh() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let queued = listener().await?;
    let (result, done) = file
        .run_until(
            1,
            retry_settings(1),
            Duration::from_secs(1900),
            async |server, progress, _| {
                file.discover(server, &[&queued]).await?;
                let (mut stream, identity) = file.await_upload_as(&queued, 1).await?;
                send(&mut stream, 0xc5, 0x60, &8u16.to_le_bytes()).await?;
                drop(stream);
                live_state(progress, |s| {
                    s.best_rank == Some(8) && progress.connections.load(Relaxed) == 0
                })
                .await?;
                advance_queue_clock(65).await;
                timeout(Duration::from_secs(2), file.discover(server, &[]))
                    .await
                    .expect("discover other sources while retaining the queue")?;
                advance_queue_clock(1725).await;
                assert!(
                    timeout(Duration::from_millis(50), queued.accept())
                        .await
                        .is_err()
                );
                advance_queue_clock(15).await;
                let (mut stream, reasked_as) =
                    timeout(Duration::from_secs(2), file.await_upload_as(&queued, 1))
                        .await
                        .expect("the original ranked source disappeared from the server list")?;
                assert_eq!(reasked_as, identity);
                send(&mut stream, 0xe3, 0x55, &[]).await?;
                file.send_part(stream, 0, b"good").await?;
                Ok(())
            },
        )
        .await?;
    assert!(result?);
    assert_eq!(done, 4);
    Ok(())
}
