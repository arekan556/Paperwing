// Modified for Peregrine Falcon. See ../../../PEREGRINE.md.
use std::{
    collections::VecDeque,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, bail};
use librqbit_dualstack_sockets::ConnectOpts;
use librqbit_utp::{BindDevice, UtpSocketUdp};
use serde::Serialize;
use tracing::debug;

use crate::{
    Error, PeerConnectionOptions, PeerFailure, Result,
    type_aliases::{BoxAsyncReadVectored, BoxAsyncWrite},
    vectored_traits::AsyncReadVectoredIntoCompat,
};

#[derive(Debug, Clone, Copy, Serialize)]
pub enum ConnectionKind {
    #[serde(rename = "tcp")]
    Tcp,
    #[serde(rename = "utp")]
    Utp,
    #[serde(rename = "socks")]
    Socks,
}

impl std::fmt::Display for ConnectionKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnectionKind::Tcp => f.write_str("tcp"),
            ConnectionKind::Utp => f.write_str("uTP"),
            ConnectionKind::Socks => f.write_str("socks"),
        }
    }
}

/// A step of an outgoing connection over one transport (`StreamConnector::connect`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectStep {
    Tried,
    Connected,
    Failed(PeerFailure),
}

/// What a connection's I/O error says of the peer.
fn io_failure(e: &std::io::Error) -> PeerFailure {
    use std::io::ErrorKind as K;
    match e.kind() {
        K::ConnectionRefused | K::ConnectionReset => PeerFailure::Refused,
        K::TimedOut => PeerFailure::NoAnswer,
        K::HostUnreachable | K::NetworkUnreachable | K::NetworkDown | K::AddrNotAvailable => {
            PeerFailure::Unreachable
        }
        // A firewall on this computer: Windows' WSAEACCES, Linux' EPERM and EACCES.
        K::PermissionDenied => PeerFailure::Blocked,
        _ => PeerFailure::Other,
    }
}

fn tcp_failure(e: &librqbit_dualstack_sockets::Error) -> PeerFailure {
    match e {
        librqbit_dualstack_sockets::Error::Connect(e) => io_failure(e),
        _ => PeerFailure::Other,
    }
}

fn utp_failure(e: &librqbit_utp::Error) -> PeerFailure {
    use librqbit_utp::Error as E;
    match e {
        E::StResetReceived => PeerFailure::Refused,
        E::RemoteInactiveForTooLong | E::MaxRetransmissionsReached => PeerFailure::NoAnswer,
        E::ErrorSendingSyn(e) | E::Send(e) => io_failure(e),
        _ => PeerFailure::Other,
    }
}

fn socks_failure(e: &tokio_socks::Error) -> PeerFailure {
    use tokio_socks::Error as E;
    match e {
        E::ConnectionRefused => PeerFailure::Refused,
        E::HostUnreachable | E::NetworkUnreachable => PeerFailure::Unreachable,
        E::TtlExpired => PeerFailure::NoAnswer,
        // Not reached, not let in, or it wouldn't pass the connection on.
        _ => PeerFailure::Proxy,
    }
}

pub struct ConnectionOptions {
    // socks5://[username:password@]host:port
    // If set, all outgoing connections will go through the proxy over TCP.
    pub proxy_url: Option<String>,
    // TCP outgoing connections are enabled by default
    pub enable_tcp: bool,
    pub peer_opts: Option<PeerConnectionOptions>,
}

