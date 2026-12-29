//! Outbound eD2k client. Each connection is scoped to a single file hash.
//! Remote filenames, server addresses and peer requests are never acted on.
use super::{
    super::limiter::Limiter,
    PEER_LIMIT, Source,
    queue::{Monitor, REASK},
    sources_exchange,
    wire::{Packet, public_peer, read_tag_u64, recv, send, tag_string, tag_u32},
};
use crate::ed2k::{FileLink, PART_SIZE, root_matches};
use anyhow::{Context, Result, bail, ensure};
use flate2::{Decompress, FlushDecompress, Status};
use std::{
    io::ErrorKind,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tokio::{
    net::TcpStream,
    sync::mpsc,
    time::{Instant, timeout, timeout_at},
};

const EDONKEY: u8 = 0xe3;
const EMULE: u8 = 0xc5;
const PACKED: u8 = 0xd4;
const HELLO: u8 = 0x01;
const HELLO_ANSWER: u8 = 0x4c;
const REQUEST_FILENAME: u8 = 0x58;
const FILENAME_ANSWER: u8 = 0x59;
const SET_FILE_ID: u8 = 0x4f;
const FILE_STATUS: u8 = 0x50;
const HASHSET_REQUEST: u8 = 0x51;
const HASHSET_ANSWER: u8 = 0x52;
const START_UPLOAD: u8 = 0x54;
const ACCEPT_UPLOAD: u8 = 0x55;
const QUEUE_RANK: u8 = 0x5c;
const EMULE_QUEUE_RANK: u8 = 0x60;
const REQUEST_PARTS: u8 = 0x47;
const REQUEST_PARTS_64: u8 = 0xa3;
const SENDING_PART: u8 = 0x46;
const SENDING_PART_64: u8 = 0xa2;
const COMPRESSED_PART: u8 = 0x40;
const COMPRESSED_PART_64: u8 = 0xa1;

const EXTENDED_REQUESTS: u8 = 2;
const LARGE_FILES: u32 = 1 << 4;
const REQUIRE_CRYPT: u32 = 1 << 9;
const LEGACY_MAX_SIZE: u64 = 4_290_048_000;
const BLOCK_SIZE: u64 = 180 * 1024;
const WINDOW: usize = 3;
const CONTROL_LIMIT: usize = 32;
const QUEUE_WAIT: Duration = Duration::from_secs(60);
const IDLE_WAIT: Duration = Duration::from_secs(45);
const PART_WAIT: Duration = Duration::from_secs(30 * 60);

// A remote EOF has the same OS error at every exchange. Preserve which
// request was pending without exposing the source endpoint or file hash.
#[derive(Debug, Clone, Copy, thiserror::Error)]
pub(super) enum Negotiating {
    #[error("来源握手")]
    Hello,
    #[error("获取分块状态")]
    Status,
    #[error("获取分块哈希表")]
    Hashes,
}

#[derive(Debug)]
pub(super) struct Queued {
    pub(super) rank: u32,
}

impl std::fmt::Display for Queued {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "电驴来源正在排队（第 {} 位）", self.rank)
    }
}

impl std::error::Error for Queued {}

#[derive(Debug, thiserror::Error)]
#[error("电驴来源队列已满")]
pub(super) struct QueueFull;

pub(super) struct Peer {
    stream: Option<TcpStream>,
    hash: [u8; 16],
    size: u64,
    status: Vec<u8>,
    hashes: Option<Vec<[u8; 16]>>,
    accepted: bool,
    session: Session,
    exchange_supported: bool,
}

#[derive(Default)]
struct Session {
    monitor: Option<Monitor>,
    exchange: Option<(Source, mpsc::Sender<Vec<Source>>)>,
}

