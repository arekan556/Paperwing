//! HTTP representation negotiation, concurrent byte ranges and durable checkpoints.
//! One future owns the file. Dropping the request set stops every in-flight range
//! without detached writers that could race a subsequent pause or removal.
mod origins;
mod schedule;
use crate::model::HttpDiagnostics;
pub(super) use origins::Origins;
use origins::Permit;

use super::{
    Control, Job, Progress,
    limits::Connections,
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
    sync::{Mutex, atomic::Ordering::Relaxed},
    time::Duration,
};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    sync::watch,
    time::{Instant, sleep, sleep_until, timeout, timeout_at},
};

const MIB: u64 = 1 << 20;
pub(super) const MAX_LANES: u32 = 16;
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

pub(super) fn binary_name(name: &str) -> bool {
    const EXTENSIONS: &str = "iso img bin dmg torrent zip 7z rar tar tgz gz xz bz2 zst cab
        exe msi msix msixbundle appx appxbundle apk xapk deb rpm appimage pkg snap jar
        pdf doc docx xls xlsx ppt pptx epub jpg jpeg png webp gif bmp avif heic heif ico jxl tif tiff
        mp3 flac aac ogg wav m4a opus mp4 mkv avi mov webm wmv m4v mpg mpeg";
    crate::model::archive_volume(name)
        || name.rsplit_once('.').is_some_and(|(_, ext)| {
            EXTENSIONS
                .split_ascii_whitespace()
                .any(|known| known.eq_ignore_ascii_case(ext))
        })
}

pub(super) fn html_name(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        ["html", "htm", "xhtml"]
            .iter()
            .any(|e| ext.eq_ignore_ascii_case(e))
    })
}

fn binary_url(url: &Url) -> bool {
    url.path_segments()
        .and_then(|mut parts| parts.next_back())
        .is_some_and(|last| {
            binary_name(&percent_encoding::percent_decode_str(last).decode_utf8_lossy())
        })
        || url.query_pairs().any(|(key, value)| {
            matches!(
                key.to_ascii_lowercase().as_str(),
                "filename" | "file" | "download"
            ) && binary_name(&value)
        })
}

const PAGE_ERROR: &str = "服务器返回了网页，下载链接可能已过期，请更换下载链接";
const SNIFF_LIMIT: usize = 512;

// A successful HTTP status may still describe a login or expired-link page.
// Check before opening a fresh sink, which would discard a valid checkpoint.
// The independent preview path must still be able to describe an HTML page.
fn check_payload(response: &Response, binary: bool) -> Result<()> {
    let page = response
        .headers()
        .get_all(CONTENT_TYPE)
        .iter()
        .any(|value| {
            let Ok(value) = value.to_str() else {
                return false;
            };
            let mime = value.split(';').next().unwrap_or_default().trim();
            mime.eq_ignore_ascii_case("text/html")
                || mime.eq_ignore_ascii_case("application/xhtml+xml")
        });
    ensure!(
        !(page && (binary || binary_url(response.url()))),
        "{PAGE_ERROR}"
    );
    Ok(())
}

// Only a partial signature needs another frame. Ordinary binary files can be
// written immediately, even on a connection that stalls after its first byte.
fn needs_more_prefix(data: &[u8]) -> Result<bool> {
    let prefix = &data[..data.len().min(SNIFF_LIMIT)];
    const BOM: &[u8] = b"\xef\xbb\xbf";
    if BOM.starts_with(prefix) {
        return Ok(true);
    }
    let mut text = prefix
        .strip_prefix(BOM)
        .unwrap_or(prefix)
        .trim_ascii_start();
    // A comment or XML declaration can precede the root HTML element.
    loop {
        let end = if text.starts_with(b"<!--") {
            b"-->".as_slice()
        } else if text.starts_with(b"<?xml") {
            b"?>".as_slice()
        } else {
            break;
        };
        let Some(at) = text.windows(end.len()).position(|w| w == end) else {
            return Ok(data.len() < SNIFF_LIMIT);
        };
        text = text[at + end.len()..].trim_ascii_start();
    }
    for marker in [
        b"<html".as_slice(),
        b"<!doctype html",
        b"<head",
        b"<body",
        b"<title",
        b"<form",
        b"<!--",
        b"<?xml",
    ] {
        if text.len() <= marker.len() && marker[..text.len()].eq_ignore_ascii_case(text) {
            return Ok(data.len() < SNIFF_LIMIT);
        }
        if let Some(tag) = text.get(..marker.len())
            && tag.eq_ignore_ascii_case(marker)
            && let Some(&next) = text.get(marker.len())
            && (next.is_ascii_whitespace() || matches!(next, b'>' | b'/'))
        {
            anyhow::bail!("{PAGE_ERROR}");
        }
    }
    Ok(false)
}

