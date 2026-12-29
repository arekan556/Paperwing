use super::{BODY_LIMIT, PLAYLIST_LIMIT};
use anyhow::{Context, Result, bail, ensure};
use reqwest::Url;
use sha2::{Digest, Sha256};
use std::{cmp::Reverse, collections::HashMap, net::IpAddr};

pub(super) const MAX_ITEMS: usize = 32768;
pub(super) const MAX_VARIANTS: usize = 256;
pub(super) const MAX_URL: usize = 8192;
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::engine::http) struct Resource {
    pub url: Url,
    /// End exclusive.
    pub span: Option<(u64, u64)>,
}

#[derive(Clone)]
pub(in crate::engine::http) struct Clip {
    pub items: Vec<Resource>,
    pub mp4: bool,
    /// Decode order hint per media segment, without the init item. Empty when unknown.
    pub starts_us: Vec<u64>,
}
impl Clip {
    pub(in crate::engine::http) fn known_length(&self) -> Option<u64> {
        self.items.iter().try_fold(0u64, |sum, item| {
            let (start, end) = item.span?;
            sum.checked_add(end - start)
        })
    }
}
#[derive(Clone)]
pub(in crate::engine::http) struct Variant {
    pub url: Url,
    pub bandwidth: u64,
    pub resolution: Option<(u32, u32)>,
    pub codecs: Option<String>,
    pub audio: Option<Url>,
    pub language: Option<String>,
    pub subtitles: bool,
}

/// A variant index only has meaning within one exact manifest. It must not
/// silently switch quality, language or source when a queued job is resumed.
pub(in crate::engine::http) fn select(url: &Url, bytes: &[u8], index: usize) -> String {
    selector(url, bytes)(index)
}

pub(in crate::engine::http) fn selector(
    url: &Url,
    bytes: &[u8],
) -> impl Fn(usize) -> String + use<> {
    let mut source = url.clone();
    source.set_fragment(None);
    let hash = Sha256::new()
        .chain_update(source.as_str())
        .chain_update([0])
        .chain_update(bytes)
        .finalize();
    let digest = format!("{hash:x}");
    move |index| format!("{source}#pf-v1={index}-{digest}")
}

pub(in crate::engine::http) fn selection(url: &Url, bytes: &[u8]) -> Result<Option<usize>> {
    let Some(raw) = url.fragment().and_then(|f| f.strip_prefix("pf-v1=")) else {
        return Ok(None);
    };
    let (index, _) = raw.split_once('-').context("媒体选项无效")?;
    let index = usize::from(index.parse::<u8>().context("媒体选项无效")?);
    ensure!(
        url.as_str() == select(url, bytes, index),
        "媒体清单或链接已变更，请重新选择清晰度和音轨"
    );
    Ok(Some(index))
}

pub(in crate::engine::http) enum Playlist {
    Master(Vec<Variant>),
    Media(Clip),
}

fn private_target(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']).trim_end_matches('.');
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(v)) => {
            v.is_loopback()
                || v.is_private()
                || v.is_link_local()
                || v.is_unspecified()
                || v.is_broadcast()
                || v.is_multicast()
        }
        Ok(IpAddr::V6(v)) => {
            v.is_loopback()
                || v.is_unique_local()
                || v.is_unicast_link_local()
                || v.is_unspecified()
                || v.is_multicast()
                || v.to_ipv4()
                    .is_some_and(|ip| private_target(&ip.to_string()))
        }
        _ => !host.contains('.'),
    }
}

pub(super) fn check_reference(base: &Url, url: &Url) -> Result<()> {
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.as_str().len() <= MAX_URL
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && !percent_encoding::percent_decode_str(url.as_str())
                .any(|b| b.is_ascii_control() || b == b'\\')
            && !(base.scheme() == "https" && url.scheme() == "http"),
        "不安全的媒体地址"
    );
    if base.origin() != url.origin() {
        ensure!(
            !private_target(url.host_str().unwrap_or_default())
                && crate::bridge::allowed_link(url.as_str(), false),
            "禁止媒体清单跨站访问非公开地址"
        );
    }
    Ok(())
}

