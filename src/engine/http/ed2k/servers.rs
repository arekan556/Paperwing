//! Outbound eD2k server sessions. Each socket is used for one file lookup.
use super::{Failures, Source, Stage, network, wire};
use crate::ed2k::FileLink;
use anyhow::{Context, Result, anyhow, bail, ensure};
use futures_util::{StreamExt, stream};
use std::{
    collections::HashSet,
    net::{Ipv4Addr, SocketAddrV4},
    time::Duration,
};
use tokio::{
    net::TcpStream,
    sync::mpsc,
    time::{Instant, sleep_until, timeout, timeout_at},
};

const EDONKEY: u8 = 0xe3;
const PACKED: u8 = 0xd4;
const LOGIN_REQUEST: u8 = 0x01;
const REJECT: u8 = 0x05;
const GET_SOURCES: u8 = 0x19;
const ID_CHANGE: u8 = 0x40;
const FOUND_SOURCES: u8 = 0x42;
const FOUND_SOURCES_EXT: u8 = 0x44;
const CLIENT_PORT: u16 = 4662;
const LARGE_FILES: u32 = 0x0100;
// The legacy ceiling is the last whole eD2k part that fits in a u32.
const OLD_MAX_FILE_SIZE: u64 = 4_290_048_000;
const MAX_MET_BYTES: usize = 1024 * 1024;
const MAX_SERVERS: usize = 24;
const MAX_PARALLEL: usize = 6;
pub(super) const MAX_SOURCES: usize = 128;
// A server can wait for a callback to time out before issuing a Low ID.
const SESSION_TIMEOUT: Duration = Duration::from_secs(25);
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(45);
// A single source reply carries at most 255 entries. Drain a short burst of
// follow-up replies without delaying the first peer or restarting the clock.
const REPLY_WINDOW: Duration = Duration::from_millis(750);

fn read<const N: usize>(input: &mut &[u8]) -> Result<[u8; N]> {
    let (field, rest) = input.split_first_chunk().context("电驴服务器数据不完整")?;
    *input = rest;
    Ok(*field)
}

fn endpoint(input: &mut &[u8]) -> Result<SocketAddrV4> {
    // IP octets are already in network order. The port is little endian.
    let ip = Ipv4Addr::from(read::<4>(input)?);
    Ok(SocketAddrV4::new(ip, u16::from_le_bytes(read(input)?)))
}

/// Parse an uncompressed server.met. Names, DNS overrides, alternate ports
/// and other tags never supply connection targets.
pub(super) fn parse_met(mut bytes: &[u8]) -> Result<Vec<SocketAddrV4>> {
    ensure!(bytes.len() <= MAX_MET_BYTES, "电驴服务器列表过大");
    ensure!(
        matches!(read::<1>(&mut bytes)?, [0xe0 | 0x0e]),
        "电驴服务器列表格式无效"
    );
    let count = u32::from_le_bytes(read(&mut bytes)?);
    ensure!(count <= 1024, "电驴服务器条目过多");
    let mut servers = Vec::new();
    let mut seen = HashSet::new();
    for _ in 0..count {
        let server = endpoint(&mut bytes)?;
        let tags = u32::from_le_bytes(read(&mut bytes)?);
        ensure!(tags <= 128, "电驴服务器标签过多");
        for _ in 0..tags {
            wire::skip_tag(&mut bytes)?;
        }
        if wire::public_peer(server) && seen.insert(server) {
            servers.push(server);
        }
    }
    ensure!(bytes.is_empty(), "电驴服务器列表包含额外数据");
    Ok(servers)
}

fn login(identity: [u8; 16]) -> Result<Vec<u8>> {
    let mut body = identity.to_vec();
    body.extend_from_slice(&0u32.to_le_bytes()); // Request a fresh ID.
    body.extend_from_slice(&CLIENT_PORT.to_le_bytes());
    body.extend_from_slice(&4u32.to_le_bytes());
    wire::tag_string(&mut body, 0x01, crate::TITLE)?;
    wire::tag_u32(&mut body, 0x11, 0x3c);
    // zlib, compact tags, Unicode and large files. No crypt flags.
    wire::tag_u32(&mut body, 0x20, 0x01 | 0x08 | 0x10 | LARGE_FILES);
    wire::tag_u32(&mut body, 0xfb, 0xff02_0000); // Other compatible client, 1.0.0
    Ok(body)
}