async fn payload_chunk(response: &mut Response, sniff: bool) -> Result<Option<Bytes>> {
    let Some(chunk) = response.chunk().await.map_err(request_error)? else {
        return Ok(None);
    };
    if !sniff || !needs_more_prefix(&chunk)? {
        return Ok(Some(chunk));
    }
    let mut prefix = bytes::BytesMut::from(chunk.as_ref());
    while let Some(next) = response.chunk().await.map_err(request_error)? {
        prefix.extend_from_slice(&next);
        if !needs_more_prefix(&prefix)? {
            break;
        }
    }
    Ok(Some(prefix.freeze()))
}

/// A one-byte 206 probe usually excludes HTML immediately. If that byte may
/// start a page, check a bounded prefix at the resolved location before any
/// source change, including a confirmed restart.
async fn verify_replacement_body(
    client: &Client,
    reply: &mut Response,
    total: Option<u64>,
) -> Result<()> {
    let Some(chunk) = payload_chunk(reply, true).await? else {
        ensure!(total.unwrap_or_default() == 0, "服务器提前结束了传输");
        return Ok(());
    };
    if reply.status() != StatusCode::PARTIAL_CONTENT {
        return Ok(());
    }
    ensure!(chunk.len() == 1, "文件分段长度不符");
    let total = total.context("文件大小未知")?;
    if total > 1 && needs_more_prefix(&chunk)? {
        let end = total.min(SNIFF_LIMIT as u64);
        let mut request = client
            .get(reply.url().clone())
            .header(ACCEPT_ENCODING, "identity")
            .header(RANGE, format!("bytes=0-{}", end - 1));
        if let Some(tag) = validator(reply.headers()) {
            request = request.header(IF_RANGE, tag);
        }
        let mut prefix = request.send().await.map_err(request_error)?;
        check_response(&prefix)?;
        check_payload(&prefix, true)?;
        payload_chunk(&mut prefix, true)
            .await?
            .context("未收到文件内容")?;
        ensure!(
            prefix.status() == StatusCode::PARTIAL_CONTENT
                && prefix.url() == reply.url()
                && range(prefix.headers(), 0, end)? == total
                && validator(prefix.headers()) == validator(reply.headers()),
            "验证时文件内容发生变化，请重新验证"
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

/// Only this result is eligible for a destructive restart. An HTTP error,
/// login page or invalid probe must never be overrideable by confirmation.
#[derive(Debug)]
pub(super) struct SourceConflict {
    pub reason: &'static str,
    pub done: u64,
    pub total: Option<u64>,
}

impl std::fmt::Display for SourceConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::model::bytes;
        write!(f, "{}。", self.reason)?;
        if self.done > 0 {
            write!(f, "已保留 {}，", bytes(self.done))?;
        } else {
            write!(f, "已保留原临时文件，")?;
        }
        if let Some(total) = self.total {
            write!(f, "从头下载需要 {}。", bytes(total))?;
        } else {
            write!(f, "需重下的大小未知。")?;
        }
        write!(f, "请在“更换链接”中验证原链接或新地址")
    }
}

impl std::error::Error for SourceConflict {}

fn previous_layout(part: &Path, total: Option<u64>) -> Result<Option<Layout>> {
    if let Some(layout) = Layout::load(part) {
        if layout.done() > 0 {
            return Ok(Some(layout));
        }
        if std::fs::symlink_metadata(part)?.len() == 0 {
            return Ok(None);
        }
    }
    // A missing or unreadable map cannot authorize either a resume or the
    // truncation of an existing payload. The file may be sparse, so never
    // present its length as the number of downloaded bytes.
    if checkpoint(part).try_exists()? || std::fs::symlink_metadata(part)?.len() > 0 {
        return Err(SourceConflict {
            reason: "本地断点记录缺失或损坏，无法确认已下载的内容",
            done: 0,
            total,
        }
        .into());
    }
    Ok(None)
}

impl Layout {
    fn conflict(&self, reason: &'static str, total: Option<u64>) -> anyhow::Error {
        SourceConflict {
            reason,
            done: self.done(),
            total,
        }
        .into()
    }

    fn check_identity(&self, source: &str, entity: &Entity) -> Result<()> {
        let total = Some(entity.total);
        if self.segments.last().map(|s| s.end) != total {
            return Err(self.conflict("文件大小已变化", total));
        }
        if self.identity != entity.fingerprint(source) {
            return Err(self.conflict("文件地址或版本标识已变化，无法确认是同一文件", total));
        }
        Ok(())
    }
}

/// Only a user-initiated source edit may rebind a paused checkpoint. ETags
/// are scoped to a resource: two unrelated paths can use the same tag.
pub(super) async fn rebind_checkpoint(
    client: &Client,
    old: &str,
    new: &str,
    filename: &str,
    part: &Path,
) -> Result<bool> {
    let original = Url::parse(old)?;
    let replacement = Url::parse(new)?;
    let same_origin = original.origin() == replacement.origin();
    let binary = binary_url(&original) || binary_url(&replacement) || !html_name(filename);
    // Even an unstarted job must retain its old URL on a failed edit. This
    // request validates the new location and checks compatibility in one go.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut reply = timeout_at(deadline, range_probe(client, replacement))
        .await
        .context("验证新下载地址超时")??;
    check_payload(&reply, binary)?;
    ensure!(
        !super::media::matches(reply.url().as_str()),
        "暂不支持更换流媒体下载地址"
    );
    let partial = reply.status() == StatusCode::PARTIAL_CONTENT;
    let total = if partial {
        Some(range(reply.headers(), 0, 1)?)
    } else {
        reply.content_length()
    };
    ensure!(
        total.is_none_or(|n| n <= i64::MAX as u64),
        "文件大小超出系统限制"
    );
    if binary {
        timeout_at(deadline, verify_replacement_body(client, &mut reply, total))
            .await
            .context("验证新下载地址超时")??;
    }
    let Some(mut layout) = previous_layout(part, total)? else {
        return Ok(false);
    };
    let done = layout.done();
    if !partial {
        return Err(layout.conflict("服务器仅返回完整文件，不支持断点续传", total));
    }
    if !same_origin {
        return Err(layout.conflict("来源站点已变化，无法确认是同一文件", total));
    }
    let Some(tag) = validator(reply.headers()).filter(|tag| tag.as_bytes().starts_with(b"\""))
    else {
        return Err(layout.conflict("服务器未提供可靠的文件版本标识", total));
    };
    let entity = Entity {
        url: reply.url().clone(),
        tag,
        total: total.context("文件大小未知")?,
    };
    drop(reply);
    // Reconstructing the old fingerprint proves the original redirect resolved
    // to this exact URL (including query), validator and representation length.
    layout.check_identity(old, &entity)?;
    if old == new {
        // The initial bytes=0-0 request can succeed even if the server then
        // ignores If-Range. Check an actual missing byte so the original-URL
        // action can offer a restart instead of sending the job into a loop.
        timeout_at(deadline, layout.check_resume(client, &entity, binary))
            .await
            .context("验证断点续传超时")??;
    }
    let mut file = File::open(part).await?;
    let (_tx, rx) = watch::channel(false);
    layout.verify(&mut file, &rx).await?;
    if layout.done() != done {
        return Err(SourceConflict {
            reason: "本地文件与断点校验结果不一致",
            done,
            total,
        }
        .into());
    }
    if old != new {
        layout.identity = entity.fingerprint(new);
        layout.persist(checkpoint(part)).await?;
    }
    Ok(true)
}

impl Layout {
    async fn check_resume(&self, client: &Client, entity: &Entity, binary: bool) -> Result<()> {
        let Some(pending) = self.segments.iter().find(|s| s.next < s.end) else {
            return Ok(());
        };
        let start = pending.next;
        let mut whole = match pull(client, Some(entity), binary, start, start + 1, None).await? {
            Frame::Data(..) => return Ok(()),
            Frame::Whole(response) => response,
            Frame::RetryFull => full_response(client, entity.url.clone()).await?,
        };
        check_payload(&whole, binary)?;
        let total = whole.content_length();
        ensure!(
            total.is_none_or(|n| n <= i64::MAX as u64),
            "文件大小超出系统限制"
        );
        if binary {
            verify_replacement_body(client, &mut whole, total).await?;
        }
        Err(self.conflict("服务器未接受断点续传请求", total))
    }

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
        let prior = previous_layout(part, total)?;
        if let Some(layout) = &prior {
            let previous = layout.segments.last().map(|s| s.end);
            control.progress.done.store(layout.done(), Relaxed);
            control.progress.total.store(previous.unwrap_or(0), Relaxed);
            layout.publish(&control.progress);
            if previous != total {
                return Err(layout.conflict("文件大小已变化或无法确认", total));
            }
        }
        job.check_space(&control.progress, total).await?;
        if let Some(layout) = &prior {
            let Some(entity) = entity else {
                return Err(layout.conflict("服务器无法安全续传，只能重新下载", total));
            };
            layout.check_identity(&job.source, entity)?;
        }
        let mut file = File::options().read(true).write(true).open(part).await?;
        let identity = entity.map(|e| e.fingerprint(&job.source));
        let (layout, hashes) = if let Some(mut prior) = prior {
            let hashes = prior.verify(&mut file, &control.cancel).await?;
            (prior, hashes)
        } else {
            // Only an empty job may discard a zero-byte checkpoint.
            ensure!(
                file.metadata().await?.len() == 0,
                "临时文件已变化，请重新验证"
            );
            match tokio::fs::remove_file(checkpoint(part)).await {
                Ok(()) => (),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(error) => return Err(error.into()),
            }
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
    if progress.done.load(Relaxed) > 0 {
        return;
    }
    let value = response
        .headers()
        .get(CONTENT_DISPOSITION)
        .and_then(|v| std::str::from_utf8(v.as_bytes()).ok());
    if let Ok(mut name) = progress.disposition.lock() {
        *name = value.map(str::to_owned);
    }
}

fn report(
    progress: &Progress,
    limit: u32,
    site: &origins::Site,
    update: impl FnOnce(&mut HttpDiagnostics),
) {
    let mut sample = progress.http_diagnostics().unwrap_or_default();
    let (target, cooling) = site.status();
    sample.limit = limit;
    sample.target = target.min(sample.limit);
    sample.cooling = cooling;
    update(&mut sample);
    progress.set_http_diagnostics(sample);
}

enum Mode {
    Ranges(Entity),
    Full(Response, Permit),
    RetryFull(Url),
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

async fn first_byte(client: &Client, source: Url) -> Result<Response> {
    ensure!(allowed_redirect(None, &source), "不安全的下载地址");
    let response = client
        .get(source)
        .header(ACCEPT_ENCODING, "identity")
        .header(RANGE, "bytes=0-0")
        .send()
        .await
        .map_err(request_error)?;
    if !range_rejected(response.status()) {
        check_response(&response)?;
    }
    Ok(response)
}

pub(super) async fn range_probe(client: &Client, source: Url) -> Result<Response> {
    let response = first_byte(client, source).await?;
    if range_rejected(response.status()) {
        // Some servers do not accept Range, including for empty files. Retry
        // at the resolved URL without consuming a second redirect ticket.
        let url = response.url().clone();
        drop(response);
        return full_response(client, url).await;
    }
    Ok(response)
}

/// Admit probes and fallback GETs independently. Waiting for another job's
/// Retry-After does not count against this request's network idle timer.
async fn open_request(
    client: &Client,
    job: &Job,
    control: &mut Control,
    url: Url,
    probe: bool,
) -> Result<(Response, Permit)> {
    let site = control.limiter.origins.site(&url);
    control.progress.connections.store(0, Relaxed);
    let mut changes = site.updates.subscribe();
    let mut limits = control.limiter.connections.subscribe();
    let (permit, mut limit) = interruptible(&mut control.cancel, async {
        'admit: loop {
            let mut cap = Connections::current(&mut limits, job.connections);
            let pending = site.acquire(cap.site);
            tokio::pin!(pending);
            loop {
                report(&control.progress, cap.task, &site, |_| {});
                tokio::select! {
                    biased;
                    _ = limits.changed() => {
                        let next = Connections::current(&mut limits, job.connections);
                        if next.site != cap.site {
                            continue 'admit;
                        }
                        cap = next;
                    }
                    granted = &mut pending => break 'admit (granted, cap.task),
                    _ = changes.changed() => (),
                }
            }
        }
    })
    .await?;
    report(&control.progress, limit, &site, |_| {});
    let permit = permit?;
    control.progress.connections.store(1, Relaxed);
    let idle = Duration::from_secs(job.network.idle_timeout_s);
    let request = async {
        if probe {
            first_byte(client, url).await
        } else {
            full_response(client, url).await
        }
    };
    // Keep one request and deadline alive across edits, even when the
    // server has not yet sent headers. Only diagnostics change in this phase.
    let response = interruptible(&mut control.cancel, async {
        let headers = timeout(idle, request);
        tokio::pin!(headers);
        loop {
            tokio::select! {
                biased;
                reply = &mut headers => break reply,
                _ = limits.changed() => limit = Connections::current(&mut limits, job.connections).task,
                _ = changes.changed() => (),
            }
            report(&control.progress, limit, &site, |_| {});
        }
    })
        .await?
        .map_err(|_| network::timeout("等待服务器响应超时"))?
        .inspect_err(|error| {
            site.observe_error(error, Duration::from_millis(job.network.retry_delay_ms));
            report(&control.progress, limit, &site, |_| {});
        })?;
    Ok((response, permit))
}

/// Request one byte instead of trusting HEAD or Accept-Ranges. Many servers
/// ignore Range entirely; in that case stream this very response without
/// making a second request.
fn classify_probe(
    response: Response,
    permit: Permit,
    progress: &Progress,
    binary: bool,
) -> Result<Mode> {
    if range_rejected(response.status()) {
        return Ok(Mode::RetryFull(response.url().clone()));
    }
    if response.status() == StatusCode::OK {
        return Ok(Mode::Full(response, permit));
    }
    check_payload(&response, binary)?;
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
    Ok(Mode::RetryFull(response.url().clone()))
}

enum Frame {
    Data(Bytes, Option<Response>),
    Whole(Response),
    RetryFull,
}

/// At most one body frame per connection is held in memory. When the last
/// bytes arrive, require EOF before committing that segment to the map.
async fn pull(
    client: &Client,
    entity: Option<&Entity>,
    binary: bool,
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
        check_payload(&response, binary)?;
        if range(response.headers(), offset, end)? != original.total
            || *response.url() != original.url
            || validator(response.headers()).as_ref() != Some(&original.tag)
        {
            return Ok(Frame::RetryFull);
        }
        response
    };
    let left = end - offset;
    let Some(chunk) = payload_chunk(&mut response, binary && offset == 0).await? else {
        if end != u64::MAX && left != 0 {
            return Err(interrupted("服务器提前结束了传输"));
        }
        return Ok(Frame::Data(Bytes::new(), None));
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
    Ok(Frame::Data(chunk, more))
}

/// The owner polls every body on the same task. Disk and limiter waits
/// suspend *all* reads, so charge them to none of the per-request timers.
#[derive(Default)]
struct NetworkClock(Mutex<Duration>);

impl NetworkClock {
    fn now(&self) -> Instant {
        Instant::now() - *self.0.lock().expect("HTTP network clock")
    }

    async fn local<T>(&self, work: impl Future<Output = T>) -> T {
        let start = Instant::now();
        let result = work.await;
        *self.0.lock().expect("HTTP network clock") += start.elapsed();
        result
    }

    async fn read(
        &self,
        slot: usize,
        permit: Permit,
        idle: Duration,
        read: impl Future<Output = Result<Frame>>,
    ) -> (usize, Permit, Result<Frame>) {
        let start = self.now();
        tokio::pin!(read);
        let mut remaining = idle;
        let result = loop {
            match timeout(remaining, read.as_mut()).await {
                Ok(result) => break result,
                Err(_) => {
                    remaining = idle.saturating_sub(self.now().duration_since(start));
                    if remaining.is_zero() {
                        break Err(network::timeout("等待数据超时"));
                    }
                }
            }
        };
        (slot, permit, result)
    }
}

async fn pump(
    client: &Client,
    job: &Job,
    control: &mut Control,
    sink: &mut Sink,
    entity: Option<&Entity>,
    binary: bool,
    mut whole: Option<(Response, Permit)>,
) -> Result<Option<Mode>> {
    let idle = Duration::from_secs(job.network.idle_timeout_s);
    let delay = Duration::from_millis(job.network.retry_delay_ms);
    let mut limits = control.limiter.connections.subscribe();
    let mut cap = Connections::current(&mut limits, job.connections);
    let mut plan = Plan::new(entity.map_or(0, |e| e.total), cap.site, entity.is_some());
    let site = match entity {
        Some(entity) => control.limiter.origins.site(&entity.url),
        None => control
            .limiter
            .origins
            .site(whole.as_ref().context("缺少完整响应")?.0.url()),
    };
    let clock = NetworkClock::default();
    let mut active = FuturesUnordered::new();
    let mut admission = None;
    let mut changes = site.updates.subscribe();
    let mut exhausted = None;
    report(&control.progress, cap.task, &site, |_| {});
    loop {
        control
            .progress
            .connections
            .store(active.len() as u32, Relaxed);
        // Reductions drain already accepted responses. No new lease or
        // retry can start before this job has room under the new ceiling.
        let room = exhausted.is_none() && active.len() < cap.task as usize;
        let ready = room && plan.ready(&sink.layout, clock.now());
        let retry = plan.next_retry().filter(|_| !ready && room);
        if active.is_empty() && !ready && retry.is_none() {
            return exhausted.map_or(Ok(None), Err);
        }
        // Don't reserve file intervals or count a connection before the site
        // admits the request. Keep a waiter's FIFO position across data frames.
        if ready && whole.is_none() {
            admission.get_or_insert_with(|| Box::pin(site.acquire(cap.site)));
        } else {
            admission = None;
        }
        let (slot, permit, result) = tokio::select! {
            biased;
            _ = control.cancel.wait_for(|stop| *stop) => return Err(Paused.into()),
            _ = limits.changed() => {
                let next = Connections::current(&mut limits, job.connections);
                if next.task > cap.task && let Some(entity) = entity {
                    plan.expand(entity.total, next.site, clock.now());
                }
                if next.site != cap.site {
                    admission = None;
                }
                cap = next;
                report(&control.progress, cap.task, &site, |_| {});
                continue;
            }
            _ = changes.changed() => {
                report(&control.progress, cap.task, &site, |_| {});
                continue;
            }
            _ = async { sleep_until(retry.expect("scheduled retry")).await }, if retry.is_some() => continue,
            granted = async {
                if let Some((response, permit)) = whole.take() {
                    Ok((Some(response), permit))
                } else {
                    admission.as_mut().expect("waiting for site").await.map(|permit| (None, permit))
                }
            }, if ready => {
                admission = None;
                let (response, permit) = match granted {
                    Ok(stream) => stream,
                    Err(error) => {
                        // A sibling may have received a long Retry-After.
                        // Stop new requests but let existing ones drain.
                        exhausted = Some(error);
                        continue;
                    }
                };
                let Some((slot, lease)) = plan.claim(&mut sink.layout, &mut sink.hashes, clock.now()) else {
                    continue;
                };
                report(&control.progress, cap.task, &site, |sample| sample.handoffs += u32::from(lease.handoff));
                active.push(clock.read(slot, permit, idle, pull(
                    client, entity, binary, lease.from, lease.wire_end, response,
                )));
                sink.layout.publish(&control.progress);
                continue;
            }
            frame = active.next(), if !active.is_empty() => frame.context("分段下载中断")?,
        };
        let frame = match result {
            Ok(frame) => frame,
            Err(error) => {
                site.observe_error(&error, delay);
                if entity.is_none() || (cap.site == 1 && active.is_empty()) {
                    report(&control.progress, cap.task, &site, |_| {});
                    // Single streams keep the established re-probe policy.
                    return Err(error);
                }
                let pass = plan.lease(slot).retries;
                let wait = network::retry_delay(
                    &error,
                    pass,
                    job.network.retries,
                    job.network.retry_delay_ms,
                );
                report(&control.progress, cap.task, &site, |sample| {
                    sample.stalls += u32::from(network::timed_out(&error));
                    sample.retries += u32::from(wait.is_some());
                });
                if let Some(wait) = wait {
                    plan.backoff(slot, wait);
                } else if network::transient(&error) {
                    // Drain healthy requests and save their committed bytes.
                    // The outer attempt must not multiply the lane's budget.
                    exhausted.get_or_insert_with(|| anyhow::anyhow!("{error:#}"));
                } else {
                    return Err(error);
                }
                continue;
            }
        };
        match frame {
            Frame::Whole(response) => return Ok(Some(Mode::Full(response, permit))),
            Frame::RetryFull => {
                // Returning first drops every active range and queued admission.
                let url = entity.context("缺少分段下载地址")?.url.clone();
                return Ok(Some(Mode::RetryFull(url)));
            }
            Frame::Data(data, next) => {
                let lease = plan.lease(slot);
                // A handoff can shorten the owned interval but the server
                // keeps sending the original range. Discard surplus bytes.
                let segment = &sink.layout.segments[lease.segment];
                let keep = (data.len() as u64).min(segment.end - segment.next);
                if keep > 0 {
                    plan.received(slot, clock.now());
                    permit.sample(keep);
                }
                clock
                    .local(sink.write(lease.segment, &data[..keep as usize], control))
                    .await?;
                let segment = &mut sink.layout.segments[lease.segment];
                if next.is_some() && segment.next < segment.end {
                    active.push(clock.read(
                        slot,
                        permit,
                        idle,
                        pull(client, entity, binary, segment.next, lease.wire_end, next),
                    ));
                } else {
                    if segment.end == u64::MAX {
                        segment.end = segment.next;
                    }
                    ensure!(segment.next == segment.end, "文件分段下载不完整");
                    plan.finish(slot, segment.next, clock.now());
                }
            }
        }
    }
}

async fn attempt(client: &Client, job: &Job, control: &mut Control) -> Result<()> {
    let source = Url::parse(&job.source).context("无效的下载地址")?;
    if let Some(saved) = Layout::load(&job.part).filter(|layout| layout.done() > 0) {
        control.progress.done.store(saved.done(), Relaxed);
        saved.publish(&control.progress);
    }
    let binary = control.progress.expected_binary
        || binary_url(&source)
        || !(control.progress.expected_html || html_name(source.path()));
    let (reply, permit) = open_request(client, job, control, source, true).await?;
    let mut mode = classify_probe(reply, permit, &control.progress, binary)?;
    loop {
        let (entity, whole, total) = match mode {
            Mode::Ranges(ref entity) => {
                control.progress.connections.store(0, Relaxed);
                (Some(entity), None, Some(entity.total))
            }
            Mode::RetryFull(url) => {
                let (response, permit) = open_request(client, job, control, url, false).await?;
                mode = Mode::Full(response, permit);
                continue;
            }
            Mode::Full(response, permit) => {
                check_payload(&response, binary)?;
                disposition(&control.progress, &response);
                let total = response.content_length();
                ensure!(
                    total.is_none_or(|n| n <= i64::MAX as u64),
                    "文件大小超出系统限制"
                );
                (None, Some((response, permit)), total)
            }
        };
        let mut sink = Sink::open(job, control, entity, total).await?;
        let result = pump(client, job, control, &mut sink, entity, binary, whole).await;
        // A paused job may need to persist a newly split range even if the
        // last write was already durable. A failed If-Range with no new data
        // must instead leave the previous map byte-for-byte intact.
        let save = match &result {
            Ok(None) => true,
            Err(error) if error.is::<Paused>() => true,
            _ => sink.dirty != 0,
        };
        if save {
            sink.layout.publish(&control.progress);
            sink.save().await?;
        } else if let Some(saved) = Layout::load(&job.part) {
            saved.publish(&control.progress);
        }
        if let Some(next) = result? {
            mode = next;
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
                let delay =
                    network::retry_delay(&error, retry, settings.retries, settings.retry_delay_ms);
                if let Some(mut report) = control.progress.http_diagnostics() {
                    report.stalls += u32::from(network::timed_out(&error));
                    report.retries += u32::from(delay.is_some());
                    control.progress.set_http_diagnostics(report);
                }
                let Some(delay) = delay else {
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

#[cfg(test)]
mod adaptive_tests;
