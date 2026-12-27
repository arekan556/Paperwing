//! HTTP representation negotiation, concurrent byte ranges and durable checkpoints.
//! One future owns the file. Dropping the request set stops every in-flight range
//! without detached writers that could race a subsequent pause or removal.
mod schedule;

use super::{
    Control, Job, Progress,
    network::{self, interrupted, request_error},
};
use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use futures_util::{StreamExt, stream::FuturesUnordered};
use reqwest::{Client, Response, StatusCode, Url, header::*};
use schedule::Plan;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::SeekFrom,
    path::{Path, PathBuf},
    sync::atomic::Ordering::Relaxed,
    time::Duration,
};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    sync::watch,
    time::{Instant, sleep, timeout},
};

const MIB: u64 = 1 << 20;
const MAX_LANES: u32 = 16;
pub(super) const CHECKPOINT_LIMIT: u64 = 32 * 1024;

/// Redirects may resolve to a signed CDN URL. Keep credentials out of both
/// Referer and the authority used to construct later requests.
pub(super) fn client_builder() -> reqwest::ClientBuilder {
    Client::builder()
        .referer(false)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if !allowed_redirect(attempt.previous().last(), attempt.url()) {
                return attempt.error("不安全的下载重定向");
            }
            reqwest::redirect::Policy::default().redirect(attempt)
        }))
}

pub(super) fn allowed_redirect(previous: Option<&Url>, next: &Url) -> bool {
    matches!(next.scheme(), "http" | "https")
        && next.username().is_empty()
        && next.password().is_none()
        && !(next.scheme() == "http" && previous.is_some_and(|url| url.scheme() == "https"))
}

#[derive(Debug, thiserror::Error)]
#[error("已暂停")]
struct Paused;

async fn interruptible<T>(
    cancel: &mut watch::Receiver<bool>,
    work: impl Future<Output = T>,
) -> Result<T> {
    tokio::select! {
        biased;
        _ = cancel.wait_for(|stop| *stop) => Err(Paused.into()),
        result = work => Ok(result),
    }
}

fn check_response(response: &Response) -> Result<()> {
    network::check_transient(response)?;
    let status = response.status();
    ensure!(matches!(status.as_u16(), 200 | 206), "HTTP {status}");
    ensure!(
        response
            .headers()
            .get_all(CONTENT_ENCODING)
            .iter()
            .all(|v| v.as_bytes().eq_ignore_ascii_case(b"identity")),
        "服务器返回了不支持的内容编码"
    );
    if status == StatusCode::OK {
        ensure!(
            !response.headers().contains_key(CONTENT_RANGE),
            "完整响应带有分段标头"
        );
    }
    Ok(())
}

/// The end is exclusive throughout the engine, inclusive only on the wire.
pub(super) fn range(headers: &HeaderMap, start: u64, end: u64) -> Result<u64> {
    let malformed = "服务器返回的 Content-Range 无效";
    let mut values = headers.get_all(CONTENT_RANGE).iter();
    let value = values.next().context(malformed)?.to_str()?;
    ensure!(values.next().is_none(), "{malformed}");
    let (unit, spec) = value.split_once(' ').context(malformed)?;
    let (span, size) = spec.split_once('/').context(malformed)?;
    let (first, last) = span.split_once('-').context(malformed)?;
    let decimal = |s: &str| -> Result<u64> {
        ensure!(s.bytes().all(|b| b.is_ascii_digit()), "{malformed}");
        s.parse().context(malformed)
    };
    let total = decimal(size)?;
    ensure!(
        unit.eq_ignore_ascii_case("bytes")
            && start < end
            && end <= total
            && total <= i64::MAX as u64
            && decimal(first)? == start
            && decimal(last)? == end - 1,
        "服务器返回了错误的文件分段"
    );
    if let Some(length) = headers.get(CONTENT_LENGTH) {
        ensure!(
            decimal(length.to_str()?)? == end - start,
            "文件分段长度不符"
        );
    }
    Ok(total)
}

