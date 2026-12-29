//! Clear HLS and DASH VOD. Fetch a bounded window concurrently, committing complete,
//! validated segments to a single staging file in playlist order.
mod dash;
pub(super) mod manifest;
mod mux;
mod output;
pub(super) mod plan;
#[cfg(test)]
mod tests;
mod tracks;

use super::{Control, Job, Network, Progress, limiter::Limiter, network, transfer};
use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream};
use manifest::{Clip, Playlist, Resource};
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use reqwest::{Client, StatusCode, Url, header};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};
use tokio::time::{sleep, timeout};

pub(super) const PLAYLIST_LIMIT: usize = 2 * 1024 * 1024;
const BODY_LIMIT: usize = 32 * 1024 * 1024;

pub(crate) fn matches(source: &str) -> bool {
    Url::parse(source).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && matches!(url.path().rsplit_once('.'), Some((_, ext)) if
                ext.eq_ignore_ascii_case("m3u8") || ext.eq_ignore_ascii_case("mpd"))
    })
}

pub(crate) fn is_dash(source: &str) -> bool {
    Url::parse(source).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.path().to_ascii_lowercase().ends_with(".mpd")
    })
}

pub(super) fn progress(part: &Path) -> u64 {
    output::Checkpoint::load(part).map_or(0, |saved| saved.bytes)
}

/// A client belongs to exactly one media job. Apply policy before following
/// each redirect, including redirects that would otherwise leave and re-enter
/// the trusted origin. Only legacy in-band HLS can use another public CDN.
struct Transport {
    http: Client,
    same_origin: Arc<AtomicBool>,
}

impl Transport {
    fn new(source: &str, net: &Network, preview: bool) -> Result<Self> {
        let same_origin = Arc::new(AtomicBool::new(is_dash(source)));
        let (remote, local) = network::clients_from(net, || {
            let strict = same_origin.clone();
            transfer::client_builder().redirect(reqwest::redirect::Policy::custom(move |step| {
                let allowed = step.previous().last().is_some_and(|previous| {
                    let url = step.url();
                    if strict.load(Relaxed) {
                        manifest::same_origin(previous, url).is_ok()
                    } else {
                        manifest::check_reference(previous, url).is_ok()
                    }
                });
                if !allowed
                    || step.previous().len() > 5
                    || (preview && !super::inspect::acceptable(step.url().as_str()))
                {
                    return step.error("不安全的媒体重定向");
                }
                step.follow()
            }))
        })
        .map_err(|_| anyhow::anyhow!("无法创建媒体连接，请检查代理设置"))?;
        let http = network::for_source(source, &remote, &local).clone();
        Ok(Self { http, same_origin })
    }
}

/// Include in-flight bytes in the speed samples, even at low transfer rates.
/// A canceled or failed request gives its credit back. A committed segment
/// leaves the count unchanged when its response buffer is released.
struct Body {
    data: Vec<u8>,
    pending: Option<Arc<Progress>>,
}

impl Body {
    /// Replace this response's in-flight credit with the committed byte count,
    /// without disturbing the other responses still in the window.
    fn commit(&mut self, written: usize) {
        if let Some(progress) = self.pending.take() {
            let received = self.data.len();
            if written > received {
                progress
                    .done
                    .fetch_add((written - received) as u64, Relaxed);
            } else if received > written {
                progress
                    .done
                    .fetch_sub((received - written) as u64, Relaxed);
            }
        }
    }
}

impl Drop for Body {
    fn drop(&mut self) {
        self.commit(0);
    }
}