impl Session {
    // Consume at most one answer to our own request. Bad optional hints
    // cannot invalidate a grant or change the requested file.
    fn receive_hints(&mut self, packet: &Packet, hash: &[u8; 16]) {
        if matches!(packet.protocol, EMULE | PACKED)
            && packet.opcode == sources_exchange::ANSWER
            && let Some((source, replies)) = self.exchange.take()
            && let Ok(peers) = sources_exchange::parse_answer(&packet.body, hash)
        {
            let batch = peers
                .into_iter()
                .map(|peer| {
                    let mut hint = source;
                    hint.peer = peer;
                    hint
                })
                .collect();
            let _ = replies.try_send(batch);
        }
    }
}

impl Peer {
    pub async fn connect(source: Source, identity: [u8; 16], link: &FileLink) -> Result<Self> {
        ensure!(public_peer(source.peer), "电驴来源地址不可用");
        let stream = timeout(Duration::from_secs(8), TcpStream::connect(source.peer))
            .await
            .context("连接电驴来源超时")??;
        timeout(
            Duration::from_secs(25),
            Self::negotiate(stream, identity, link),
        )
        .await
        .context("电驴握手或查询文件信息超时")?
    }

    async fn negotiate(mut stream: TcpStream, identity: [u8; 16], link: &FileLink) -> Result<Self> {
        stream.set_nodelay(true)?;
        let hello = hello(identity)?;
        send(&mut stream, EDONKEY, HELLO, &hello)
            .await
            .context(Negotiating::Hello)?;
        let answer = expect(&mut stream, HELLO_ANSWER, &link.hash)
            .await
            .context(Negotiating::Hello)?;
        let (extended_requests, exchange_supported) = check_hello(&answer, link.size)?;

        let request = filename_request(link, extended_requests)?;
        send(&mut stream, EDONKEY, REQUEST_FILENAME, &request)
            .await
            .context(Negotiating::Status)?;
        // A shared one-part file is complete. Legacy eDonkey peers may not
        // reply to SET_FILE_ID for these, including exact one-part files.
        let needs_name = link.size <= PART_SIZE;
        let mut status = needs_name.then(Vec::new);
        if status.is_none() {
            send(&mut stream, EDONKEY, SET_FILE_ID, &link.hash)
                .await
                .context(Negotiating::Status)?;
        }
        let mut named = false;
        for _ in 0..CONTROL_LIMIT {
            let packet = control(&mut stream, &link.hash)
                .await
                .context(Negotiating::Status)?;
            match (packet.protocol, packet.opcode) {
                (EDONKEY, FILENAME_ANSWER) => named = true,
                (EDONKEY, FILE_STATUS) => {
                    status = Some(part_status(&packet.body, link)?);
                }
                _ => (),
            }
            // A validated status already identifies a multipart file. Some
            // uploaders defer the advisory name or never send it at all.
            if status.is_some() && (!needs_name || named) {
                break;
            }
        }
        ensure!(!needs_name || named, "电驴来源未确认文件");
        let status = status.context("电驴来源未返回分块状态")?;
        let hashes = if link.size >= PART_SIZE {
            send(&mut stream, EDONKEY, HASHSET_REQUEST, &link.hash)
                .await
                .context(Negotiating::Hashes)?;
            let answer = expect(&mut stream, HASHSET_ANSWER, &link.hash)
                .await
                .context(Negotiating::Hashes)?;
            let (count, data) = counted(&answer, &link.hash)?;
            ensure!(data.len() == count * 16, "电驴分块哈希表长度无效");
            let hashes = data.as_chunks::<16>().0.to_vec();
            ensure!(root_matches(link, &hashes), "电驴分块哈希表与链接不符");
            Some(hashes)
        } else {
            None
        };
        Ok(Self {
            stream: Some(stream),
            hash: link.hash,
            size: link.size,
            status,
            hashes,
            accepted: false,
            session: Session::default(),
            exchange_supported,
        })
    }

    pub(super) fn request_sources(
        &mut self,
        source: Source,
        replies: &mpsc::Sender<Vec<Source>>,
    ) -> bool {
        if self.exchange_supported {
            self.session.exchange = Some((source, replies.clone()));
        }
        self.exchange_supported
    }

