//! Clear HLS VOD. Fetch a bounded window concurrently, committing complete,
//! validated segments to a single staging file in playlist order.
pub(super) mod manifest;
mod output;
#[cfg(test)]
mod tests;

use super::{Control, Job, Network, Progress, limiter::Limiter, network, transfer};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, stream};
use manifest::{Clip, Playlist, Resource};
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use reqwest::{Client, StatusCode, Url, header};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::{Arc, atomic::Ordering::Relaxed},
    time::Duration,
};
use tokio::time::{sleep, timeout};

pub(super) const PLAYLIST_LIMIT: usize = 2 * 1024 * 1024;
const BODY_LIMIT: usize = 32 * 1024 * 1024;

pub(crate) fn matches(source: &str) -> bool {
    Url::parse(source).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.path().to_ascii_lowercase().ends_with(".m3u8")
    })
}

pub(super) fn progress(part: &Path) -> u64 {
    output::Checkpoint::load(part).map_or(0, |saved| saved.bytes)
}

/// Include in-flight bytes in the speed samples, even at low transfer rates.
/// A canceled or failed request gives its credit back. A committed segment
/// leaves the count unchanged when its response buffer is released.
struct Body {
    data: Vec<u8>,
    pending: Option<Arc<Progress>>,
}

impl Drop for Body {
    fn drop(&mut self) {
        if let Some(progress) = &self.pending {
            progress.done.fetch_sub(self.data.len() as u64, Relaxed);
        }
    }
}

fn require_range(reply: &reqwest::Response, start: u64, end: u64) -> Result<()> {
    let mut ranges = reply.headers().get_all(header::CONTENT_RANGE).iter();
    let raw = ranges.next().context("HLS 分片缺少内容范围")?.to_str()?;
    let (span, total) = raw.split_once('/').context("HLS 分片范围格式错误")?;
    ensure!(
        ranges.next().is_none()
            && span.eq_ignore_ascii_case(&format!("bytes {start}-{}", end - 1))
            && total.parse::<u64>().is_ok_and(|n| n >= end),
        "HLS 分片范围不匹配"
    );
    Ok(())
}

async fn fetch(
    client: &Client,
    item: &Resource,
    limit: usize,
    limiter: &Limiter,
    progress: Option<&Arc<Progress>>,
    idle: Duration,
) -> Result<(Url, Body)> {
    let mut request = client
        .get(item.url.clone())
        .header(header::ACCEPT_ENCODING, "identity");
    if let Some((start, end)) = item.span {
        request = request.header(header::RANGE, format!("bytes={start}-{}", end - 1));
    }
    let mut response = timeout(idle, request.send())
        .await
        .map_err(|_| network::interrupted("等待 HLS 服务器响应超时"))?
        .map_err(network::request_error)?;
    let status = response.status();
    let effective = response.url().clone();
    manifest::check_reference(&item.url, &effective)?;
    network::check_transient(&response)?;
    ensure!(
        response
            .headers()
            .get_all(header::CONTENT_ENCODING)
            .iter()
            .all(|v| v.as_bytes().eq_ignore_ascii_case(b"identity")),
        "不支持压缩的 HLS 响应"
    );
    let expected = match item.span {
        Some((start, end)) => {
            ensure!(
                status == StatusCode::PARTIAL_CONTENT,
                "服务器未返回所需的 HLS 分片范围（HTTP {status}）"
            );
            require_range(&response, start, end)?;
            ensure!(
                response.content_length().is_none_or(|n| n == end - start),
                "HLS 分片长度不匹配"
            );
            Some(end - start)
        }
        None => {
            ensure!(
                status == StatusCode::OK && !response.headers().contains_key(header::CONTENT_RANGE),
                "未收到完整的 HLS 响应（HTTP {status}）"
            );
            response.content_length()
        }
    };
    ensure!(
        expected.is_none_or(|n| n <= limit as u64),
        "HLS 清单或单片过大"
    );
    let mut body = Body {
        data: Vec::new(),
        pending: progress.cloned(),
    };
    while let Some(chunk) = timeout(idle, response.chunk())
        .await
        .map_err(|_| network::interrupted("等待 HLS 数据超时"))?
        .map_err(network::request_error)?
    {
        ensure!(chunk.len() <= limit - body.data.len(), "HLS 清单或单片过大");
        for piece in chunk.chunks(limiter.quantum()) {
            limiter.acquire(piece.len()).await;
            body.data.extend_from_slice(piece);
            if let Some(progress) = progress {
                progress.done.fetch_add(piece.len() as u64, Relaxed);
            }
        }
    }
    ensure!(
        !body.data.is_empty() && expected.is_none_or(|n| n == body.data.len() as u64),
        "HLS 清单或分片长度不符"
    );
    Ok((effective, body))
}