pub(super) fn resolve(base: &Url, value: &str) -> Result<Url> {
    ensure!(
        !value.is_empty()
            && value.len() <= MAX_URL
            && !value.contains(['\\', '#'])
            && !value.contains("{$")
            && !value.chars().any(|c| c.is_control() || c.is_whitespace()),
        "媒体地址无效"
    );
    let url = base.join(value).context("媒体地址无效")?;
    check_reference(base, &url)?;
    Ok(url)
}

/// Restrict new multi-track and DASH references to the explicitly supplied
/// origin. A loopback source can only refer back to its own local server.
pub(super) fn same_origin(base: &Url, url: &Url) -> Result<()> {
    check_reference(base, url)?;
    let local = url.query().is_none()
        && url
            .host_str()
            .and_then(|h| h.trim_matches(['[', ']']).parse::<IpAddr>().ok())
            .is_some_and(|ip| ip.is_loopback());
    ensure!(
        base.origin() == url.origin()
            && (local || crate::bridge::allowed_link(url.as_str(), false)),
        "分轨媒体只支持同源且不含敏感参数的公开地址"
    );
    Ok(())
}

pub(super) fn supported_codec(codec: &str, video: bool) -> bool {
    let codec = codec.trim().to_ascii_lowercase();
    if video {
        codec == "avc1" || codec.starts_with("avc1.")
    } else {
        matches!(codec.as_str(), "mp4a" | "mp4a.40.2")
    }
}

pub(super) fn subtitle_codec(codec: &str) -> bool {
    let name = codec.trim().split('.').next().unwrap_or_default();
    name.eq_ignore_ascii_case("stpp") || name.eq_ignore_ascii_case("wvtt")
}

struct Audio {
    url: Option<Url>,
    language: Option<String>,
    name: Option<String>,
    default: bool,
}

impl Audio {
    fn label(&self, tracks: &[Audio]) -> Option<String> {
        let Some(language) = &self.language else {
            return self.name.clone();
        };
        if let Some(name) = &self.name
            && name != language
            && tracks
                .iter()
                .filter(|t| t.language == self.language)
                .count()
                > 1
        {
            return Some(format!("{language} · {name}"));
        }
        Some(language.clone())
    }
}

fn variants(
    base: &Url,
    entries: Vec<(Option<&str>, bool, Variant)>,
    mut groups: HashMap<&str, Vec<Audio>>,
) -> Result<Playlist> {
    let mut streams = Vec::new();
    for tracks in groups.values_mut() {
        tracks.sort_by_key(|track| !track.default);
    }
    for (group, external_video, stream) in entries {
        if external_video {
            continue;
        }
        let Some(group) = group else {
            ensure!(streams.len() < MAX_VARIANTS, "HLS 码流过多");
            streams.push(stream);
            continue;
        };
        let Some(tracks) = groups.get(group) else {
            continue;
        };
        let supported = stream.codecs.as_deref().is_none_or(|codecs| {
            codecs.split(',').all(|c| {
                supported_codec(c, true)
                    || supported_codec(c, false)
                    || (stream.subtitles && subtitle_codec(c))
            })
        });
        if tracks.iter().any(|t| t.url.is_some()) {
            same_origin(base, &stream.url)?;
        }
        for track in tracks {
            if let Some(url) = &track.url {
                ensure!(url != &stream.url, "HLS 音视频引用了同一清单");
                if !supported {
                    continue;
                }
            }
            ensure!(streams.len() < MAX_VARIANTS, "HLS 音视频组合过多");
            streams.push(Variant {
                audio: track.url.clone(),
                language: track.label(tracks),
                ..stream.clone()
            });
        }
    }
    ensure!(
        !streams.is_empty(),
        "HLS 缺少可用音轨或视频，分轨仅支持 H.264 和 AAC-LC 的 fMP4"
    );
    streams.sort_by_key(|s| Reverse(s.bandwidth));
    Ok(Playlist::Master(streams))
}

