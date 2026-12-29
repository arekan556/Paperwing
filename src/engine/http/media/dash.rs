//! Bounded, static, single-period DASH for clear fragmented MP4.
use super::{
    PLAYLIST_LIMIT,
    manifest::{self, Clip, MAX_VARIANTS},
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::Url;
use std::{cmp::Reverse, sync::Arc};

mod segments;
mod timing;

type Node<'a> = roxmltree::Node<'a, 'a>;

fn children<'a>(node: Node<'a>, name: &'static str) -> impl Iterator<Item = Node<'a>> {
    node.children().filter(move |n| {
        n.is_element()
            && n.tag_name().name() == name
            && n.tag_name().namespace() == node.tag_name().namespace()
    })
}

fn child<'a>(node: Node<'a>, name: &'static str) -> Result<Option<Node<'a>>> {
    let mut found = children(node, name);
    let first = found.next();
    ensure!(found.next().is_none(), "不支持重复的 DASH {name}");
    Ok(first)
}

fn attr<'a>(levels: &[Node<'a>], name: &str) -> Option<&'a str> {
    levels.iter().rev().find_map(|node| node.attribute(name))
}

fn number(value: &str) -> Result<u64> {
    ensure!(value.bytes().all(|b| b.is_ascii_digit()), "DASH 数值无效");
    value.parse().context("DASH 数值无效或溢出")
}

fn base_url(base: &Url, node: Node<'_>) -> Result<Url> {
    let Some(value) = child(node, "BaseURL")? else {
        return Ok(base.clone());
    };
    ensure!(value.children().count() == 1, "DASH BaseURL 无效");
    let url = manifest::resolve(base, value.text().context("DASH 缺少地址")?.trim())?;
    manifest::same_origin(base, &url)?;
    Ok(url)
}

pub(in crate::engine::http) struct Variant {
    pub clip: Arc<Clip>,
    pub video: bool,
    pub audio: Option<Arc<Clip>>,
    pub resolution: Option<(u32, u32)>,
    pub bandwidth: u64,
    pub language: Option<String>,
    pub subtitles: bool,
}

struct Track {
    clip: Arc<Clip>,
    resolution: Option<(u32, u32)>,
    bandwidth: u64,
    language: Option<String>,
    main: bool,
}

#[derive(Default)]
struct Tracks {
    video: Vec<Track>,
    audio: Vec<Track>,
    declared_video: bool,
    declared_audio: bool,
    subtitles: bool,
}

impl Tracks {
    /// Keep the same audio resources shared across quality choices. A missing
    /// supported audio representation must never silently produce silent video.
    fn variants(mut self) -> Result<Vec<Variant>> {
        ensure!(
            !self.declared_video || !self.video.is_empty(),
            "DASH 缺少可用的 H.264 视频轨"
        );
        ensure!(
            !self.declared_audio || !self.audio.is_empty(),
            "DASH 缺少可用的 AAC-LC 音轨"
        );
        self.video.sort_by_key(|v| Reverse(v.bandwidth));
        self.audio.sort_by_key(|a| (!a.main, Reverse(a.bandwidth)));
        let video = !self.video.is_empty();
        let (primary, extra) = if video {
            (self.video, self.audio)
        } else {
            (self.audio, Vec::new())
        };
        ensure!(!primary.is_empty(), "DASH 没有可用的 fMP4 音视频轨");
        ensure!(
            primary.len() * extra.len().max(1) <= MAX_VARIANTS,
            "DASH 音视频组合过多"
        );
        let mut variants = Vec::new();
        for track in primary {
            for i in 0..extra.len().max(1) {
                let audio = extra.get(i);
                variants.push(Variant {
                    clip: track.clip.clone(),
                    video,
                    audio: audio.map(|a| a.clip.clone()),
                    resolution: track.resolution,
                    bandwidth: track
                        .bandwidth
                        .checked_add(audio.map_or(0, |a| a.bandwidth))
                        .context("DASH 码率溢出")?,
                    language: audio.unwrap_or(&track).language.clone(),
                    subtitles: self.subtitles,
                });
            }
        }
        Ok(variants)
    }