async fn retry(
    client: &Client,
    item: &Resource,
    limit: usize,
    limiter: &Limiter,
    progress: Option<&Arc<Progress>>,
    options: &Network,
) -> Result<(Url, Body)> {
    let idle = Duration::from_secs(options.idle_timeout_s);
    let retries = if progress.is_some() {
        options.hls_retries
    } else {
        options.retries
    };
    for pass in 0..=retries {
        match fetch(client, item, limit, limiter, progress, idle).await {
            Err(error) => {
                let Some(delay) =
                    network::retry_delay(&error, pass, retries, options.retry_delay_ms)
                else {
                    return Err(error);
                };
                // The caller's cancel branch drops the entire request set,
                // including any sleeps, before acknowledging a pause.
                sleep(delay).await
            }
            Ok(value) => return Ok(value),
        }
    }
    unreachable!()
}

struct Plan {
    identity: [u8; 32],
    clip: Clip,
}

async fn resolve(client: &Client, job: &Job, limiter: &Limiter) -> Result<Plan> {
    let source = &job.source;
    let mut resource = Resource {
        url: Url::parse(source)?,
        span: None,
    };
    manifest::check_reference(&resource.url, &resource.url)?;
    let mut digest = Sha256::new();
    digest.update(source.as_bytes());
    for _ in 0..4 {
        let (url, text) = retry(
            client,
            &resource,
            PLAYLIST_LIMIT,
            limiter,
            None,
            &job.network,
        )
        .await?;
        digest.update([0]);
        digest.update(url.as_str());
        digest.update([0]);
        digest.update(Sha256::digest(&text.data));
        match manifest::parse(&url, &text.data)? {
            Playlist::Master(streams) => {
                resource.url = streams
                    .into_iter()
                    .max_by_key(|s| s.bandwidth)
                    .context("HLS 无可用码流")?
                    .url;
            }
            Playlist::Media(clip) => {
                return Ok(Plan {
                    identity: digest.finalize().into(),
                    clip,
                });
            }
        }
    }
    bail!("HLS 清单嵌套过深或循环引用")
}

pub(crate) fn output_name(source: &str, mp4: bool) -> Result<String> {
    let url = Url::parse(source)?;
    let name = url
        .path_segments()
        .and_then(|mut parts| parts.next_back())
        .unwrap_or_default();
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let ext = if mp4 { "mp4" } else { "ts" };
    // The existing filename service performs percent decoding, path and device
    // checks, duplicate numbering, and honors any explicit user override.
    let stem = if stem.is_empty() { "video" } else { stem };
    let decoded = percent_decode_str(stem).decode_utf8_lossy();
    let safe = utf8_percent_encode(&decoded, NON_ALPHANUMERIC);
    Ok(format!("attachment; filename*=UTF-8''{safe}.{ext}"))
}

struct Connection<'a>(&'a Progress);
impl Drop for Connection<'_> {
    fn drop(&mut self) {
        self.0.connections.fetch_sub(1, Relaxed);
    }
}

async fn run(client: &Client, job: &Job, control: &Control) -> Result<bool> {
    let progress = &control.progress;
    let mut stop = control.cancel.clone();
    let plan = tokio::select! {
        biased;
        _=stop.wait_for(|v|*v)=>return Ok(false),
        resolved=resolve(client,job,&control.limiter)=>resolved?,
    };
    let clip = plan.clip;
    if let Ok(mut name) = progress.disposition.lock() {
        *name = Some(output_name(&job.source, clip.mp4)?);
    }
    job.check_space(progress, clip.known_length()).await?;
    let mut writer = output::Writer::open(&job.part, plan.identity, &clip, &mut stop).await?;
    progress.done.store(writer.bytes(), Relaxed);
    let items = &clip.items;
    let jobs = writer.next()..items.len();
    let mut requests = stream::iter(jobs)
        .map(|index| async move {
            let item = &items[index];
            progress.connections.fetch_add(1, Relaxed);
            let _connection = Connection(progress);
            let (_, bytes) = retry(
                client,
                item,
                BODY_LIMIT,
                &control.limiter,
                Some(progress),
                &job.network,
            )
            .await
            .with_context(|| format!("HLS 第 {} 段下载失败", index + 1))?;
            output::validate(&bytes.data, clip.mp4, index == 0)
                .with_context(|| format!("HLS 第 {} 段格式错误", index + 1))?;
            Ok::<_, anyhow::Error>(bytes)
        })
        .buffered((job.connections.max(1) as usize).min(job.network.hls_parallel.clamp(1, 8)));
    let outcome = loop {
        let item = tokio::select! {
            biased;
            _=stop.wait_for(|v|*v)=>break Ok(false),
            part=requests.next()=>part,
        };
        match item {
            None => break Ok(true),
            Some(Err(error)) => break Err(error),
            Some(Ok(mut bytes)) => {
                writer.append(&bytes.data).await?;
                bytes.pending = None;
            }
        }
    };
    drop(requests);
    if outcome? {
        ensure!(writer.next() == clip.items.len(), "HLS 分片不完整");
        progress.total.store(writer.bytes(), Relaxed);
        Ok(true)
    } else {
        Ok(false)
    }
}

pub(super) async fn download(client: Client, job: Job, control: Control) -> Result<bool> {
    let result = run(&client, &job, &control).await;
    control.progress.connections.store(0, Relaxed);
    match result {
        Err(e) if e.is::<output::Paused>() => Ok(false),
        result => result,
    }
}