impl Default for ConnectionOptions {
    fn default() -> Self {
        Self {
            enable_tcp: true,
            proxy_url: None,
            peer_opts: None,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SocksProxyConfig {
    pub host: String,
    pub port: u16,
    pub username_password: Option<(String, String)>,
}

#[derive(Default, Debug, Clone)]
pub(crate) struct StreamConnectorArgs {
    pub enable_tcp: bool,
    pub socks_proxy_config: Option<SocksProxyConfig>,
    pub utp_socket: Option<Arc<UtpSocketUdp>>,
    pub bind_device: Option<BindDevice>,
    pub bind_ip: Option<IpAddr>,
    pub ipv4_only: bool,
}

impl SocksProxyConfig {
    /// socks5h:// resolves hostnames via the proxy; socks5:// resolves them locally.
    pub fn parse(url: &str) -> anyhow::Result<Self> {
        let url = ::url::Url::parse(url).context("invalid proxy URL")?;
        match url.scheme() {
            "socks5" | "socks5h" => {}
            other => anyhow::bail!("unsupported proxy URL scheme \"{other}\""),
        }
        let host = url.host_str().context("missing host")?;
        let port = url.port().context("missing port")?;
        let up = url
            .password()
            .map(|p| (url.username().to_owned(), p.to_owned()));
        Ok(Self {
            host: host.to_owned(),
            port,
            username_password: up,
        })
    }

    async fn connect(
        &self,
        addr: SocketAddr,
        bind_ip: Option<IpAddr>,
    ) -> tokio_socks::Result<(
        impl tokio::io::AsyncRead + Unpin + 'static,
        impl tokio::io::AsyncWrite + Unpin + 'static,
    )> {
        let proxy_addr = (self.host.as_str(), self.port);

        // Bound: the connection to the proxy leaves from the bound address too, unless the
        // proxy is on this computer (that connection doesn't leave it, and Windows refuses a
        // connection to loopback from another address).
        let bound = match bind_ip {
            Some(ip) => {
                let all: Vec<SocketAddr> = tokio::net::lookup_host(proxy_addr).await?.collect();
                if !ip.is_loopback() && all.iter().all(|a| a.ip().is_loopback()) {
                    None
                } else {
                    let proxy = all
                        .into_iter()
                        .find(|a| a.is_ipv4() == ip.is_ipv4())
                        .ok_or_else(|| {
                            std::io::Error::new(
                                std::io::ErrorKind::AddrNotAvailable,
                                "the proxy has no address of the bound address's family",
                            )
                        })?;
                    Some((ip, proxy))
                }
            }
            None => None,
        };
        if let Some((ip, proxy)) = bound {
            let socket = bound_tcp_connect(ip, proxy).await?;
            let stream = if let Some((username, password)) = self.username_password.as_ref() {
                tokio_socks::tcp::Socks5Stream::connect_with_password_and_socket(
                    socket,
                    addr,
                    username.as_str(),
                    password.as_str(),
                )
                .await?
            } else {
                tokio_socks::tcp::Socks5Stream::connect_with_socket(socket, addr).await?
            };
            return Ok(tokio::io::split(stream));
        }

        let stream = if let Some((username, password)) = self.username_password.as_ref() {
            tokio_socks::tcp::Socks5Stream::connect_with_password(
                proxy_addr,
                addr,
                username.as_str(),
                password.as_str(),
            )
            .await?
        } else {
            tokio_socks::tcp::Socks5Stream::connect(proxy_addr, addr).await?
        };

        Ok(tokio::io::split(stream))
    }
}

/// A TCP connection from `local` (port chosen by the system) to `addr`: it leaves through the
/// interface that has `local`, or fails (another family, or the address is gone).
async fn bound_tcp_connect(
    local: IpAddr,
    addr: SocketAddr,
) -> std::io::Result<tokio::net::TcpStream> {
    if local.is_ipv4() != addr.is_ipv4() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            format!("{addr} can't be reached from the bound address {local} (another IP family)"),
        ));
    }
    let socket = if local.is_ipv4() {
        tokio::net::TcpSocket::new_v4()?
    } else {
        tokio::net::TcpSocket::new_v6()?
    };
    socket.bind(SocketAddr::new(local, 0))?;
    socket.connect(addr).await
}

gen_stats!(SingleStatAtomic SingleStatSnapshot, [
    attempts u64,
    successes u64,
    errors u64
], []);
gen_stats!(PerFamilyAtomic PerFamilySnapshot, [], [
    v4 SingleStatAtomic SingleStatSnapshot,
    v6 SingleStatAtomic SingleStatSnapshot
]);
gen_stats!(ConnectStatsAtomic ConnectStatsSnapshot, [], [
    socks PerFamilyAtomic PerFamilySnapshot,
    tcp PerFamilyAtomic PerFamilySnapshot,
    utp PerFamilyAtomic PerFamilySnapshot
]);

#[derive(Debug)]
pub(crate) struct StreamConnector {
    proxy_config: Option<SocksProxyConfig>,
    enable_tcp: bool,
    bind_device: Option<BindDevice>,
    bind_ip: Option<IpAddr>,
    utp_socket: Option<Arc<librqbit_utp::UtpSocketUdp>>,
    stats: ConnectStatsAtomic,
    // Short-lived transport hints, scoped to this session, never persisted.
    // A successful TCP connect does not imply a working BitTorrent handshake.
    utp_first: parking_lot::Mutex<VecDeque<(SocketAddr, Instant)>>,
    ipv4_only: bool,
    /// [`crate::EncryptionPolicy`] of the peer connections made and accepted from now on.
    encryption: std::sync::atomic::AtomicU8,
}

impl StreamConnector {
    pub async fn new(config: StreamConnectorArgs) -> anyhow::Result<Self> {
        #[allow(clippy::single_match)]
        match (
            config.socks_proxy_config.is_some(),
            config.enable_tcp,
            config.utp_socket.is_some(),
        ) {
            (false, false, false) => {
                bail!("no way to connect to peers, enable TCP, uTP or socks proxy")
            }
            _ => {
                // TODO: maybe validate other combinations. For now there's no way to disable TCP
            }
        }

        Ok(Self {
            proxy_config: config.socks_proxy_config,
            enable_tcp: config.enable_tcp,
            utp_socket: config.utp_socket,
            bind_device: config.bind_device,
            bind_ip: config.bind_ip,
            stats: Default::default(),
            utp_first: Default::default(),
            ipv4_only: config.ipv4_only,
            encryption: Default::default(),
        })
    }