pub(super) fn validator(headers: &HeaderMap) -> Option<HeaderValue> {
    if let Some(tag) = headers.get(ETAG) {
        let quoted = tag.as_bytes().strip_prefix(b"\"")?.strip_suffix(b"\"")?;
        return (headers.get_all(ETAG).iter().count() == 1
            && quoted.iter().all(|&c| c >= 0x21 && c != b'"' && c != 0x7f))
        .then(|| tag.clone());
    }
    // A Last-Modified date is only suitable for If-Range when it can be
    // treated as a strong validator (RFC 9110, section 8.8.2.2).
    let modified = headers.get(LAST_MODIFIED)?;
    let date = httpdate::parse_http_date(headers.get(DATE)?.to_str().ok()?).ok()?;
    let stamp = httpdate::parse_http_date(modified.to_str().ok()?).ok()?;
    (headers.get_all(LAST_MODIFIED).iter().count() == 1
        && headers.get_all(DATE).iter().count() == 1
        && date.duration_since(stamp).ok()?.as_secs() >= 60)
        .then(|| modified.clone())
}

struct Entity {
    url: Url,
    tag: HeaderValue,
    total: u64,
}

impl Entity {
    fn fingerprint(&self, source: &str) -> [u8; 32] {
        // Do not place signed URLs or the user's authentication data in the
        // downloads folder. Bind the checkpoint to both ends of a redirect.
        Sha256::new()
            .chain_update(source)
            .chain_update([0])
            .chain_update(self.url.as_str())
            .chain_update([0])
            .chain_update(self.tag.as_bytes())
            .chain_update(self.total.to_be_bytes())
            .finalize()
            .into()
    }
}

#[derive(Serialize, Deserialize)]
struct Segment {
    start: u64,
    next: u64,
    end: u64,
    digest: [u8; 32],
}

#[derive(Serialize, Deserialize)]
struct Layout {
    identity: [u8; 32],
    segments: Vec<Segment>,
}

pub(super) fn checkpoint(part: &Path) -> PathBuf {
    part.with_added_extension("map")
}

pub(super) fn progress(part: &Path) -> u64 {
    Layout::load(part).map_or(0, |layout| layout.done())
}

pub(super) fn saved_segments(part: &Path) -> Vec<(u64, u64, u64)> {
    Layout::load(part).map_or_else(Vec::new, |layout| layout.positions().collect())
}

/// Only a user-initiated source edit may rebind a paused checkpoint. ETags
/// are scoped to a resource: two unrelated paths can use the same tag.
pub(super) async fn rebind_checkpoint(
    client: &Client,
    old: &str,
    new: &str,
    part: &Path,
) -> Result<bool> {
    let original = Url::parse(old)?;
    let replacement = Url::parse(new)?;
    let same_origin = original.origin() == replacement.origin();
    // Even an unstarted job must retain its old URL on a failed edit. This
    // request validates the new location and checks compatibility in one go.
    let reply = timeout(Duration::from_secs(10), range_probe(client, replacement))
        .await
        .context("验证新下载地址超时")??;
    ensure!(
        !super::media::matches(reply.url().as_str()),
        "暂不支持更换 HLS 下载地址"
    );
    if reply.status() != StatusCode::PARTIAL_CONTENT {
        return Ok(false);
    }
    let total = range(reply.headers(), 0, 1)?;
    let Some(mut layout) = Layout::load(part) else {
        return Ok(false);
    };
    let done = layout.done();
    if done == 0 || !same_origin {
        return Ok(false);
    }
    let Some(tag) = validator(reply.headers()).filter(|tag| tag.as_bytes().starts_with(b"\""))
    else {
        return Ok(false);
    };
    let entity = Entity {
        url: reply.url().clone(),
        tag,
        total,
    };
    drop(reply);
    // Reconstructing the old fingerprint proves the original redirect resolved
    // to this exact URL (including query), validator and representation length.
    if layout.identity != entity.fingerprint(old)
        || layout.segments.last().map(|s| s.end) != Some(entity.total)
    {
        return Ok(false);
    }
    let mut file = File::open(part).await?;
    let (_tx, rx) = watch::channel(false);
    layout.verify(&mut file, &rx).await?;
    if layout.done() != done {
        return Ok(false);
    }
    layout.identity = entity.fingerprint(new);
    layout.persist(checkpoint(part)).await?;
    Ok(true)
}