/// Commas inside a quoted CODECS, GROUP-ID or URI are not field separators.
fn attrs(mut source: &str) -> Result<HashMap<&str, &str>> {
    let mut fields = HashMap::new();
    loop {
        let (key, rest) = source.split_once('=').context("HLS 属性无效")?;
        let key = key.trim();
        ensure!(
            !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "HLS 属性名无效"
        );
        let (value, tail) = if let Some(rest) = rest.trim_start().strip_prefix('"') {
            let (value, tail) = rest.split_once('"').context("HLS 引号未闭合")?;
            (value, tail.trim_start())
        } else {
            let (value, tail) = rest.split_at(rest.find(',').unwrap_or(rest.len()));
            (value.trim(), tail)
        };
        ensure!(
            !value.is_empty() && fields.insert(key, value).is_none(),
            "HLS 属性为空或重复"
        );
        if tail.is_empty() {
            break;
        }
        source = tail.strip_prefix(',').context("HLS 属性格式错误")?;
    }
    Ok(fields)
}

fn span(raw: &str, url: &Url, prev: Option<&Resource>) -> Result<(u64, u64)> {
    let (length, start) = match raw.split_once('@') {
        Some((n, at)) => (n, at.parse::<u64>().context("HLS 起始位置无效")?),
        None => (
            raw,
            prev.filter(|p| &p.url == url)
                .and_then(|p| p.span)
                .context("HLS 缺少分片偏移量")?
                .1,
        ),
    };
    let n = length.parse::<u64>().context("HLS 长度无效")?;
    ensure!(n > 0 && n <= BODY_LIMIT as u64, "HLS 分片过大或为空");
    Ok((start, start.checked_add(n).context("HLS 范围溢出")?))
}