    pub fn encryption(&self) -> crate::EncryptionPolicy {
        crate::EncryptionPolicy::from_u8(self.encryption.load(std::sync::atomic::Ordering::Relaxed))
    }

    pub fn set_encryption(&self, policy: crate::EncryptionPolicy) {
        self.encryption
            .store(policy.to_u8(), std::sync::atomic::Ordering::Relaxed);
    }

    fn get_stat(&self, kind: ConnectionKind, is_v6: bool) -> &SingleStatAtomic {
        let stat = match kind {
            ConnectionKind::Tcp => &self.stats.tcp,
            ConnectionKind::Utp => &self.stats.utp,
            ConnectionKind::Socks => &self.stats.socks,
        };
        if is_v6 { &stat.v6 } else { &stat.v4 }
    }

    async fn with_stat<R, E>(
        &self,
        kind: ConnectionKind,
        is_v6: bool,
        fut: impl Future<Output = std::result::Result<R, E>>,
    ) -> std::result::Result<R, E> {
        let stat = self.get_stat(kind, is_v6);
        stat.attempts(1);
        fut.await
            .inspect(|_| stat.successes(1))
            .inspect_err(|_| stat.errors(1))
    }

    async fn tcp_connect(
        &self,
        addr: SocketAddr,
    ) -> librqbit_dualstack_sockets::Result<tokio::net::TcpStream> {
        // Bound to an address: from it, or not at all.
        if let Some(ip) = self.bind_ip {
            return self
                .with_stat(ConnectionKind::Tcp, addr.is_ipv6(), async {
                    bound_tcp_connect(ip, addr)
                        .await
                        .map_err(librqbit_dualstack_sockets::Error::Connect)
                })
                .await;
        }
        self.with_stat(
            ConnectionKind::Tcp,
            addr.is_ipv6(),
            librqbit_dualstack_sockets::tcp_connect(
                addr,
                ConnectOpts {
                    // Setting source port doesn't work with cloudflare warp on linux
                    // source_port: self.tcp_source_port,
                    source_port: None,
                    bind_device: self.bind_device.as_ref(),
                },
            ),
        )
        .await
    }

    pub fn stats(&self) -> &ConnectStatsAtomic {
        &self.stats
    }

    pub(crate) fn note_handshake(&self, addr: SocketAddr, kind: ConnectionKind, success: bool) {
        if self.utp_socket.is_none() || !self.enable_tcp || self.proxy_config.is_some() {
            return;
        }
        let prefer_utp = match kind {
            ConnectionKind::Tcp => !success,
            ConnectionKind::Utp => success,
            ConnectionKind::Socks => return,
        };
        let mut hints = self.utp_first.lock();
        hints.retain(|(old, _)| *old != addr);
        if prefer_utp {
            hints.push_front((addr, Instant::now()));
            hints.truncate(256);
        }
    }