impl Layout {
    fn new(total: u64, connections: u32, identity: [u8; 32]) -> Self {
        let lanes = schedule::initial_count(total, connections);
        let slice = total / lanes;
        let segments = (0..lanes)
            .map(|n| Segment {
                start: n * slice,
                next: n * slice,
                end: if n + 1 == lanes {
                    total
                } else {
                    (n + 1) * slice
                },
                digest: [0; 32],
            })
            .collect();
        Self { identity, segments }
    }

    fn load(part: &Path) -> Option<Self> {
        let map = checkpoint(part);
        let metadata = std::fs::symlink_metadata(&map).ok()?;
        if !metadata.is_file() || metadata.len() > CHECKPOINT_LIMIT {
            return None;
        }
        let layout: Self = serde_json::from_slice(&std::fs::read(map).ok()?).ok()?;
        let file = std::fs::symlink_metadata(part).ok()?;
        if !file.is_file() || !layout.valid(file.len()) {
            return None;
        }
        Some(layout)
    }

    fn valid(&self, file_len: u64) -> bool {
        if self.segments.is_empty() || self.segments.len() > schedule::MAX_SEGMENTS {
            return false;
        }
        let mut at = 0;
        for segment in &self.segments {
            if segment.start != at
                || segment.end <= at
                || !(at..=segment.end).contains(&segment.next)
                || (segment.next != at && segment.next > file_len)
            {
                return false;
            }
            at = segment.end;
        }
        file_len <= at && at <= i64::MAX as u64
    }

    fn done(&self) -> u64 {
        self.segments.iter().map(|s| s.next - s.start).sum()
    }

    fn positions(&self) -> impl Iterator<Item = (u64, u64, u64)> + '_ {
        self.segments
            .iter()
            .filter(|s| s.end != u64::MAX && s.end > s.start)
            .map(|s| (s.start, s.next, s.end))
    }

    fn publish(&self, progress: &Progress) {
        if let Ok(mut slots) = progress.segments.lock() {
            slots.clear();
            slots.extend(self.positions());
        }
    }

    async fn persist(&self, path: PathBuf) -> Result<()> {
        let json = serde_json::to_vec(self)?;
        tokio::task::spawn_blocking(move || -> Result<()> {
            use std::io::Write;
            let mut temp = tempfile::NamedTempFile::new_in(path.parent().context("断点目录无效")?)?;
            temp.write_all(&json)?;
            temp.as_file().sync_all()?;
            temp.persist(path)?;
            Ok(())
        })
        .await?
    }

    /// Verify every reused prefix independently. Editing or truncating a
    /// partial file must never silently alter a completed download.
    async fn verify(
        &mut self,
        file: &mut File,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Vec<Sha256>> {
        let mut buffer = vec![0_u8; 256 * 1024];
        let mut hashes = Vec::with_capacity(self.segments.len());
        for segment in &mut self.segments {
            let mut hash = Sha256::new();
            let mut remaining = segment.next - segment.start;
            if remaining > 0 {
                file.seek(SeekFrom::Start(segment.start)).await?;
                while remaining != 0 {
                    if *cancel.borrow() {
                        return Err(Paused.into());
                    }
                    let n = remaining.min(buffer.len() as u64) as usize;
                    file.read_exact(&mut buffer[..n]).await?;
                    hash.update(&buffer[..n]);
                    remaining -= n as u64;
                }
                if hash.clone().finalize()[..] != segment.digest {
                    segment.next = segment.start;
                    hash = Sha256::new();
                }
            }
            hashes.push(hash);
        }
        Ok(hashes)
    }
}

struct Sink {
    file: File,
    position: u64,
    layout: Layout,
    hashes: Vec<Sha256>,
    map: Option<PathBuf>,
    dirty: u64,
    saved: Instant,
    reported: Instant,
}