fn require_range(reply: &reqwest::Response, start: u64, end: u64) -> Result<()> {
    let mut ranges = reply.headers().get_all(header::CONTENT_RANGE).iter();
    let raw = ranges.next().context("媒体分片缺少内容范围")?.to_str()?;
    let (span, total) = raw.split_once('/').context("媒体分片范围格式错误")?;
    ensure!(
        ranges.next().is_none()
            && span.eq_ignore_ascii_case(&format!("bytes {start}-{}", end - 1))
            && total.parse::<u64>().is_ok_and(|n| n >= end),
        "媒体分片范围不匹配"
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
        .map_err(|_| network::interrupted("等待媒体服务器响应超时"))?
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
        "不支持压缩的媒体响应"
    );
    let expected = match item.span {
        Some((start, end)) => {
            ensure!(
                status == StatusCode::PARTIAL_CONTENT,
                "服务器未返回所需的媒体分片范围（HTTP {status}）"
            );
            require_range(&response, start, end)?;
            ensure!(
                response.content_length().is_none_or(|n| n == end - start),
                "媒体分片长度不匹配"
            );
            Some(end - start)
        }
        None => {
            ensure!(
                status == StatusCode::OK && !response.headers().contains_key(header::CONTENT_RANGE),
                "未收到完整的媒体响应（HTTP {status}）"
            );
            response.content_length()
        }
    };
    ensure!(
        expected.is_none_or(|n| n <= limit as u64),
        "媒体清单或单片过大"
    );
    let mut body = Body {
        data: Vec::new(),
        pending: progress.cloned(),
    };
    while let Some(chunk) = timeout(idle, response.chunk())
        .await
        .map_err(|_| network::interrupted("等待媒体数据超时"))?
        .map_err(network::request_error)?
    {
        ensure!(chunk.len() <= limit - body.data.len(), "媒体清单或单片过大");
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
        "媒体清单或分片长度不符"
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

async fn receive(client: &Client, job: &Job, control: &Control, item: &Resource) -> Result<Body> {
    control.progress.connections.fetch_add(1, Relaxed);
    let _connection = Connection(&control.progress);
    let (_, body) = retry(
        client,
        item,
        BODY_LIMIT,
        &control.limiter,
        Some(&control.progress),
        &job.network,
    )
    .await?;
    Ok(body)
}

async fn run(transport: &Transport, job: &Job, control: &Control) -> Result<bool> {
    let client = &transport.http;
    let progress = &control.progress;
    let mut stop = control.cancel.clone();
    let plan = tokio::select! {
        biased;
        _=stop.wait_for(|v|*v)=>return Ok(false),
        resolved=plan::resolve(transport,job,&control.limiter)=>resolved?,
    };
    let mp4 = plan.clip.mp4;
    if let Ok(mut name) = progress.disposition.lock() {
        *name = Some(output_name(&job.source, mp4)?);
    }
    job.check_space(progress, plan.source_size()).await?;
    let items = tracks::frames(&plan);
    let timed = plan.audio.is_some() || plan.dash_video.is_some();
    let count = items.len() + usize::from(timed);
    let (mut writer, mut tracks) = if timed {
        // The output length can differ from the input byte ranges.
        if plan.audio.is_some() {
            progress.total.store(0, Relaxed);
        }
        let (identity, mut mux, header) = tokio::select! {
            biased;
            _=stop.wait_for(|v|*v)=>return Ok(false),
            result=tracks::prepare(client, job, control, &plan)=>result?,
        };
        let mut writer = output::Writer::open(&job.part, identity, count, true, &mut stop).await?;
        if writer.next() == 0 {
            writer.append(&header, Some(mux.ends())).await?;
        } else {
            mux.restore(writer.ends().context("媒体断点缺少时间戳")?);
        }
        (writer, Some(mux))
    } else {
        (
            output::Writer::open(&job.part, plan.identity, count, false, &mut stop).await?,
            None,
        )
    };
    progress.done.store(writer.bytes(), Relaxed);
    let next = writer.next() - usize::from(timed);
    let items = &items;
    let mut requests = stream::iter(next..items.len())
        .map(|index| async move {
            let bytes = receive(client, job, control, items[index].resource)
                .await
                .with_context(|| format!("媒体第 {} 段下载失败", index + 1))?;
            if !timed {
                output::validate(&bytes.data, mp4, index == 0)
                    .with_context(|| format!("媒体第 {} 段格式错误", index + 1))?;
            }
            Ok::<_, anyhow::Error>((index, bytes))
        })
        .buffered((job.connections.max(1) as usize).min(job.network.hls_parallel.clamp(1, 8)));
    loop {
        let item = tokio::select! {
            biased;
            _=stop.wait_for(|v|*v)=>return Ok(false),
            part=requests.next()=>part,
        };
        let Some((index, mut bytes)) = item.transpose()? else {
            break;
        };
        if let Some(mux) = &mut tracks {
            let frame = mux
                .fragment(items[index].video, u32::try_from(index + 1)?, &bytes.data)
                .with_context(|| format!("媒体第 {} 段校验失败", index + 1))?;
            if index + 1 == items.len() {
                mux.finish()?;
            }
            writer.append(&frame, Some(mux.ends())).await?;
            bytes.commit(frame.len());
        } else {
            writer.append(&bytes.data, None).await?;
            bytes.commit(bytes.data.len());
        }
    }
    ensure!(writer.next() == count, "媒体分片不完整");
    if let Some(mux) = tracks {
        // Includes the case of a fully checkpointed file awaiting publication.
        mux.finish()?;
    }
    progress.total.store(writer.bytes(), Relaxed);
    Ok(true)
}

pub(super) async fn download(job: Job, control: Control) -> Result<bool> {
    let transport = Transport::new(&job.source, &job.network, false)?;
    let result = run(&transport, &job, &control).await;
    control.progress.connections.store(0, Relaxed);
    match result {
        Err(e) if e.is::<output::Paused>() => Ok(false),
        result => result,
    }
}
