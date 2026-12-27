use super::BODY_LIMIT;
use anyhow::{Context, Result, bail, ensure};
use reqwest::Url;
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
};

const MAX_ITEMS: usize = 32768;
#[derive(Debug, PartialEq, Eq)]
pub(in crate::engine::http) struct Resource {
    pub url: Url,
    /// End exclusive.
    pub span: Option<(u64, u64)>,
}

pub(in crate::engine::http) struct Clip {
    pub items: Vec<Resource>,
    pub mp4: bool,
}
impl Clip {
    pub(in crate::engine::http) fn known_length(&self) -> Option<u64> {
        self.items.iter().try_fold(0u64, |sum, item| {
            let (start, end) = item.span?;
            sum.checked_add(end - start)
        })
    }
}
pub(in crate::engine::http) struct Variant {
    pub url: Url,
    pub bandwidth: u64,
    pub resolution: Option<(u32, u32)>,
    pub codecs: Option<String>,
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
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && !(base.scheme() == "https" && url.scheme() == "http"),
        "不安全的 HLS 地址"
    );
    if base.origin() != url.origin() {
        ensure!(
            !private_target(url.host_str().unwrap_or_default()),
            "禁止 HLS 跨站访问本地网络"
        );
    }
    Ok(())
}

fn resolve(base: &Url, value: &str) -> Result<Url> {
    ensure!(
        !value.is_empty()
            && !value.contains(['\\', '#'])
            && !value.contains("{$")
            && !value.chars().any(|c| c.is_control() || c.is_whitespace()),
        "HLS 地址无效"
    );
    let url = base.join(value).context("HLS 地址无效")?;
    check_reference(base, &url)?;
    Ok(url)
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
    let data = std::str::from_utf8(bytes)
        .context("HLS 清单不是 UTF-8 编码")?
        .trim_start_matches('\u{feff}');
    let mut lines = data.lines().map(str::trim).filter(|l| !l.is_empty());
    ensure!(lines.next() == Some("#EXTM3U"), "不是有效的 HLS 清单");
    let mut variants = Vec::new();
    let mut external_audio = HashSet::new();
    let mut in_band = HashSet::new();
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
                let fields = attrs(value)?;
                if fields.get("TYPE") == Some(&"AUDIO") {
                    let group = *fields.get("GROUP-ID").context("HLS 音轨缺少分组")?;
                    if fields.contains_key("URI") {
                        external_audio.insert(group);
                    } else {
                        in_band.insert(group);
                    }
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
                    !ended && !segment && variant.is_none() && variants.is_empty(),
                    "HLS 分片清单不完整"
                );
                let seconds = value
                    .split(',')
                    .next()
                    .unwrap_or_default()
                    .parse::<f64>()
                    .context("HLS 时长无效")?;
                ensure!(seconds.is_finite() && seconds > 0., "HLS 时长无效");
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
                if let Some((bandwidth, audio, external_video, resolution, codecs)) = variant.take()
                {
                    ensure!(variants.len() < 256, "HLS 码流过多");
                    variants.push((
                        audio,
                        external_video,
                        Variant {
                            url: next,
                            bandwidth,
                            resolution,
                            codecs: codecs.map(str::to_owned),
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
    if !variants.is_empty() {
        ensure!(items.is_empty() && !ended, "HLS 主清单与分片清单混用");
        let compatible: Vec<_> = variants
            .into_iter()
            .filter(|(group, video, _)| {
                !video
                    && group.is_none_or(|id| in_band.contains(id) && !external_audio.contains(id))
            })
            .map(|(_, _, stream)| stream)
            .collect();
        ensure!(
            !compatible.is_empty(),
            "此 HLS 需要单独合并音视频轨道，暂不支持"
        );
        Ok(Playlist::Master(compatible))
    } else {
        ensure!(ended, "仅支持完整的 HLS 点播清单，暂不支持直播");
        ensure!(items.len() > usize::from(mp4), "HLS 清单无可下载分片");
        Ok(Playlist::Media(Clip { items, mp4 }))
    }
}