impl Sink {
    async fn open(
        job: &Job,
        control: &Control,
        entity: Option<&Entity>,
        total: Option<u64>,
    ) -> Result<Self> {
        let part = &job.part;
        job.check_space(&control.progress, total).await?;
        let mut file = File::options().read(true).write(true).open(part).await?;
        let identity = entity.map(|e| e.fingerprint(&job.source));
        let prior = identity.and_then(|id| {
            Layout::load(part).filter(|layout| {
                layout.identity == id && layout.segments.last().map(|s| s.end) == total
            })
        });
        let (layout, hashes) = if let Some(mut prior) = prior {
            let hashes = prior.verify(&mut file, &control.cancel).await?;
            (prior, hashes)
        } else {
            // Unvalidated, changed and non-range responses start from zero.
            // Invalidate old offsets before the first modification to the file.
            match tokio::fs::remove_file(checkpoint(part)).await {
                Ok(()) => (),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(error) => return Err(error.into()),
            }
            file.set_len(0).await?;
            let lanes = if entity.is_some() { job.connections } else { 1 };
            let layout = Layout::new(
                total.unwrap_or(u64::MAX),
                lanes,
                identity.unwrap_or_default(),
            );
            let hashes = vec![Sha256::new(); layout.segments.len()];
            (layout, hashes)
        };
        control.progress.done.store(layout.done(), Relaxed);
        let position = file.seek(SeekFrom::Start(0)).await?;
        Ok(Self {
            file,
            layout,
            hashes,
            position,
            map: identity.map(|_| checkpoint(part)),
            dirty: 0,
            saved: Instant::now(),
            reported: Instant::now(),
        })
    }

    async fn save(&mut self) -> Result<()> {
        self.file.flush().await?;
        self.file.sync_data().await?;
        if let Some(path) = self.map.clone() {
            for (s, h) in self.layout.segments.iter_mut().zip(&self.hashes) {
                s.digest = h.clone().finalize().into();
            }
            self.layout.persist(path).await?;
        }
        self.dirty = 0;
        self.saved = Instant::now();
        Ok(())
    }

    async fn write(&mut self, lane: usize, mut bytes: &[u8], control: &mut Control) -> Result<()> {
        let offset = self.layout.segments[lane].next;
        if offset != self.position {
            self.position = self.file.seek(SeekFrom::Start(offset)).await?;
        }
        while !bytes.is_empty() {
            let n = bytes.len().min(control.limiter.quantum());
            interruptible(&mut control.cancel, control.limiter.acquire(n)).await?;
            let (block, remaining) = bytes.split_at(n);
            self.file.write_all(block).await?;
            self.hashes[lane].update(block);
            self.position += n as u64;
            self.layout.segments[lane].next = self.position;
            control.progress.done.fetch_add(n as u64, Relaxed);
            if self.reported.elapsed() >= Duration::from_millis(125) {
                self.layout.publish(&control.progress);
                self.reported = Instant::now();
            }
            bytes = remaining;
            self.dirty += n as u64;
            if self.map.is_some()
                && (self.dirty >= 8 * MIB || self.saved.elapsed() > Duration::from_secs(2))
            {
                self.save().await?;
            }
        }
        Ok(())
    }
}

fn disposition(progress: &Progress, response: &Response) {
    let value = response
        .headers()
        .get(CONTENT_DISPOSITION)
        .and_then(|v| std::str::from_utf8(v.as_bytes()).ok());
    if let Ok(mut name) = progress.disposition.lock() {
        *name = value.map(str::to_owned);
    }
}

enum Mode {
    Ranges(Entity),
    Full(Response),
}

fn range_rejected(status: StatusCode) -> bool {
    matches!(status.as_u16(), 400 | 405 | 412 | 416 | 501)
}

