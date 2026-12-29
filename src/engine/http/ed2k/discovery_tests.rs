//! Exercise both discovery paths with a private nodes.dat and real loopback
//! sockets. The Kad responder never supplies any external connection targets.
use super::*;
use crate::model::KadState;
use tokio::net::UdpSocket;

struct Seed {
    socket: UdpSocket,
    key: [u8; 16],
    id: [u8; 16],
}

impl Seed {
    async fn new(file: &Fixture) -> Result<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let mut key = file.link.hash;
        for word in key.as_chunks_mut::<4>().0 {
            word.reverse();
        }
        let mut id = key;
        id[12] ^= 1;
        let mut bytes = vec![0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0];
        bytes.extend(id);
        bytes.extend([1, 0, 0, 127]);
        bytes.extend(socket.local_addr()?.port().to_le_bytes());
        bytes.extend([0x36, 0x12, 8]);
        fs::write(file.dir.path().join("nodes.dat"), bytes)?;
        Ok(Self { socket, key, id })
    }

    async fn lookup(&self) -> Result<std::net::SocketAddr> {
        let mut bytes = [0; 128];
        let (len, caller) =
            timeout(Duration::from_secs(2), self.socket.recv_from(&mut bytes)).await??;
        assert!(caller.ip().is_loopback());
        assert_eq!(
            &bytes[..len],
            [&[0xe4, 0x21, 11][..], &self.key, &self.id].concat()
        );
        Ok(caller)
    }

    async fn return_routes(&self, caller: std::net::SocketAddr) -> Result<()> {
        let routes = [&[0xe4, 0x29][..], &self.key, &[0]].concat();
        self.socket.send_to(&routes, caller).await?;
        Ok(())
    }

    async fn return_empty_sources(&self, size: u64) -> Result<()> {
        let caller = self.lookup().await?;
        self.return_routes(caller).await?;
        let mut bytes = [0; 128];
        let (len, peer) =
            timeout(Duration::from_secs(2), self.socket.recv_from(&mut bytes)).await??;
        assert_eq!(peer, caller);
        assert_eq!(
            &bytes[..len],
            [&[0xe4, 0x34][..], &self.key, &[0, 0], &size.to_le_bytes()].concat()
        );
        let empty = [&[0xe4, 0x3b][..], &self.id, &self.key, &[0, 0]].concat();
        self.socket.send_to(&empty, caller).await?;
        Ok(())
    }
}

#[tokio::test]
async fn optional_kad_does_not_delay_the_server_while_looking_up_the_same_file() -> Result<()> {
    for enabled in [false, true] {
        let file = Fixture::new(&[b"good"])?;
        let seed = Seed::new(&file).await?;
        let peer = listener().await?;
        let network = Network {
            ed2k_kad: enabled,
            ..retry_settings(0)
        };
        let (result, done) = file
            .run_with(1, network, async |server, progress, _| {
                file.discover(server, &[&peer]).await?;
                // The TCP source must reach START_UPLOAD before the UDP seed
                // answers. A stalled bootstrap must never delay a usable peer.
                let mut socket =
                    timeout(Duration::from_secs(1), file.await_upload(&peer, 0)).await??;
                if enabled {
                    live_state(progress, |s| s.kad == KadState::Searching).await?;
                    seed.return_empty_sources(file.link.size).await?;
                    live_state(progress, |s| s.kad == KadState::Ready(0)).await?;
                } else {
                    live_state(progress, |s| s.kad == KadState::Off).await?;
                    assert!(
                        timeout(
                            Duration::from_millis(50),
                            seed.socket.recv_from(&mut [0; 48])
                        )
                        .await
                        .is_err()
                    );
                }
                send(&mut socket, 0xe3, 0x55, &[]).await?;
                file.send_part(socket, 0, b"good").await?;
                Ok(())
            })
            .await?;
        assert!(result?);
        assert_eq!(done, 4);
    }
    Ok(())
}

#[tokio::test]
async fn optional_kad_stops_on_pause_even_when_a_server_has_already_failed() -> Result<()> {
    let file = Fixture::new(&[b"good"])?;
    let seed = Seed::new(&file).await?;
    let network = Network {
        ed2k_kad: true,
        ..retry_settings(0)
    };
    let (result, done) = file
        .run_with(1, network, async |server, progress, pause| {
            drop_during_login(server).await?;
            let caller = seed.lookup().await?;
            live_state(progress, |s| s.kad == KadState::Searching).await?;
            pause.send(true)?;
            seed.return_routes(caller).await?;
            assert!(
                timeout(
                    Duration::from_millis(80),
                    seed.socket.recv_from(&mut [0; 48])
                )
                .await
                .is_err()
            );
            Ok(())
        })
        .await?;
    assert!(!result?);
    assert_eq!(done, 0);
    Ok(())
}
