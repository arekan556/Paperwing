//! Keep MPD durations in integer nanoseconds and timeline values in the
//! representation's own clock. Rounding must not create an extra segment.
use super::{Node, attr, child, children, number};
use crate::engine::http::media::manifest::MAX_ITEMS;
use anyhow::{Context, Result, bail, ensure};

const SECOND: u64 = 1_000_000_000;

fn duration(value: &str) -> Result<u64> {
    let mut raw = value.strip_prefix('P').context("DASH 时长格式无效")?;
    let mut total: u64 = 0;
    if let Some((d, rest)) = raw.split_once('D') {
        total = number(d)?
            .checked_mul(86400 * SECOND)
            .context("DASH 时长溢出")?;
        if rest.is_empty() {
            return Ok(total);
        }
        raw = rest;
    }
    raw = raw
        .strip_prefix('T')
        .filter(|s| !s.is_empty())
        .context("DASH 时长格式无效")?;
    for (unit, factor) in [('H', 3600), ('M', 60), ('S', 1)] {
        let Some((value, rest)) = raw.split_once(unit) else {
            continue;
        };
        let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
        let whole = number(whole)?
            .checked_mul(factor * SECOND)
            .context("DASH 时长溢出")?;
        let nanos = if fraction.is_empty() {
            ensure!(!value.ends_with('.'), "DASH 时长格式无效");
            0
        } else {
            ensure!(unit == 'S' && fraction.len() <= 9, "DASH 时长精度不支持");
            number(fraction)? * 10u64.pow(9 - fraction.len() as u32)
        };
        total = total
            .checked_add(whole)
            .and_then(|n| n.checked_add(nanos))
            .context("DASH 时长溢出")?;
        raw = rest;
    }
    ensure!(raw.is_empty(), "DASH 时长格式无效");
    Ok(total)
}

pub(super) fn period_length(root: Node<'_>, period: Node<'_>) -> Result<Option<u64>> {
    let total = root
        .attribute("mediaPresentationDuration")
        .map(duration)
        .transpose()?;
    let start = period
        .attribute("start")
        .map(duration)
        .transpose()?
        .unwrap_or(0);
    let remaining = total
        .map(|end| end.checked_sub(start).context("DASH 时段起始时间无效"))
        .transpose()?;
    let length = period
        .attribute("duration")
        .map(duration)
        .transpose()?
        .or(remaining);
    ensure!(length != Some(0) && remaining != Some(0), "DASH 时段为空");
    ensure!(
        length
            .zip(remaining)
            .is_none_or(|(length, left)| length <= left),
        "DASH 时段超出媒体时长"
    );
    Ok(length)
}

pub(super) struct Point {
    pub number: u64,
    pub time: u64,
    pub start_us: u64,
}

struct Clock {
    scale: u64,
    offset: u64,
    first: u64,
    end: Option<u64>,
}

impl Clock {
    fn append(&self, out: &mut Vec<Point>, start: u64, step: u64, count: u64) -> Result<u64> {
        ensure!(
            step > 0 && count > 0 && count < (MAX_ITEMS - out.len()) as u64,
            "DASH 分片数量或间隔无效"
        );
        let mut time = start;
        for _ in 0..count {
            let number = self
                .first
                .checked_add(out.len() as u64)
                .context("DASH 分片编号溢出")?;
            let start_us = (u128::from(time.saturating_sub(self.offset)) * 1_000_000
                / u128::from(self.scale))
            .try_into()
            .context("DASH 时间戳溢出")?;
            out.push(Point {
                number,
                time,
                start_us,
            });
            time = time.checked_add(step).context("DASH 时间轴溢出")?;
        }
        Ok(time)
    }

    fn timeline(&self, timeline: Node<'_>) -> Result<Vec<Point>> {
        let mut lines = children(timeline, "S").peekable();
        let mut out = Vec::new();
        let mut cursor = 0;
        while let Some(line) = lines.next() {
            ensure!(
                line.attribute("n").is_none() && line.attribute("k").is_none(),
                "不支持此 DASH 时间轴编号方式"
            );
            let start = line
                .attribute("t")
                .map(number)
                .transpose()?
                .unwrap_or(cursor);
            ensure!(
                out.is_empty() || start == cursor,
                "不支持不连续的 DASH 时间轴"
            );
            let step = number(line.attribute("d").context("DASH 时间轴缺少分片时长")?)?;
            ensure!(step > 0, "DASH 时间轴时长无效");
            let count = match line.attribute("r") {
                None => 1,
                Some("-1") => {
                    // The next explicit timestamp or finite period end closes
                    // an open repeat. Never expand until a request fails.
                    let end = match lines.peek() {
                        Some(next) => {
                            number(next.attribute("t").context("DASH 重复缺少截止时间")?)?
                        }
                        None => self.end.context("DASH 时间轴无限重复")?,
                    };
                    end.checked_sub(start)
                        .context("DASH 时间轴逆序")?
                        .div_ceil(step)
                }
                Some(value) => number(value)?.checked_add(1).context("DASH 重复数溢出")?,
            };
            cursor = self.append(&mut out, start, step, count)?;
        }
        ensure!(!out.is_empty(), "DASH 时间轴为空");
        Ok(out)
    }
}

pub(super) fn points(
    levels: &[Node<'_>],
    length: Option<u64>,
    list_len: Option<usize>,
) -> Result<Vec<Point>> {
    let scale = attr(levels, "timescale")
        .map(number)
        .transpose()?
        .unwrap_or(1);
    ensure!(scale > 0, "DASH 时间单位无效");
    let offset = attr(levels, "presentationTimeOffset")
        .map(number)
        .transpose()?
        .unwrap_or(0);
    let first = attr(levels, "startNumber")
        .map(number)
        .transpose()?
        .unwrap_or(1);
    let end = length
        .map(|ns| {
            let ticks = (u128::from(ns) * u128::from(scale)).div_ceil(u128::from(SECOND));
            u64::try_from(ticks)
                .ok()
                .and_then(|t| t.checked_add(offset))
                .context("DASH 时长溢出")
        })
        .transpose()?;
    let clock = Clock {
        scale,
        offset,
        first,
        end,
    };
    for &node in levels.iter().rev() {
        if let Some(timeline) = child(node, "SegmentTimeline")? {
            let points = clock.timeline(timeline)?;
            ensure!(
                list_len.is_none_or(|n| n == points.len()),
                "DASH 时间轴与分片数量不一致"
            );
            return Ok(points);
        }
    }
    let Some(value) = attr(levels, "duration") else {
        if list_len.is_some() {
            return Ok(Vec::new());
        }
        bail!("DASH 分片模板缺少时长");
    };
    let step = number(value)?;
    ensure!(step > 0, "DASH 分片时长无效");
    let count = if let Some(list_len) = list_len {
        list_len as u64
    } else if let Some(last) = attr(levels, "endNumber") {
        number(last)?
            .checked_sub(first)
            .and_then(|n| n.checked_add(1))
            .context("DASH 分片编号范围无效")?
    } else {
        (clock.end.context("DASH 点播模板缺少截止时间")? - offset).div_ceil(step)
    };
    let mut points = Vec::new();
    clock.append(&mut points, offset, step, count)?;
    Ok(points)
}