    fn supported(&mut self, levels: &[Node<'_>]) -> Result<Option<bool>> {
        let mime = attr(levels, "mimeType").unwrap_or("");
        let kind =
            attr(levels, "contentType").unwrap_or_else(|| mime.split('/').next().unwrap_or(""));
        let codec = attr(levels, "codecs");
        if kind == "text"
            || mime == "application/ttml+xml"
            || codec.is_some_and(manifest::subtitle_codec)
        {
            self.subtitles = true;
            return Ok(None);
        }
        let video = match kind {
            "video" => {
                self.declared_video = true;
                true
            }
            "audio" => {
                self.declared_audio = true;
                false
            }
            "image" | "application" | "metadata" => return Ok(None),
            _ => bail!("无法识别 DASH 轨道类型"),
        };
        let expected = if video { "video/mp4" } else { "audio/mp4" };
        if (!mime.is_empty() && mime != expected && mime != "application/mp4")
            || codec.is_some_and(|c| !manifest::supported_codec(c, video))
        {
            return Ok(None);
        }
        Ok(Some(video))
    }
}

fn validate(root: Node<'_>) -> Result<()> {
    ensure!(
        root.tag_name().name() == "MPD"
            && matches!(
                root.tag_name().namespace(),
                None | Some("urn:mpeg:dash:schema:mpd:2011")
            ),
        "不是有效的 DASH 清单"
    );
    ensure!(
        root.attribute("type").unwrap_or("static") == "static"
            && !root.has_attribute("minimumUpdatePeriod")
            && !root.has_attribute("timeShiftBufferDepth"),
        "仅支持静态 DASH 点播清单"
    );
    for node in root.descendants().filter(Node::is_element) {
        ensure!(node.ancestors().take(33).count() < 33, "DASH XML 嵌套过深");
        match node.tag_name().name() {
            "ContentProtection" | "pssh" | "pro" | "Laurl" | "License" | "ContentEncKey" => {
                bail!("不支持加密或受保护的 DASH 内容")
            }
            "SegmentBase" | "Preselection" | "SubRepresentation" | "ContentSteering" => {
                bail!("DASH 清单使用不支持的分片或轨道结构")
            }
            _ => (),
        }
        for a in node.attributes() {
            ensure!(
                !matches!(
                    a.name(),
                    "href" | "default_KID" | "availabilityTimeOffset" | "availabilityTimeComplete"
                ) && !(a.name() == "base" && a.namespace().is_some()),
                "DASH 包含外部引用、加密或直播标记"
            );
        }
    }
    Ok(())
}

pub(in crate::engine::http) fn parse(url: &Url, bytes: &[u8]) -> Result<Vec<Variant>> {
    ensure!(bytes.len() <= PLAYLIST_LIMIT, "DASH 清单过大");
    manifest::same_origin(url, url)?;
    let xml = std::str::from_utf8(bytes)
        .context("DASH 清单不是 UTF-8 编码")?
        .trim_start_matches('\u{feff}');
    // Also bound work performed before the DOM's node limit applies.
    ensure!(
        xml.split('<').all(|part| part.len() <= 32 * 1024
            && part
                .split('>')
                .next()
                .unwrap_or_default()
                .matches('=')
                .take(129)
                .count()
                <= 128)
            && xml.matches("xmlns").take(129).count() <= 128,
        "DASH XML 字段过大或命名空间过多"
    );
    let doc = roxmltree::Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 100_000,
        },
    )
    .map_err(|_| anyhow::anyhow!("DASH XML 无效或包含不安全的声明"))?;
    let root = doc.root_element();
    validate(root)?;
    let period = child(root, "Period")?.context("DASH 缺少点播时段")?;
    let length = timing::period_length(root, period)?;
    let base = base_url(&base_url(url, root)?, period)?;
    let mut tracks = Tracks::default();
    let mut budget = segments::Budget::default();
    let mut count = 0;
    for group in children(period, "AdaptationSet") {
        let group_base = base_url(&base, group)?;
        let main = children(group, "Role").any(|r| r.attribute("value") == Some("main"));
        let mut representations = children(group, "Representation").peekable();
        ensure!(representations.peek().is_some(), "DASH 轨道缺少码流");
        for rep in representations {
            count += 1;
            ensure!(count <= MAX_VARIANTS, "DASH 码流过多");
            let levels = [period, group, rep];
            let Some(video) = tracks.supported(&levels)? else {
                continue;
            };
            let bandwidth = number(rep.attribute("bandwidth").context("DASH 缺少码率")?)?;
            ensure!(bandwidth > 0, "DASH 码率无效");
            let resolution = attr(&levels, "width")
                .zip(attr(&levels, "height"))
                .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                .filter(|&(w, h)| video && w > 0 && h > 0);
            let language = attr(&levels, "lang")
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 64
                        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
                .map(str::to_owned);
            let base = base_url(&group_base, rep)?;
            let clip = budget.expand(&base, &levels, length, bandwidth, rep.attribute("id"))?;
            let track = Track {
                clip: Arc::new(clip),
                resolution,
                bandwidth,
                language,
                main,
            };
            if video {
                tracks.video.push(track)
            } else {
                tracks.audio.push(track)
            }
        }
    }
    tracks.variants()
}

#[cfg(test)]
mod tests;