fn request(link: &FileLink) -> Vec<u8> {
    let mut body = link.hash.to_vec();
    if link.size > OLD_MAX_FILE_SIZE {
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&link.size.to_le_bytes());
    } else {
        body.extend_from_slice(&(link.size as u32).to_le_bytes());
    }
    body
}

fn sources(
    mut input: &[u8],
    extended: bool,
    client_id: u32,
    server: SocketAddrV4,
) -> Result<Vec<Source>> {
    let [count] = read(&mut input)?;
    let mut result = Vec::new();
    for _ in 0..count {
        let peer = endpoint(&mut input)?;
        if extended {
            let [flags] = read(&mut input)?;
            if flags & 0x80 != 0 {
                read::<16>(&mut input)?; // Optional peer user hash.
            }
            if flags & 0x04 != 0 {
                continue; // Requires an obfuscated connection.
            }
        }
        // Low IDs represent server-local handles and require callbacks.
        let id = u32::from_le_bytes(peer.ip().octets());
        if id < (1 << 24)
            || (id == client_id && peer.port() == CLIENT_PORT)
            || peer == server
            || !wire::public_peer(peer)
        {
            continue;
        }
        result.push(Source {
            peer,
            #[cfg(test)]
            client_id,
            #[cfg(test)]
            server,
        });
    }
    ensure!(input.is_empty(), "电驴来源数量与响应长度不符");
    Ok(result)
}

async fn query(
    link: &FileLink,
    identity: [u8; 16],
    server: SocketAddrV4,
    batches: &mpsc::Sender<Vec<Source>>,
) -> Result<()> {
    let mut socket = timeout(Duration::from_secs(4), TcpStream::connect(server))
        .await
        .context("连接电驴服务器超时")?
        .context("无法连接电驴服务器")?;
    wire::send(&mut socket, EDONKEY, LOGIN_REQUEST, &login(identity)?).await?;
    let mut client_id = None;
    let mut drain_until = None;
    // Announcements and server status can arrive at any point. Bound the
    // packet count as well as elapsed time for uncooperative servers.
    for _ in 0..32 {
        let packet = if let Some(until) = drain_until {
            match timeout_at(until, wire::recv(&mut socket)).await {
                // After a valid answer, an idle or closed connection is normal.
                Err(_) => return Ok(()),
                Ok(Err(err)) if err.is::<std::io::Error>() => return Ok(()),
                Ok(result) => result?,
            }
        } else {
            wire::recv(&mut socket).await?
        };
        ensure!(
            matches!(packet.protocol, EDONKEY | PACKED),
            "电驴服务器协议无效"
        );
        let mut input = packet.body.as_slice();
        match packet.opcode {
            REJECT => bail!("电驴服务器拒绝了请求"),
            ID_CHANGE => {
                let id = u32::from_le_bytes(read(&mut input)?);
                ensure!(id != 0, "电驴服务器未分配有效 ID");
                if client_id.is_none() {
                    if link.size > OLD_MAX_FILE_SIZE {
                        ensure!(
                            input.len() >= 4
                                && u32::from_le_bytes(read(&mut input)?) & LARGE_FILES != 0,
                            "电驴服务器不支持大文件"
                        );
                    }
                    wire::send(&mut socket, EDONKEY, GET_SOURCES, &request(link)).await?;
                }
                client_id = Some(id);
            }
            FOUND_SOURCES | FOUND_SOURCES_EXT => {
                if let Some(id) = client_id
                    && read::<16>(&mut input)? == link.hash
                {
                    let peers = sources(input, packet.opcode == FOUND_SOURCES_EXT, id, server)?;
                    drain_until.get_or_insert_with(|| Instant::now() + REPLY_WINDOW);
                    if !peers.is_empty() && batches.send(peers).await.is_err() {
                        return Ok(());
                    }
                }
            }
            _ => {}
        }
    }
    ensure!(drain_until.is_some(), "电驴服务器未返回匹配的来源");
    Ok(())
}