    pub(super) fn observe(&mut self, monitor: Monitor) {
        self.session.monitor = Some(monitor);
    }

    pub fn has_part(&self, index: usize) -> bool {
        (index as u64) < self.size.div_ceil(PART_SIZE)
            && (self.status.is_empty() || self.status[index / 8] & (1 << (index % 8)) != 0)
    }

    pub fn hashes(&self) -> Option<&[[u8; 16]]> {
        self.hashes.as_deref()
    }

    // The scheduler can wait for several uploaders before reserving a part.
    // Taking the stream also ensures cancellation discards any partial frame.
    pub(super) async fn acquire_slot(&mut self) -> Result<()> {
        if self.accepted && self.stream.is_some() {
            return Ok(());
        }
        let mut stream = self.stream.take().context("电驴来源连接已失效")?;
        wait_for_slot(&mut stream, &self.hash, true, &mut self.session).await?;
        self.accepted = true;
        self.stream = Some(stream);
        Ok(())
    }

    pub async fn read_part(
        &mut self,
        index: usize,
        limiter: &Limiter,
        received: &AtomicU64,
    ) -> Result<Vec<u8>> {
        ensure!(self.has_part(index), "电驴来源缺少所需分块");
        self.acquire_slot().await?;
        // A timeout or cancellation can leave a partial frame on the socket.
        // Only give it back to the caller after a successful whole part.
        let mut stream = self.stream.take().context("电驴来源连接已失效")?;
        let start = index as u64 * PART_SIZE;
        let end = self.size.min(start + PART_SIZE);
        let bytes = download(
            &mut stream,
            &self.hash,
            start,
            end,
            limiter,
            received,
            &mut self.session,
        )
        .await?;
        self.stream = Some(stream);
        Ok(bytes)
    }
}

fn hello(identity: [u8; 16]) -> Result<Vec<u8>> {
    let mut body = vec![16];
    body.extend(identity);
    // The lookup socket was closed when it returned this source. A
    // server-local ID cannot be used for a callback after that logout.
    body.extend(0u32.to_le_bytes());
    body.extend(4662u16.to_le_bytes());
    body.extend(6u32.to_le_bytes());
    tag_string(&mut body, 0x01, crate::TITLE)?;
    tag_u32(&mut body, 0x11, 0x3c);
    tag_u32(&mut body, 0xf9, 0); // Neither Kad nor UDP is listening.
    tag_u32(&mut body, 0xfb, 0xff02_0000); // Other compatible client, 1.0.0.
    // UTF-8, zlib v1, SX2 with v4 IDs, extended requests, no viewing shares.
    let misc = (1 << 28)
        | (1 << 20)
        | sources_exchange::LEGACY_VERSION
        | (u32::from(EXTENDED_REQUESTS) << 8)
        | (1 << 2);
    tag_u32(&mut body, 0xfa, misc);
    tag_u32(&mut body, 0xfe, LARGE_FILES | sources_exchange::CAPABILITY);
    body.extend([0; 6]); // No current eD2k server.
    Ok(body)
}

fn check_hello(body: &[u8], size: u64) -> Result<(u8, bool)> {
    // The answer omits HELLO's initial hash length. Skip hash, ID and port.
    let mut fields = body.get(22..).context("电驴握手信息不完整")?;
    let tags = u32::from_le_bytes(take(&mut fields)?);
    ensure!(tags <= 128, "电驴握手标签过多");
    let mut options = 0;
    let mut misc = 0;
    for _ in 0..tags {
        match read_tag_u64(&mut fields)? {
            Some((0xfa, value)) => misc = u32::try_from(value)?,
            Some((0xfe, value)) => options |= u32::try_from(value)?,
            _ => (),
        }
    }
    // Server endpoint, optionally followed by a legacy client signature.
    ensure!(matches!(fields.len(), 6 | 10), "电驴握手信息长度无效");
    ensure!(options & REQUIRE_CRYPT == 0, "此电驴来源要求加密连接");
    ensure!(
        size <= LEGACY_MAX_SIZE || options & LARGE_FILES != 0,
        "此电驴来源不支持大文件"
    );
    let extended_requests = ((misc >> 8) & 0xf) as u8;
    Ok((
        extended_requests.min(EXTENDED_REQUESTS),
        sources_exchange::supported(misc, options),
    ))
}

