//! Profile-local DHT bootstrap hints. The portable format contains only
//! (remote node id, UDP address) pairs, never rqbit's full session state.
use super::{metadata::linked, persist};
use anyhow::{Result, ensure};
use librqbit::{Session, dht::Id20};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::Read,
    net::SocketAddr,
    path::Path,
    time::Duration,
};

const FILE: &str = "dht-nodes-v1.json";
const MAX_NODES: usize = 32;
const MAX_BYTES: u64 = 4096;
const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
type Contact = (Id20, SocketAddr);

// Remote discovery results may point at the local network. Canonicalize
// mapped IPv4 first and apply one rule to UDP trackers, peers and hints.
pub(super) fn public_endpoint(addr: SocketAddr) -> bool {
    if addr.port() == 0 {
        return false;
    }
    match addr.ip().to_canonical() {
        std::net::IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !ip.is_loopback()
                && !ip.is_private()
                && !ip.is_link_local()
                && !ip.is_documentation()
                && !matches!(
                    [a, b, c],
                    [0 | 224..=255, ..]
                        | [100, 64..=127, _]
                        | [192, 0, 0]
                        | [192, 31, 196]
                        | [192, 52, 193]
                        | [192, 88, 99]
                        | [192, 175, 48]
                        | [198, 18 | 19, _]
                )
        }
        std::net::IpAddr::V6(ip) => {
            let [first, second, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&first)
                && first != 0x2002
                && !(first == 0x2001 && (second < 0x200 || second == 0xdb8))
                && !(first == 0x3fff && second < 0x1000)
        }
    }
}

// Retain the v1 cache format (one public IPv4 endpoint per /24). IPv6
// candidate discovery is live-only and never persisted as a side effect.
fn public_nodes(nodes: impl IntoIterator<Item = Contact>) -> Vec<Contact> {
    let mut ids = HashSet::new();
    let mut networks = HashSet::new();
    nodes
        .into_iter()
        .filter(|(id, addr)| {
            let SocketAddr::V4(v4) = addr else {
                return false;
            };
            let [a, b, c, _] = v4.ip().octets();
            *id != Id20::default()
                && public_endpoint(*addr)
                && !ids.contains(id)
                && networks.insert([a, b, c])
                && ids.insert(*id)
        })
        .take(MAX_NODES)
        .collect()
}

fn read(root: &Path) -> Result<Vec<Contact>> {
    let path = root.join(FILE);
    let meta = fs::symlink_metadata(&path)?;
    ensure!(meta.is_file() && !linked(&meta) && meta.len() <= MAX_BYTES);
    ensure!(meta.modified()?.elapsed()? <= MAX_AGE);
    let mut data = Vec::new();
    File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= MAX_BYTES);
    let nodes: Vec<(String, SocketAddr)> = serde_json::from_slice(&data)?;
    ensure!(nodes.len() <= MAX_NODES);
    Ok(public_nodes(nodes.into_iter().filter_map(|(id, addr)| {
        (id.len() == 40).then_some(())?;
        Some((id.parse().ok()?, addr))
    })))
}

fn write(root: &Path, nodes: Vec<Contact>) -> Result<()> {
    let nodes: Vec<_> = public_nodes(nodes)
        .into_iter()
        .map(|(id, addr)| (id.as_string(), addr))
        .collect();
    // A short or offline session should not evict a usable snapshot or
    // extend the lifetime of contacts it never independently verified.
    if !nodes.is_empty() {
        persist(&root.join(FILE), &serde_json::to_vec(&nodes)?)?;
    }
    Ok(())
}

pub(super) fn restore(root: &Path, session: &Session) {
    if let Some(dht) = session.get_dht()
        && let Ok(nodes) = read(root)
    {
        dht.set_routing_hints(nodes);
    }
}

pub(super) fn save(root: &Path, session: &Session) {
    if let Some(dht) = session.get_dht() {
        let _ = write(root, dht.responsive_nodes());
    }
}

#[cfg(test)]
mod tests;