pub(in crate::engine::http) fn parse(url: &Url, bytes: &[u8]) -> Result<Playlist> {
    ensure!(bytes.len() <= PLAYLIST_LIMIT, "HLS 清单过大");
    check_reference(url, url)?;
    let data = std::str::from_utf8(bytes)
        .context("HLS 清单不是 UTF-8 编码")?
        .trim_start_matches('\u{feff}');
    let mut lines = data.lines().map(str::trim).filter(|l| !l.is_empty());
    ensure!(lines.next() == Some("#EXTM3U"), "不是有效的 HLS 清单");
    let mut entries = Vec::new();
    let mut groups: HashMap<&str, Vec<Audio>> = HashMap::new();
    let mut audio_count = 0;
    let mut has_groups = false;
    let mut starts_us = Vec::new();
    let mut elapsed_us = 0u64;
    let mut url_bytes = 0;
    let mut variant = None;
    let mut items = vec![];
    let mut segment = false;
    let mut pending_range = None;
    let mut mp4 = false;
    let mut ended = false;
    for line in lines {
        ensure!(line.len() <= 16 * 1024, "HLS 清单行过长");
        let (tag, value) = line.split_once(':').unwrap_or((line, ""));
        match tag {
            "#EXT-X-KEY" => {
                let fields = attrs(value)?;
                ensure!(
                    fields.len() == 1 && fields.get("METHOD") == Some(&"NONE"),
                    "不支持加密的 HLS，请使用公开的未加密点播源"
                );
            }
            "#EXT-X-SESSION-KEY" => bail!("不支持受保护的 HLS 内容"),
            "#EXT-X-PART"
            | "#EXT-X-PRELOAD-HINT"
            | "#EXT-X-SKIP"
            | "#EXT-X-GAP"
            | "#EXT-X-I-FRAMES-ONLY"
            | "#EXT-X-DEFINE"
            | "#EXT-X-DISCONTINUITY" => bail!("HLS 含不支持的直播、缺片或不连续片段"),
            "#EXT-X-MEDIA" => {
                has_groups = true;
                let fields = attrs(value)?;
                if fields.get("TYPE") == Some(&"AUDIO") {
                    let group = *fields.get("GROUP-ID").context("HLS 音轨缺少分组")?;
                    audio_count += 1;
                    ensure!(audio_count <= MAX_VARIANTS, "HLS 音轨过多");
                    let audio = fields
                        .get("URI")
                        .map(|value| resolve(url, value))
                        .transpose()?;
                    if let Some(audio) = &audio {
                        same_origin(url, audio)?;
                    }
                    let tracks = groups.entry(group).or_default();
                    let default = fields.get("DEFAULT") == Some(&"YES");
                    ensure!(
                        !default || !tracks.iter().any(|a| a.default),
                        "HLS 默认音轨重复"
                    );
                    let label = |field: &str| {
                        fields
                            .get(field)
                            .filter(|s| s.len() <= 64 && !s.chars().any(char::is_control))
                            .map(|s| (*s).to_owned())
                    };
                    tracks.push(Audio {
                        url: audio,
                        language: label("LANGUAGE"),
                        name: label("NAME"),
                        default,
                    });
                }
            }
            "#EXT-X-STREAM-INF" => {
                ensure!(
                    variant.is_none() && !segment && items.is_empty(),
                    "HLS 码流列表错误"
                );
                let fields = attrs(value)?;
                let bandwidth = fields
                    .get("BANDWIDTH")
                    .and_then(|v| v.parse::<u64>().ok())
                    .filter(|n| *n > 0)
                    .context("HLS 码率无效")?;
                // Resolution and codecs are optional. Never rely on these
                // descriptive attributes for authorising or resolving a URL.
                let resolution = fields
                    .get("RESOLUTION")
                    .and_then(|v| {
                        let (w, h) = v.split_once(['x', 'X'])?;
                        Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))
                    })
                    .filter(|&(w, h)| w > 0 && h > 0);
                variant = Some((
                    bandwidth,
                    fields.get("AUDIO").copied(),
                    fields.contains_key("VIDEO"),
                    resolution,
                    fields.get("CODECS").copied(),
                    fields.contains_key("SUBTITLES"),
                ));
            }
            "#EXT-X-MAP" => {
                ensure!(!ended, "HLS 结束标记后存在分片");
                let fields = attrs(value)?;
                let url = resolve(url, fields.get("URI").context("HLS 初始化片缺少地址")?)?;
                let span = fields
                    .get("BYTERANGE")
                    .map(|raw| span(raw, &url, None))
                    .transpose()?;
                let map = Resource { url, span };
                if !items.is_empty() {
                    ensure!(
                        mp4 && items.first() == Some(&map),
                        "不支持中途切换 HLS 初始化片"
                    );
                } else {
                    items.push(map);
                    mp4 = true;
                }
            }
            "#EXT-X-BYTERANGE" => {
                ensure!(
                    segment && pending_range.replace(value).is_none(),
                    "HLS 分片范围位置错误"
                );
            }
            "#EXTINF" => {
                ensure!(
                    !ended && !segment && variant.is_none() && entries.is_empty(),
                    "HLS 分片清单不完整"
                );
                let seconds = value
                    .split(',')
                    .next()
                    .unwrap_or_default()
                    .parse::<f64>()
                    .context("HLS 时长无效")?;
                let micros = (seconds * 1_000_000.).round();
                ensure!(micros >= 1. && micros < u64::MAX as f64, "HLS 时长无效");
                starts_us.push(elapsed_us);
                elapsed_us = elapsed_us
                    .checked_add(micros as u64)
                    .context("HLS 时长溢出")?;
                segment = true;
            }
            "#EXT-X-ENDLIST" => {
                ensure!(!ended && !segment, "HLS 结束标记错误");
                ended = true;
            }
            "#EXTM3U" => bail!("HLS 标记重复"),
            _ if line.starts_with('#') => (),
            _ => {
                let next = resolve(url, line)?;
                url_bytes += next.as_str().len();
                ensure!(url_bytes <= 32 * 1024 * 1024, "HLS 分片地址总长度过大");
                if let Some((bandwidth, audio, external_video, resolution, codecs, subtitles)) =
                    variant.take()
                {
                    ensure!(entries.len() < MAX_VARIANTS, "HLS 码流过多");
                    entries.push((
                        audio,
                        external_video,
                        Variant {
                            url: next,
                            bandwidth,
                            resolution,
                            codecs: codecs.map(str::to_owned),
                            audio: None,
                            language: None,
                            subtitles,
                        },
                    ));
                } else {
                    ensure!(!ended && segment, "HLS 地址缺少分片信息");
                    ensure!(items.len() < MAX_ITEMS, "HLS 分片过多");
                    let span = pending_range
                        .take()
                        .map(|s| span(s, &next, items.last()))
                        .transpose()?;
                    items.push(Resource { url: next, span });
                    segment = false;
                }
            }
        }
    }
    ensure!(
        variant.is_none() && !segment && pending_range.is_none(),
        "HLS 清单不完整"
    );
    if !entries.is_empty() {
        ensure!(items.is_empty() && !ended, "HLS 主清单与分片清单混用");
        variants(url, entries, groups)
    } else {
        ensure!(!has_groups, "HLS 主清单与分片清单混用");
        ensure!(ended, "仅支持完整的 HLS 点播清单，暂不支持直播");
        ensure!(items.len() > usize::from(mp4), "HLS 清单无可下载分片");
        Ok(Playlist::Media(Clip {
            items,
            mp4,
            starts_us,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER: &str = r#"#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=2500000,RESOLUTION=1280x720,AUDIO="voices",SUBTITLES="cc",CODECS="avc1.4d401f,mp4a.40.2"
video.m3u8
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="voices",NAME="EN",LANGUAGE="en",URI="a/en.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="voices",NAME="ZH",LANGUAGE="zh-CN",DEFAULT=YES,URI="a/zh.m3u8"
#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="cc",NAME="EN",URI="sub.m3u8"
"#;
    #[test]
    fn external_audio_preserves_every_selectable_language() -> Result<()> {
        let base = Url::parse("https://media.example/film/master.m3u8")?;
        let Playlist::Master(items) = parse(&base, MASTER.as_bytes())? else {
            panic!()
        };
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|s| s.url.path() == "/film/video.m3u8"));
        assert_eq!(items[0].audio.as_ref().unwrap().path(), "/film/a/zh.m3u8");
        assert_eq!(items[0].language.as_deref(), Some("zh-CN"));
        assert_eq!(items[1].language.as_deref(), Some("en"));
        assert!(items.iter().all(|s| s.subtitles));
        Ok(())
    }

    #[test]
    fn separately_declared_subtitle_codecs_do_not_hide_compatible_audio() -> Result<()> {
        let base = Url::parse("https://media.example/film/master.m3u8")?;
        for codec in ["wvtt", "stpp.ttml.im1t"] {
            let body = MASTER.replace("mp4a.40.2", &format!("mp4a.40.2,{codec}"));
            let Playlist::Master(items) = parse(&base, body.as_bytes())? else {
                panic!()
            };
            assert_eq!(items.len(), 2);
            assert!(items.iter().all(|s| s.audio.is_some() && s.subtitles));
            assert!(parse(&base, body.replace(",SUBTITLES=\"cc\"", "").as_bytes()).is_err());
        }
        Ok(())
    }

    #[test]
    fn selection_is_bound_to_the_original_url_and_manifest() -> Result<()> {
        let original = Url::parse("https://media.example/a.mpd?v=2#old")?;
        let selected = Url::parse(&select(&original, b"<MPD/>", 5))?;
        assert_eq!(selection(&selected, b"<MPD/>")?, Some(5));
        assert!(selection(&selected, b"<MPD />").is_err());
        let mut changed = selected.clone();
        changed.set_path("/other.mpd");
        assert!(selection(&changed, b"<MPD/>").is_err());
        changed.set_fragment(Some("pf-v1=0"));
        assert!(selection(&changed, b"<MPD/>").is_err());
        assert_eq!(selection(&original, b"")?, None);
        let select = selector(&original, b"abc");
        let last = Url::parse(&select(255))?;
        assert_eq!(selection(&last, b"abc")?, Some(255));
        assert!(selection(&Url::parse(&select(256))?, b"abc").is_err());
        assert!(selection(&Url::parse(&select(7).replace("v1=7-", "v1=07-"))?, b"abc").is_err());
        Ok(())
    }

    #[test]
    fn redirect_checks_reject_encoded_controls_and_nonpublic_hosts() -> Result<()> {
        let source = Url::parse("https://media.example/film/master.m3u8")?;
        for raw in [
            "https://media.example/film/%0d%0a",
            "https://media.example/film/%5Cshare",
            "https://printer.internal/show.m3u8",
            "https://100.64.1.2/playlist",
            "https://[::ffff:127.0.0.1]/clip",
        ] {
            assert!(
                check_reference(&source, &Url::parse(raw)?).is_err(),
                "{raw}"
            );
        }
        check_reference(&source, &Url::parse("https://public-cdn.example/item")?)?;
        Ok(())
    }

    #[test]
    fn hls_fragment_start_times_exclude_init_and_keep_fractional_seconds() -> Result<()> {
        let base = Url::parse("https://media.example/film/track.m3u8")?;
        let raw = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:1.125,\n1.m4s\n#EXTINF:2.25,\n2.m4s\n#EXTINF:1,\n3.m4s\n#EXT-X-ENDLIST";
        let Playlist::Media(clip) = parse(&base, raw.as_bytes())? else {
            panic!()
        };
        assert_eq!(clip.starts_us, [0, 1_125_000, 3_375_000]);
        assert!(parse(&base, raw.replace("1.125", "1e100").as_bytes()).is_err());
        Ok(())
    }

    #[test]
    fn external_audio_never_fetches_untrusted_references_or_detaches_audio() -> Result<()> {
        let base = Url::parse("https://media.example/film/master.m3u8")?;
        for replacement in [
            "https://cdn.example/en.m3u8",
            "http://media.example/en.m3u8",
            "https://[::1]/private",
            "a/en.m3u8?token=SECRET",
            "a/%0Aen.m3u8",
        ] {
            let body = MASTER.replace("a/en.m3u8", replacement);
            assert!(parse(&base, body.as_bytes()).is_err(), "{replacement}");
        }
        assert!(parse(&base, MASTER.replace("mp4a.40.2", "ac-3").as_bytes()).is_err());
        Ok(())
    }

    #[test]
    fn rejects_media_with_master_tags_and_audio_referencing_its_video_playlist() -> Result<()> {
        let base = Url::parse("https://media.example/master.m3u8")?;
        let media = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",URI=\"a.m3u8\"\n#EXTINF:1,\n1.ts\n#EXT-X-ENDLIST";
        assert!(parse(&base, media.as_bytes()).is_err());
        assert!(parse(&base, MASTER.replace("a/en.m3u8", "video.m3u8").as_bytes()).is_err());
        Ok(())
    }

    #[test]
    fn each_hls_audio_selection_has_an_unambiguous_name() -> Result<()> {
        let base = Url::parse("https://media.example/master.m3u8")?;
        let both_en = MASTER
            .replace("zh-CN", "en")
            .replace("NAME=\"ZH\"", "NAME=\"Commentary\"");
        let Playlist::Master(options) = parse(&base, both_en.as_bytes())? else {
            panic!()
        };
        assert_ne!(options[0].language, options[1].language);
        assert!(options[0].language.as_ref().unwrap().contains("Commentary"));
        Ok(())
    }
}