fn filename_request(link: &FileLink, version: u8) -> Result<Vec<u8>> {
    let mut request = link.hash.to_vec();
    if version >= 1 {
        // The eD2k wire count includes an empty trailing part at exact
        // multiples. All availability bits stay clear: this client shares
        // no parts, including those already verified locally.
        let parts = u16::try_from(link.size / PART_SIZE + 1).context("电驴文件分块数超出范围")?;
        request.extend(parts.to_le_bytes());
        request.resize(request.len() + usize::from(parts).div_ceil(8), 0);
    }
    if version >= 2 {
        request.extend(0u16.to_le_bytes()); // No independently confirmed complete sources.
    }
    Ok(request)
}

fn take<const N: usize>(input: &mut &[u8]) -> Result<[u8; N]> {
    let (value, rest) = input.split_first_chunk().context("电驴响应不完整")?;
    *input = rest;
    Ok(*value)
}

fn counted<'a>(body: &'a [u8], hash: &[u8; 16]) -> Result<(usize, &'a [u8])> {
    let mut bytes = body.strip_prefix(hash).context("电驴来源返回了其他文件")?;
    Ok((usize::from(u16::from_le_bytes(take(&mut bytes)?)), bytes))
}

fn part_status(body: &[u8], link: &FileLink) -> Result<Vec<u8>> {
    let (count, bits) = counted(body, &link.hash)?;
    let parts = link.size.div_ceil(PART_SIZE) as usize;
    // Exact multiples can include a terminal empty part in the count.
    ensure!(
        count == 0 || count == parts || count as u64 == link.size / PART_SIZE + 1,
        "电驴来源分块数与链接不符"
    );
    ensure!(bits.len() == count.div_ceil(8), "电驴分块状态长度无效");
    Ok(bits.to_vec())
}

const OUT_OF_PART_REQS: u8 = 0x57;

async fn receive(stream: &mut TcpStream, hash: &[u8; 16]) -> Result<Packet> {
    let packet = recv(stream).await?;
    match (packet.protocol, packet.opcode) {
        (EDONKEY, FILENAME_ANSWER) => {
            // The response can arrive during hashset, queue or data handling.
            let (length, bytes) = counted(&packet.body, hash)?;
            ensure!(
                length > 0 && length == bytes.len(),
                "电驴来源返回的文件名无效"
            );
            Ok(packet)
        }
        (EDONKEY, 0x48) => bail!("电驴来源没有所需文件"),
        (EDONKEY, 0x49 | 0x56) => bail!("电驴来源已结束传输"),
        _ => Ok(packet),
    }
}

async fn control(stream: &mut TcpStream, hash: &[u8; 16]) -> Result<Packet> {
    let packet = receive(stream, hash).await?;
    let limit = match (packet.protocol, packet.opcode) {
        (EDONKEY, OUT_OF_PART_REQS) => bail!("电驴来源尚未授权上传就收回了位置"),
        (EDONKEY, HASHSET_ANSWER) => 18 + 16 * usize::from(u16::MAX),
        _ => 18 + usize::from(u16::MAX),
    };
    ensure!(packet.body.len() <= limit, "电驴控制消息过长");
    Ok(packet)
}

async fn expect(stream: &mut TcpStream, opcode: u8, hash: &[u8; 16]) -> Result<Vec<u8>> {
    for _ in 0..CONTROL_LIMIT {
        let packet = control(stream, hash).await?;
        if packet.protocol == EDONKEY && packet.opcode == opcode {
            return Ok(packet.body);
        }
    }
    bail!("电驴来源未返回请求的响应")
}

