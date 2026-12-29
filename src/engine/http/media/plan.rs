//! One resolver for inspection and transfer. A menu choice names an entry in
//! the original manifest. Never treat the choice as a network URL.
use super::{
    Clip, Job, Limiter, Network, PLAYLIST_LIMIT, Playlist, Resource, Transport, dash, fetch,
    is_dash, manifest, retry,
};
use crate::engine::http::inspect::{Stream, acceptable, track_description};
use anyhow::{Context, Result, bail, ensure};
use reqwest::Url;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, atomic::Ordering::Relaxed},
    time::Duration,
};

pub(in crate::engine::http) struct Plan {
    pub identity: [u8; 32],
    pub clip: Arc<Clip>,
    pub audio: Option<Arc<Clip>>,
    /// None for HLS, which can carry either one or several in-band tracks.
    pub dash_video: Option<bool>,
    pub host: String,
}

impl Plan {
    pub(in crate::engine::http) fn segments(&self) -> usize {
        self.clip.items.len() - usize::from(self.clip.mp4)
            + self.audio.as_ref().map_or(0, |a| a.items.len() - 1)
    }

    pub(in crate::engine::http) fn source_size(&self) -> Option<u64> {
        let first = self.clip.known_length()?;
        match &self.audio {
            Some(a) => first.checked_add(a.known_length()?),
            None => Some(first),
        }
    }
}

pub(in crate::engine::http) enum Scan {
    Options(Vec<Stream>),
    Ready(Plan),
}

struct Reader<'a> {
    transport: &'a Transport,
    limiter: &'a Limiter,
    net: &'a Network,
    preview: bool,
}

fn public_clip(clip: &Clip) -> bool {
    clip.items.iter().all(|part| acceptable(part.url.as_str()))
}

fn public_variant(variant: &manifest::Variant) -> bool {
    acceptable(variant.url.as_str())
        && variant
            .audio
            .as_ref()
            .is_none_or(|a| acceptable(a.as_str()))
}

impl Reader<'_> {
    async fn load(&self, url: Url, hash: &mut Sha256) -> Result<(Url, Vec<u8>)> {
        let resource = Resource { url, span: None };
        let (effective, mut body) = if self.preview {
            ensure!(
                acceptable(resource.url.as_str()),
                "清单含非公开地址或敏感参数，已停止预览"
            );
            fetch(
                &self.transport.http,
                &resource,
                PLAYLIST_LIMIT,
                self.limiter,
                None,
                Duration::from_secs(self.net.idle_timeout_s),
            )
            .await?
        } else {
            retry(
                &self.transport.http,
                &resource,
                PLAYLIST_LIMIT,
                self.limiter,
                None,
                self.net,
            )
            .await?
        };
        // Preserve the existing HLS prefix identity, extending it with the
        // audio playlist as well when the selected rendition needs one.
        hash.update([0]);
        hash.update(effective.as_str());
        hash.update([0]);
        hash.update(Sha256::digest(&body.data));
        Ok((effective, std::mem::take(&mut body.data)))
    }

    async fn scan(&self, source: &Url) -> Result<Scan> {
        if let Some(fragment) = source.fragment().filter(|f| f.starts_with("pf-v1=")) {
            ensure!(
                crate::model::valid_variant_fragment(fragment),
                "媒体选项无效，请重新选择清晰度"
            );
        }
        let mut address = source.clone();
        address.set_fragment(None);
        if is_dash(source.as_str()) {
            manifest::same_origin(&address, &address)?;
        } else {
            manifest::check_reference(&address, &address)?;
        }
        let mut hash = Sha256::new().chain_update(source.as_str());
        let (mut url, mut bytes) = self.load(address, &mut hash).await?;
        let selected = manifest::selection(source, &bytes)?;
        let mut dash_video = None;
        let (clip, audio) = if is_dash(source.as_str()) {
            let options = dash::parse(&url, &bytes)?;
            if self.preview && selected.is_none() {
                return dash_options(source, &bytes, options);
            }
            let stream = options
                .into_iter()
                .nth(selected.unwrap_or(0))
                .context("DASH 清晰度或音轨不可用")?;
            dash_video = Some(stream.video);
            (stream.clip, stream.audio)
        } else {
            let mut external_audio = None;
            let mut depth = 0;
            let clip = loop {
                match manifest::parse(&url, &bytes)? {
                    Playlist::Master(streams) => {
                        if self.preview && selected.is_none() {
                            return hls_options(source, &bytes, streams);
                        }
                        ensure!(
                            depth == 0 || selected.is_none(),
                            "所选码流还有多级清单，请选择其他清晰度"
                        );
                        ensure!(depth < 3, "HLS 清单嵌套过深或循环引用");
                        let stream = streams
                            .into_iter()
                            .nth(selected.unwrap_or(0))
                            .context("HLS 清晰度或音轨不可用")?;
                        ensure!(
                            !self.preview || public_variant(&stream),
                            "清单含非公开地址或敏感参数，已停止预览"
                        );
                        if let Some(audio) = stream.audio {
                            self.transport.same_origin.store(true, Relaxed);
                            ensure!(
                                external_audio.replace(audio).is_none(),
                                "HLS 存在多级独立音轨"
                            );
                        }
                        if external_audio.is_some() {
                            manifest::same_origin(&url, &stream.url)?;
                        }
                        (url, bytes) = self.load(stream.url, &mut hash).await?;
                        depth += 1;
                    }
                    Playlist::Media(clip) => {
                        ensure!(depth > 0 || selected.is_none(), "HLS 清单不包含所选码流");
                        break Arc::new(clip);
                    }
                }
            };
            let audio = if let Some(audio) = external_audio {
                ensure!(clip.mp4, "分离音视频只支持 fMP4，请选择其他清晰度");
                for part in &clip.items {
                    manifest::same_origin(&url, &part.url)?;
                }
                manifest::same_origin(&url, &audio)?;
                let (audio_url, data) = self
                    .load(audio, &mut hash)
                    .await
                    .context("无法读取独立音轨清单")?;
                let Playlist::Media(track) = manifest::parse(&audio_url, &data)? else {
                    bail!("独立音轨必须为完整的 HLS 点播清单");
                };
                ensure!(track.mp4, "独立音轨不是 fMP4，无法合并");
                for part in &track.items {
                    manifest::same_origin(&audio_url, &part.url)?;
                }
                Some(Arc::new(track))
            } else {
                None
            };
            (clip, audio)
        };
        ensure!(
            !self.preview || (public_clip(&clip) && audio.as_deref().is_none_or(public_clip)),
            "分片清单含非公开地址或敏感参数，已停止预览"
        );
        Ok(Scan::Ready(Plan {
            identity: hash.finalize().into(),
            clip,
            audio,
            dash_video,
            host: url.host_str().unwrap_or_default().to_owned(),
        }))
    }
}