#[cfg(test)]
async fn discover(
    link: &FileLink,
    identity: [u8; 16],
    endpoints: &[SocketAddrV4],
    tx: mpsc::Sender<Source>,
) -> Result<()> {
    search(link, identity, endpoints, tx, &mut HashSet::new()).await
}

#[cfg(test)]
pub(super) async fn search(
    link: &FileLink,
    identity: [u8; 16],
    endpoints: &[SocketAddrV4],
    tx: mpsc::Sender<Source>,
    rejected: &mut HashSet<SocketAddrV4>,
) -> Result<()> {
    search_filtered(link, identity, endpoints, tx, rejected, HashSet::new()).await
}

pub(super) async fn search_filtered(
    link: &FileLink,
    identity: [u8; 16],
    endpoints: &[SocketAddrV4],
    tx: mpsc::Sender<Source>,
    rejected: &mut HashSet<SocketAddrV4>,
    rejected_peers: HashSet<SocketAddrV4>,
) -> Result<()> {
    let mut attempted = HashSet::new();
    let servers = endpoints
        .iter()
        .copied()
        .filter(|&addr| {
            wire::public_peer(addr) && !rejected.contains(&addr) && attempted.insert(addr)
        })
        .take(MAX_SERVERS)
        .collect::<Vec<_>>();
    ensure!(!servers.is_empty(), "没有可用的电驴服务器");
    // The stream owns every socket future. Dropping it closes even partially
    // read connections, with no detached tasks left running after a pause.
    // An address is only a candidate. While peers are handshaking, other
    // servers still need their full login window for Low ID callbacks.
    let deadline = Instant::now() + DISCOVERY_TIMEOUT;
    let (batches, mut incoming) = mpsc::channel(MAX_PARALLEL);
    let mut queries = stream::iter(servers)
        .map(|server| {
            let batches = &batches;
            async move {
                let reply = timeout(SESSION_TIMEOUT, query(link, identity, server, batches))
                    .await
                    .context("电驴服务器找源超时")
                    .and_then(std::convert::identity);
                (server, reply)
            }
        })
        .buffer_unordered(MAX_PARALLEL);
    let mut seen = HashSet::new();
    let mut answered = false;
    let mut finished = false;
    let mut failures = Failures::default();
    // The final socket may have queued multiple validated batches before
    // returning. Consume these even when all server futures have completed.
    while !finished || !incoming.is_empty() {
        let peers = tokio::select! {
            biased;
            _ = tx.closed() => return Ok(()),
            _ = sleep_until(deadline) => {
                failures.temporary = Some(network::interrupted("电驴服务器找源超时，请稍后重试"));
                break;
            },
            Some(batch) = incoming.recv() => batch,
            result = queries.next(), if !finished => {
                match result {
                    Some((_, Ok(()))) => answered = true,
                    Some((server, Err(error))) => failures.record(Stage::Discovery, server, error, rejected),
                    None => finished = true,
                }
                continue;
            },
        };
        for source in peers {
            // Earlier attempts may have rejected an entire batch. Count
            // only new candidates against this lookup's delivery limit.
            if rejected_peers.contains(&source.peer) || !seen.insert(source.peer) {
                continue;
            }
            if !matches!(timeout_at(deadline, tx.send(source)).await, Ok(Ok(())))
                || seen.len() >= MAX_SOURCES
            {
                return Ok(());
            }
        }
    }
    if seen.is_empty() {
        if answered {
            if let Some(error) = failures.temporary {
                return Err(error).context("已响应的电驴服务器未返回可直连的来源");
            }
            return Err(network::interrupted(
                "电驴服务器未返回可直连的来源，请稍后重试",
            ));
        }
        return Err(failures
            .reason()
            .unwrap_or_else(|| anyhow!("没有可用的电驴服务器")));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
