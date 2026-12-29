use super::{
    Node, attr, child, children, number,
    timing::{Point, points},
};
use crate::engine::http::media::{
    BODY_LIMIT,
    manifest::{self, Clip, MAX_ITEMS, MAX_URL, Resource},
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::Url;
use std::{collections::HashMap, fmt::Write};

/// Bound *all* representations together, including absolute URL growth from
/// inherited BaseURL and repeated template fields.
#[derive(Default)]
pub(super) struct Budget {
    resources: usize,
    bytes: usize,
}

fn span(raw: &str) -> Result<(u64, u64)> {
    let (start, end) = raw.split_once('-').context("DASH 分片范围无效")?;
    let start = number(start)?;
    let end = number(end)?.checked_add(1).context("DASH 分片范围溢出")?;
    ensure!(
        start < end && end - start <= BODY_LIMIT as u64,
        "DASH 分片过大或为空"
    );
    Ok((start, end))
}

fn validate_ranges(items: &[Resource]) -> Result<()> {
    let mut ends = HashMap::new();
    for item in items {
        if let Some(end) = ends.insert(&item.url, item.span.map(|(_, end)| end)) {
            ensure!(
                matches!((end,item.span),(Some(end),Some((start,_))) if start >= end),
                "DASH 列表包含重复或重叠的分片"
            );
        }
    }
    Ok(())
}

struct Template<'a> {
    id: Option<&'a str>,
    bandwidth: u64,
}

impl Template<'_> {
    /// Identifiers are substituted exactly once. Text in a representation ID
    /// cannot introduce a second template or change the URL authority.
    fn render(&self, mut raw: &str, point: Option<&Point>) -> Result<String> {
        ensure!(raw.len() <= MAX_URL, "DASH 地址模板过长");
        let mut out = String::new();
        while let Some((text, rest)) = raw.split_once('$') {
            out.push_str(text);
            let (field, tail) = rest.split_once('$').context("DASH 模板未闭合")?;
            raw = tail;
            match field {
                "" => out.push('$'),
                "RepresentationID" => {
                    let id = self.id.context("DASH 缺少码流编号")?;
                    ensure!(
                        !id.is_empty()
                            && id.len() <= 256
                            && !matches!(id, "." | "..")
                            && id
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b)),
                        "DASH 码流编号不可用作路径"
                    );
                    out.push_str(id);
                }
                _ => {
                    let (name, width) = if let Some((name, spec)) = field.split_once('%') {
                        let digits = spec
                            .strip_prefix('0')
                            .and_then(|s| s.strip_suffix('d'))
                            .context("不支持此 DASH 数值格式")?;
                        let width = number(digits)?;
                        ensure!((1..=20).contains(&width), "DASH 数值宽度无效");
                        (name, width as usize)
                    } else {
                        (field, 0)
                    };
                    let value = match name {
                        "Number" => point.context("DASH 初始化片不能引用分片编号")?.number,
                        "Time" => point.context("DASH 初始化片不能引用分片时间")?.time,
                        "Bandwidth" => self.bandwidth,
                        _ => bail!("不支持此 DASH 地址模板"),
                    };
                    write!(out, "{value:0width$}")?;
                }
            }
            ensure!(out.len() <= MAX_URL, "DASH 地址展开过长");
        }
        out.push_str(raw);
        ensure!(out.len() <= MAX_URL, "DASH 地址展开过长");
        Ok(out)
    }
}

impl Budget {
    fn resource(
        &mut self,
        base: &Url,
        reference: Option<&str>,
        range: Option<&str>,
    ) -> Result<Resource> {
        let span = range.map(span).transpose()?;
        let url = match reference {
            Some(reference) => manifest::resolve(base, reference)?,
            None => {
                ensure!(
                    span.is_some()
                        && !base.path().ends_with('/')
                        && !base.path().to_ascii_lowercase().ends_with(".mpd"),
                    "DASH 分片缺少文件地址或范围"
                );
                base.clone()
            }
        };
        manifest::same_origin(base, &url)?;
        self.resources += 1;
        self.bytes += url.as_str().len().max(reference.map_or(0, str::len));
        ensure!(
            self.resources <= 4 * MAX_ITEMS && self.bytes <= 32 * 1024 * 1024,
            "DASH 分片展开量过大"
        );
        Ok(Resource { url, span })
    }

    pub(super) fn expand(
        &mut self,
        base: &Url,
        owners: &[Node<'_>],
        length: Option<u64>,
        bandwidth: u64,
        id: Option<&str>,
    ) -> Result<Clip> {
        let mut levels = Vec::new();
        let mut list = false;
        for &node in owners {
            let template = child(node, "SegmentTemplate")?;
            let urls = child(node, "SegmentList")?;
            ensure!(template.is_none() || urls.is_none(), "DASH 分片方式冲突");
            if let Some(element) = template.or(urls) {
                if list != urls.is_some() {
                    levels.clear();
                }
                list = urls.is_some();
                levels.push(element);
            }
        }
        ensure!(
            !levels.is_empty(),
            "DASH 缺少 SegmentTemplate 或 SegmentList"
        );
        let template = Template { id, bandwidth };
        let mut initialization = None;
        for &node in levels.iter().rev() {
            if let Some(raw) = node.attribute("initialization") {
                ensure!(
                    !list && child(node, "Initialization")?.is_none(),
                    "DASH 初始化片冲突"
                );
                let source = template.render(raw, None)?;
                initialization = Some(self.resource(base, Some(&source), None)?);
                break;
            }
            if let Some(init) = child(node, "Initialization")? {
                initialization = Some(self.resource(
                    base,
                    init.attribute("sourceURL"),
                    init.attribute("range"),
                )?);
                break;
            }
        }
        let mut items = vec![initialization.context("DASH fMP4 缺少初始化片")?];
        let timeline = if list {
            let node = levels
                .iter()
                .rev()
                .find(|&&level| children(level, "SegmentURL").next().is_some())
                .context("DASH 分片列表为空")?;
            for segment in children(*node, "SegmentURL") {
                ensure!(items.len() < MAX_ITEMS, "DASH 分片过多");
                let item = self.resource(
                    base,
                    segment.attribute("media"),
                    segment.attribute("mediaRange"),
                )?;
                items.push(item);
            }
            validate_ranges(&items)?;
            points(&levels, length, Some(items.len() - 1))?
        } else {
            let raw = attr(&levels, "media").context("DASH 缺少媒体分片模板")?;
            let timeline = points(&levels, length, None)?;
            for point in &timeline {
                let source = template.render(raw, Some(point))?;
                let item = self.resource(base, Some(&source), None)?;
                ensure!(items.last() != Some(&item), "DASH 模板重复引用同一分片");
                items.push(item);
            }
            timeline
        };
        let starts_us = timeline.into_iter().map(|p| p.start_us).collect();
        Ok(Clip {
            items,
            mp4: true,
            starts_us,
        })
    }
}