async fn wait_for_slot(
    stream: &mut TcpStream,
    hash: &[u8; 16],
    initial: bool,
    session: &mut Session,
) -> Result<()> {
    let mut rank = None;
    let start = Instant::now();
    // OUTOFPARTREQS already put us back in the uploader's queue.
    if initial {
        timeout(QUEUE_WAIT, async {
            send(stream, EDONKEY, START_UPLOAD, hash).await?;
            if session.exchange.is_some() {
                send(
                    stream,
                    EMULE,
                    sources_exchange::REQUEST,
                    &sources_exchange::request(hash),
                )
                .await?;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .context("发送电驴上传请求超时")??;
    }
    let result = receive_grant(stream, hash, &mut rank, start, session).await;
    if let (Some(rank), Err(error)) = (rank, &result)
        && (error.is::<tokio::time::error::Elapsed>()
            || error.downcast_ref::<std::io::Error>().is_some_and(|io| {
                matches!(
                    io.kind(),
                    ErrorKind::UnexpectedEof
                        | ErrorKind::ConnectionReset
                        | ErrorKind::ConnectionAborted
                        | ErrorKind::TimedOut
                        | ErrorKind::NotConnected
                        | ErrorKind::BrokenPipe
                )
            }))
    {
        // A queued uploader may disconnect while retaining our place.
        // Don't turn a malformed reply or an explicit rejection into a rank.
        return Err(Queued { rank }.into());
    }
    result
}

async fn receive_grant(
    stream: &mut TcpStream,
    hash: &[u8; 16],
    rank: &mut Option<u32>,
    start: Instant,
    session: &mut Session,
) -> Result<()> {
    // A queue rank is informational. Never poll, re-ask or send any requests
    // for data until the uploader explicitly assigns a slot on this socket.
    for _ in 0..CONTROL_LIMIT {
        let wait = if rank.is_some() && session.monitor.as_ref().is_some_and(|m| m.maintain) {
            REASK
        } else {
            QUEUE_WAIT
        };
        let packet = timeout_at(start + wait, control(stream, hash))
            .await
            .context("电驴来源上传队列等待超时")??;
        session.receive_hints(&packet, hash);
        let mut body = packet.body.as_slice();
        let position = match (packet.protocol, packet.opcode) {
            (EDONKEY, ACCEPT_UPLOAD) => {
                ensure!(body.is_empty(), "电驴来源上传授权消息无效");
                if let Some(monitor) = &session.monitor {
                    monitor.update(None);
                }
                return Ok(());
            }
            (EDONKEY, QUEUE_RANK) => match body.len() {
                2 => u32::from(u16::from_le_bytes(take(&mut body)?)),
                4 => u32::from_le_bytes(take(&mut body)?),
                _ => bail!("电驴队列信息长度无效"),
            },
            (EMULE | PACKED, EMULE_QUEUE_RANK) => {
                ensure!(matches!(body.len(), 2 | 12), "电驴队列信息长度无效");
                u32::from(u16::from_le_bytes(take(&mut body)?))
            }
            _ => continue,
        };
        if position == 0 {
            return Err(QueueFull.into());
        }
        *rank = Some(position);
        if let Some(monitor) = &session.monitor {
            monitor.update(*rank);
        }
    }
    bail!("电驴来源未接受下载请求")
}

type Pending = std::collections::VecDeque<(u64, u64)>;

// The uploader discarded its block requests. Keep raw fragments already in
// output and request only the gaps. A partial zlib stream has no decoded
// ranges yet and must start over from the original block offset.
fn requeue_missing(active: &mut Vec<Block>, pending: &mut Pending) {
    active.sort_unstable_by_key(|block| block.start);
    for block in active.drain(..).rev() {
        let mut end = block.end;
        for (from, to) in block.ranges.into_iter().rev() {
            if to < end {
                pending.push_front((to, end));
            }
            end = from;
        }
        if block.start < end {
            pending.push_front((block.start, end));
        }
    }
}

// REQUESTPARTS has three starts followed by three exclusive ends. Only
// newly requested blocks go on the wire. Unused pairs are zero-filled.
async fn fill_window(
    stream: &mut TcpStream,
    hash: &[u8; 16],
    active: &mut Vec<Block>,
    pending: &mut Pending,
) -> Result<()> {
    let mut offsets = [0u64; 2 * WINDOW];
    let mut count = 0;
    while active.len() < WINDOW
        && let Some((start, stop)) = pending.pop_front()
    {
        offsets[count] = start;
        offsets[WINDOW + count] = stop;
        active.push(Block {
            start,
            end: stop,
            ..Block::default()
        });
        count += 1;
    }
    if count == 0 {
        return Ok(());
    }
    let mut body = hash.to_vec();
    if offsets.iter().any(|&offset| offset > u64::from(u32::MAX)) {
        for offset in offsets {
            body.extend(offset.to_le_bytes());
        }
        send(stream, EMULE, REQUEST_PARTS_64, &body).await
    } else {
        for offset in offsets {
            body.extend((offset as u32).to_le_bytes());
        }
        send(stream, EDONKEY, REQUEST_PARTS, &body).await
    }
}

async fn download(
    stream: &mut TcpStream,
    hash: &[u8; 16],
    start: u64,
    end: u64,
    limiter: &Limiter,
    received: &AtomicU64,
    session: &mut Session,
) -> Result<Vec<u8>> {
    let mut output = vec![0; (end - start) as usize];
    let mut pending: Pending = (start..end)
        .step_by(BLOCK_SIZE as usize)
        .map(|from| (from, (from + BLOCK_SIZE).min(end)))
        .collect();
    let mut active = Vec::with_capacity(WINDOW);
    let mut deadline = Instant::now() + PART_WAIT;
    let mut idle = Instant::now() + IDLE_WAIT;
    let mut controls = 0;
    let mut requeues = 0;
    // Bound processing even if a peer dribbles single bytes or unrelated frames.
    for _ in 0..16_384 {
        if active.len() < WINDOW && !pending.is_empty() {
            timeout_at(
                deadline.min(idle),
                fill_window(stream, hash, &mut active, &mut pending),
            )
            .await
            .context("发送电驴分块请求超时")??;
        }
        let packet = timeout_at(deadline.min(idle), receive(stream, hash))
            .await
            .context("接收电驴分块超时")??;
        session.receive_hints(&packet, hash);
        let (wide, compressed) = match (packet.protocol, packet.opcode) {
            (EDONKEY, OUT_OF_PART_REQS) => {
                ensure!(packet.body.is_empty(), "电驴来源重新排队消息无效");
                requeues += 1;
                ensure!(requeues <= 2, "电驴来源反复收回上传位置");
                if let Some(monitor) = &session.monitor {
                    monitor.revoked();
                }
                requeue_missing(&mut active, &mut pending);
                timeout_at(deadline, wait_for_slot(stream, hash, false, session))
                    .await
                    .context("电驴来源重新排队超时")??;
                idle = Instant::now() + IDLE_WAIT;
                continue;
            }
            (EDONKEY, SENDING_PART) => (false, false),
            (EMULE | PACKED, SENDING_PART_64) => (true, false),
            (EMULE | PACKED, COMPRESSED_PART) => (false, true),
            (EMULE | PACKED, COMPRESSED_PART_64) => (true, true),
            _ => {
                controls += 1;
                ensure!(
                    controls <= CONTROL_LIMIT && packet.body.len() <= 65_536,
                    "电驴来源发送了过多无关消息"
                );
                continue;
            }
        };
        let mut body = packet
            .body
            .strip_prefix(hash)
            .context("电驴分块不属于请求的文件")?;
        let offset = read_offset(&mut body, wide)?;
        let value = read_offset(&mut body, wide && !compressed)?;
        let slot = active
            .iter()
            .position(|block| (block.start..block.end).contains(&offset))
            .context("电驴来源发送了未请求的片段")?;
        let block = &mut active[slot];
        let target = &mut output[(block.start - start) as usize..(block.end - start) as usize];
        let complete = block.append(target, offset, value, compressed, body)?;
        let before = Instant::now();
        account_payload(limiter, received, body.len()).await;
        // User throttling can legitimately take longer than the network budget.
        deadline += before.elapsed();
        // Only new file data resets the idle timer, never unrelated controls.
        idle = Instant::now() + IDLE_WAIT;
        if complete {
            active.swap_remove(slot);
            if active.is_empty() && pending.is_empty() {
                return Ok(output);
            }
        }
    }
    bail!("电驴来源发送的分块消息过多")
}

// A single frame can take minutes at a low limit. Report the payload as
// bandwidth is granted, counting compressed bytes only once. Split the
// 125 ms quantum across readers sharing this job's rate.
async fn account_payload(limiter: &Limiter, received: &AtomicU64, mut remaining: usize) {
    while remaining != 0 {
        let slice = remaining.min(limiter.quantum().div_ceil(PEER_LIMIT as usize));
        limiter.acquire(slice).await;
        received.fetch_add(slice as u64, Ordering::Relaxed);
        remaining -= slice;
    }
}

fn read_offset(bytes: &mut &[u8], wide: bool) -> Result<u64> {
    Ok(if wide {
        u64::from_le_bytes(take(bytes)?)
    } else {
        u64::from(u32::from_le_bytes(take(bytes)?))
    })
}

#[derive(Default)]
struct Block {
    start: u64,
    end: u64,
    ranges: std::collections::BTreeMap<u64, u64>,
    received: usize,
    packed: Vec<u8>,
    packed_len: usize,
}

impl Block {
    // The target is exactly one requested block, even for the last short one.
    fn append(
        &mut self,
        target: &mut [u8],
        offset: u64,
        value: u64,
        compressed: bool,
        data: &[u8],
    ) -> Result<bool> {
        ensure!(!data.is_empty(), "电驴来源发送了空片段");
        if !compressed {
            let end = value;
            ensure!(
                self.packed.is_empty()
                    && offset >= self.start
                    && end <= self.end
                    && end.checked_sub(offset) == Some(data.len() as u64),
                "电驴来源片段范围无效"
            );
            // A predecessor ending beyond this start would overlap. Tracking
            // disjoint ranges also permits fragments arriving out of order.
            ensure!(
                self.ranges
                    .range(..end)
                    .next_back()
                    .is_none_or(|(_, stop)| *stop <= offset),
                "电驴来源发送了重叠片段"
            );
            self.ranges.insert(offset, end);
            target[(offset - self.start) as usize..(end - self.start) as usize]
                .copy_from_slice(data);
            self.received += data.len();
            return Ok(self.received == target.len());
        }

        // Each compressed fragment repeats the original block start and the
        // total size of its zlib stream. Only the offset can be 64 bits.
        let total = usize::try_from(value)?;
        ensure!(
            self.received == 0
                && offset == self.start
                && total <= target.len() + 1024
                && (self.packed.is_empty() || self.packed_len == total)
                && self.packed.len() + data.len() <= total,
            "电驴来源压缩片段无效"
        );
        self.packed_len = total;
        self.packed.extend_from_slice(data);
        if self.packed.len() < total {
            return Ok(false);
        }
        let mut decoder = Decompress::new(true);
        let status = decoder
            .decompress(&self.packed, target, FlushDecompress::Finish)
            .context("电驴来源压缩数据损坏")?;
        ensure!(
            status == Status::StreamEnd
                && decoder.total_in() == total as u64
                && decoder.total_out() == target.len() as u64,
            "电驴压缩片段与请求长度不符"
        );
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