fn hls_options(source: &Url, data: &[u8], variants: Vec<manifest::Variant>) -> Result<Scan> {
    let select = manifest::selector(source, data);
    let streams = variants
        .into_iter()
        .enumerate()
        .filter(|(_, s)| public_variant(s))
        .map(|(index, s)| Stream {
            source: select(index),
            resolution: s.resolution,
            bitrate: s.bandwidth,
            audio: if s.audio.is_some() {
                "合并音轨"
            } else {
                track_description(&s)
            },
            language: s.language,
            subtitles: s.subtitles,
        })
        .collect::<Vec<_>>();
    ensure!(!streams.is_empty(), "没有可用的公开 HLS 码流");
    Ok(Scan::Options(streams))
}

fn dash_options(source: &Url, data: &[u8], variants: Vec<dash::Variant>) -> Result<Scan> {
    // Each representation may be shared by many video/language combinations.
    let select = manifest::selector(source, data);
    let mut checked = HashMap::new();
    let mut available = |clip: &Arc<Clip>| {
        *checked
            .entry(Arc::as_ptr(clip))
            .or_insert_with(|| public_clip(clip))
    };
    let mut streams = Vec::new();
    for (index, s) in variants.iter().enumerate() {
        if !available(&s.clip) || s.audio.as_ref().is_some_and(|a| !available(a)) {
            continue;
        }
        streams.push(Stream {
            source: select(index),
            resolution: s.resolution,
            bitrate: s.bandwidth,
            audio: if !s.video {
                "音频"
            } else if s.audio.is_some() {
                "合并音轨"
            } else {
                "可能无声"
            },
            language: s.language.clone(),
            subtitles: s.subtitles,
        });
    }
    ensure!(!streams.is_empty(), "没有可用的公开 DASH 码流");
    Ok(Scan::Options(streams))
}

pub(in crate::engine::http) async fn preview(source: &Url, net: &Network) -> Result<Scan> {
    let transport = Transport::new(source.as_str(), net, true)?;
    Reader {
        transport: &transport,
        net,
        limiter: &Limiter::new(0),
        preview: true,
    }
    .scan(source)
    .await
}

pub(super) async fn resolve(transport: &Transport, job: &Job, limiter: &Limiter) -> Result<Plan> {
    let source = Url::parse(&job.source)?;
    let reader = Reader {
        transport,
        net: &job.network,
        limiter,
        preview: false,
    };
    let Scan::Ready(plan) = reader.scan(&source).await? else {
        bail!("未选择可用的媒体码流");
    };
    Ok(plan)
}