    /// `on_step`: told each transport's try as it starts and ends.
    pub async fn connect(
        &self,
        addr: SocketAddr,
        on_step: impl Fn(ConnectionKind, ConnectStep),
    ) -> Result<(ConnectionKind, BoxAsyncReadVectored, BoxAsyncWrite)> {
        if addr.port() == 0 {
            return Err(Error::Anyhow(anyhow::anyhow!(
                "invalid peer address (port 0): {}",
                addr
            )));
        }

        if self.ipv4_only && addr.is_ipv6() {
            return Err(Error::Anyhow(anyhow::anyhow!(
                "ipv6 disabled, skipping connection to {}",
                addr
            )));
        }

        let on_step = &on_step;
        if let Some(proxy) = self.proxy_config.as_ref() {
            on_step(ConnectionKind::Socks, ConnectStep::Tried);
            let (r, w) = self
                .with_stat(
                    ConnectionKind::Socks,
                    addr.is_ipv6(),
                    proxy.connect(addr, self.bind_ip),
                )
                .await
                .inspect_err(|e| {
                    on_step(ConnectionKind::Socks, ConnectStep::Failed(socks_failure(e)))
                })?;
            on_step(ConnectionKind::Socks, ConnectStep::Connected);
            debug!(?addr, "connected through SOCKS5");
            return Ok((
                ConnectionKind::Socks,
                Box::new(r.into_vectored_compat()),
                Box::new(w),
            ));
        }

        // TCP normally gets a head start. If it accepted a previous connection
        // but dropped the BT handshake, let uTP lead the existing retry instead.
        // Never open an extra connection after a successful handshake.
        let utp_first = self.utp_socket.is_some()
            && self
                .utp_first
                .lock()
                .iter()
                .any(|(peer, seen)| *peer == addr && seen.elapsed() < Duration::from_secs(180));
        let failed = tokio::sync::Notify::new();
        let head_start = async || {
            tokio::select! {
                _ = failed.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        };
        let tcp_connect = async {
            if !self.enable_tcp {
                return Ok(None);
            }
            if utp_first {
                head_start().await;
            }
            on_step(ConnectionKind::Tcp, ConnectStep::Tried);
            let conn = self.tcp_connect(addr).await.inspect_err(|e| {
                on_step(ConnectionKind::Tcp, ConnectStep::Failed(tcp_failure(e)))
            })?;
            on_step(ConnectionKind::Tcp, ConnectStep::Connected);
            debug!(?addr, "connected over TCP");
            Ok::<_, librqbit_dualstack_sockets::Error>(Some(conn))
        };

        let utp_connect = async {
            let sock = match self.utp_socket.as_ref() {
                Some(sock) => sock,
                None => return Ok(None),
            };

            if self.enable_tcp && !utp_first {
                head_start().await;
            }

            on_step(ConnectionKind::Utp, ConnectStep::Tried);
            let conn = self
                .with_stat(ConnectionKind::Utp, addr.is_ipv6(), sock.connect(addr))
                .await
                .inspect_err(|e| {
                    on_step(ConnectionKind::Utp, ConnectStep::Failed(utp_failure(e)))
                })?;
            on_step(ConnectionKind::Utp, ConnectStep::Connected);

            debug!(?addr, "connected over uTP");
            Ok(Some(conn))
        };

        tokio::pin!(tcp_connect);
        tokio::pin!(utp_connect);

        let mut tcp_err: Option<Option<librqbit_dualstack_sockets::Error>> = None;
        let mut utp_err: Option<Option<librqbit_utp::Error>> = None;

        // wait until all fail, or one succeeds.
        loop {
            if let (Some(tcp), Some(utp)) = (tcp_err.as_mut(), utp_err.as_mut()) {
                match (tcp.take(), utp.take()) {
                    (Some(tcp), Some(utp)) => return Err(Error::Connect { tcp, utp }),
                    (Some(tcp), None) => return Err(Error::TcpConnect(tcp)),
                    (None, Some(utp)) => return Err(Error::UtpConnect(utp)),
                    (None, None) => return Err(Error::ConnectDisabled),
                }
            }
            tokio::select! {
                tcp_res = &mut tcp_connect, if tcp_err.is_none() => {
                    match tcp_res {
                        Ok(Some(stream)) => {
                            let (r, w) = stream.into_split();
                            return Ok((ConnectionKind::Tcp, Box::new(r), Box::new(w)));
                        },
                        Ok(None) => {
                            tcp_err = Some(None);
                            failed.notify_one();
                        }
                        Err(e) => {
                            tcp_err = Some(Some(e));
                            failed.notify_one();
                        }
                    }
                },
                utp_res = &mut utp_connect, if utp_err.is_none() => {
                    match utp_res {
                        Ok(Some(stream)) => {
                            let (r, w) = stream.split();
                            return Ok((ConnectionKind::Utp, Box::new(r), Box::new(w)));
                        },
                        Ok(None) => {
                            utp_err = Some(None);
                            failed.notify_one();
                        }
                        Err(e) => {
                            utp_err = Some(Some(e));
                            failed.notify_one();
                        }
                    }
                },
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_socks5() {
        let c = SocksProxyConfig::parse("socks5://myhost:1234").unwrap();
        assert_eq!(c.host, "myhost");
        assert_eq!(c.port, 1234);
        assert_eq!(c.username_password, None);
    }

    #[test]
    fn test_parse_socks5h() {
        let c = SocksProxyConfig::parse("socks5h://myhost:1234").unwrap();
        assert_eq!(c.host, "myhost");
        assert_eq!(c.port, 1234);
    }

    #[test]
    fn test_parse_with_password() {
        let c = SocksProxyConfig::parse("socks5h://user:pass@myhost:1234").unwrap();
        assert_eq!(c.host, "myhost");
        assert_eq!(c.port, 1234);
        assert_eq!(
            c.username_password,
            Some(("user".to_owned(), "pass".to_owned()))
        );
    }

    #[test]
    fn test_parse_rejects_other_schemes() {
        for url in [
            "http://myhost:1234",
            "socks4://myhost:1234",
            "socks4a://myhost:1234",
        ] {
            assert!(SocksProxyConfig::parse(url).is_err(), "should reject {url}");
        }
    }

    #[test]
    fn test_parse_rejects_garbage() {
        assert!(SocksProxyConfig::parse("not a url").is_err());
        assert!(SocksProxyConfig::parse("socks5://").is_err());
    }
}