async fn full_response(client: &Client, url: Url) -> Result<Response> {
    let whole = client
        .get(url)
        .header(ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(request_error)?;
    check_response(&whole)?;
    ensure!(whole.status() == StatusCode::OK, "完整下载意外返回部分内容");
    Ok(whole)
}

pub(super) async fn range_probe(client: &Client, source: Url) -> Result<Response> {
    ensure!(allowed_redirect(None, &source), "不安全的下载地址");
    let response = client
        .get(source)
        .header(ACCEPT_ENCODING, "identity")
        .header(RANGE, "bytes=0-0")
        .send()
        .await
        .map_err(request_error)?;
    if range_rejected(response.status()) {
        // Some servers do not accept Range, including for empty files. Retry
        // at the resolved URL without consuming a second redirect ticket.
        let url = response.url().clone();
        drop(response);
        return full_response(client, url).await;
    }
    check_response(&response)?;
    Ok(response)
}

/// Request one byte instead of trusting HEAD or Accept-Ranges. Many servers
/// ignore Range entirely; in that case stream this very response without
/// making a second request.
async fn probe(client: &Client, source: &str, progress: &Progress) -> Result<Mode> {
    let source = Url::parse(source).context("无效的下载地址")?;
    let response = range_probe(client, source).await?;
    if response.status() == StatusCode::OK {
        return Ok(Mode::Full(response));
    }
    let total = range(response.headers(), 0, 1)?;
    if let Some(tag) = validator(response.headers()) {
        disposition(progress, &response);
        return Ok(Mode::Ranges(Entity {
            url: response.url().clone(),
            tag,
            total,
        }));
    }
    // Without a strong validator, fetch a single representation.
    let url = response.url().clone();
    drop(response);
    Ok(Mode::Full(full_response(client, url).await?))
}

enum Frame {
    Data(usize, Bytes, Option<Response>),
    Whole(Response),
    RetryFull,
}

/// At most one body frame per connection is held in memory. When the last
/// bytes arrive, require EOF before committing that segment to the map.
async fn pull(
    client: &Client,
    entity: Option<&Entity>,
    index: usize,
    offset: u64,
    end: u64,
    response: Option<Response>,
) -> Result<Frame> {
    let mut response = if let Some(response) = response {
        response
    } else {
        let original = entity.context("缺少分段下载信息")?;
        // Resolve redirects once per attempt. Replaying the origin for every
        // lane can consume a one-use ticket or generate different signed URLs.
        let response = client
            .get(original.url.clone())
            .header(ACCEPT_ENCODING, "identity")
            .header(RANGE, format!("bytes={offset}-{}", end - 1))
            .header(IF_RANGE, original.tag.clone())
            .send()
            .await
            .map_err(request_error)?;
        if range_rejected(response.status()) {
            return Ok(Frame::RetryFull);
        }
        check_response(&response)?;
        if response.status() == StatusCode::OK {
            // If-Range failed or the server ignored it. Never append a 200.
            return Ok(Frame::Whole(response));
        }
        if range(response.headers(), offset, end)? != original.total
            || *response.url() != original.url
            || validator(response.headers()).as_ref() != Some(&original.tag)
        {
            return Ok(Frame::RetryFull);
        }
        response
    };
    let left = end - offset;
    let Some(chunk) = response.chunk().await.map_err(request_error)? else {
        if end != u64::MAX && left != 0 {
            return Err(interrupted("服务器提前结束了传输"));
        }
        return Ok(Frame::Data(index, Bytes::new(), None));
    };
    ensure!(chunk.len() as u64 <= left, "收到超出文件边界的数据");
    let more = if chunk.len() as u64 == left {
        ensure!(
            response.chunk().await.map_err(request_error)?.is_none(),
            "服务器返回了多余数据"
        );
        None
    } else {
        Some(response)
    };
    Ok(Frame::Data(index, chunk, more))
}

async fn pump(
    client: &Client,
    job: &Job,
    control: &mut Control,
    sink: &mut Sink,
    entity: Option<&Entity>,
    mut whole: Option<Response>,
) -> Result<Option<Response>> {
    let idle = Duration::from_secs(job.network.idle_timeout_s);
    let mut plan = Plan::new(
        entity.map_or(0, |e| e.total),
        job.connections,
        entity.is_some(),
    );
    let mut active = FuturesUnordered::new();
    let mut fill = true;
    loop {
        if fill {
            // Slots can claim fresh work, resumed prefixes or the tail of a
            // slower lane. Requests retain their slot even if the map grows.
            let now = Instant::now();
            while let Some((slot, lease)) = plan.claim(&mut sink.layout, &mut sink.hashes, now) {
                active.push(pull(
                    client,
                    entity,
                    slot,
                    lease.from,
                    lease.wire_end,
                    whole.take(),
                ));
            }
            sink.layout.publish(&control.progress);
            fill = false;
        }
        if active.is_empty() {
            return Ok(None);
        }
        control
            .progress
            .connections
            .store(active.len() as u32, Relaxed);
        let result = interruptible(&mut control.cancel, timeout(idle, active.next()))
            .await?
            .map_err(|_| interrupted("等待数据超时"))?
            .context("分段下载中断")??;
        match result {
            Frame::Whole(response) => return Ok(Some(response)),
            Frame::RetryFull => {
                // Abandon every range before requesting a replacement. Opening
                // the full response starts a fresh sink, never a resumed one.
                drop(active);
                let url = entity.context("缺少分段下载地址")?.url.clone();
                control.progress.connections.store(1, Relaxed);
                let response = interruptible(
                    &mut control.cancel,
                    timeout(idle, full_response(client, url)),
                )
                .await?
                .map_err(|_| interrupted("等待服务器响应超时"))??;
                return Ok(Some(response));
            }
            Frame::Data(slot, data, next) => {
                let lease = plan.lease(slot);
                // The server still sees the full range it originally accepted.
                // If an idle slot took over its tail, discard any surplus in
                // the boundary frame and close the donor response immediately.
                let segment = &sink.layout.segments[lease.segment];
                let keep = (data.len() as u64).min(segment.end - segment.next);
                sink.write(lease.segment, &data[..keep as usize], control)
                    .await?;
                let segment = &mut sink.layout.segments[lease.segment];
                if next.is_some() && segment.next < segment.end {
                    active.push(pull(
                        client,
                        entity,
                        slot,
                        segment.next,
                        lease.wire_end,
                        next,
                    ));
                } else {
                    if segment.end == u64::MAX {
                        segment.end = segment.next;
                    }
                    ensure!(segment.next == segment.end, "文件分段下载不完整");
                    plan.finish(slot, segment.next, Instant::now());
                    fill = true;
                }
            }
        }
    }
}

async fn attempt(client: &Client, job: &Job, control: &mut Control) -> Result<()> {
    control.progress.connections.store(1, Relaxed);
    let idle = Duration::from_secs(job.network.idle_timeout_s);
    let mut mode = interruptible(
        &mut control.cancel,
        timeout(idle, probe(client, &job.source, &control.progress)),
    )
    .await?
    .map_err(|_| interrupted("等待服务器响应超时"))??;
    loop {
        let (entity, whole, total) = match mode {
            Mode::Ranges(ref entity) => (Some(entity), None, Some(entity.total)),
            Mode::Full(response) => {
                disposition(&control.progress, &response);
                let total = response.content_length();
                ensure!(
                    total.is_none_or(|n| n <= i64::MAX as u64),
                    "文件大小超出系统限制"
                );
                (None, Some(response), total)
            }
        };
        let mut sink = Sink::open(job, control, entity, total).await?;
        let result = pump(client, job, control, &mut sink, entity, whole).await;
        sink.layout.publish(&control.progress);
        // Await pending file writes and atomically record only durable bytes
        // before acknowledging pause, retry, shutdown or completion.
        sink.save().await?;
        if let Some(response) = result? {
            mode = Mode::Full(response);
            continue;
        }
        let done = sink.layout.done();
        ensure!(
            total.is_none_or(|n| n == done) && sink.file.metadata().await?.len() == done,
            "文件大小与下载进度不一致"
        );
        control.progress.total.store(done, Relaxed);
        return Ok(());
    }
}

/// Only a fully written, synchronized file returns true. The scheduler owns
/// publication and may remove the checkpoint once publication has succeeded.
pub(super) async fn download(client: Client, job: Job, mut control: Control) -> Result<bool> {
    let settings = &job.network;
    for retry in 0..=settings.retries {
        let result = attempt(&client, &job, &mut control).await;
        control.progress.connections.store(0, Relaxed);
        match result {
            Ok(()) => return Ok(true),
            Err(error) if error.is::<Paused>() => break,
            Err(error) => {
                let Some(delay) =
                    network::retry_delay(&error, retry, settings.retries, settings.retry_delay_ms)
                else {
                    return Err(error);
                };
                if interruptible(&mut control.cancel, sleep(delay))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
    }
    let durable = progress(&job.part);
    control.progress.done.store(durable, Relaxed);
    if durable == 0
        && let Ok(mut segments) = control.progress.segments.lock()
    {
        segments.clear();
    }
    Ok(false)
}

#[cfg(test)]
mod tests;
