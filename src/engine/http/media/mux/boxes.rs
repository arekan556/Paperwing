//! Keep all offsets relative to one input buffer, including extended-size boxes.
//! Parsing is only invoked at specific nesting levels. Neither depth nor the
//! number of allocations depends on an unbounded recursive traversal.
use anyhow::{Context, Result, bail, ensure};

pub(super) fn read<const N: usize>(data: &[u8], offset: usize) -> Result<[u8; N]> {
    data.get(offset..)
        .and_then(|v| v.first_chunk())
        .copied()
        .context("MP4 字段不完整")
}

pub(super) fn word(data: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(read(data, offset)?))
}

pub(super) fn wide(data: &[u8], offset: usize) -> Result<u64> {
    Ok(u64::from_be_bytes(read(data, offset)?))
}

#[derive(Clone, Copy)]
pub(super) struct Atom<'a> {
    pub tag: &'a [u8; 4],
    pub raw: &'a [u8],
    pub data: &'a [u8],
    pub start: usize,
}

pub(super) struct Boxes<'a>(pub Vec<Atom<'a>>);

impl<'a> Boxes<'a> {
    pub fn parse(data: &'a [u8], allowed: &[&[u8; 4]]) -> Result<Self> {
        Atom {
            tag: b"root",
            raw: data,
            data,
            start: 0,
        }
        .children(0, allowed)
    }

    pub fn get(&self, tag: &[u8; 4]) -> Option<Atom<'a>> {
        self.0.iter().find(|a| a.tag == tag).copied()
    }

    pub fn require(&self, tag: &[u8; 4]) -> Result<Atom<'a>> {
        self.get(tag)
            .with_context(|| format!("MP4 缺少 {} 数据块", String::from_utf8_lossy(tag)))
    }
}

impl<'a> Atom<'a> {
    pub fn offset(self, field: usize) -> usize {
        self.start + (self.raw.len() - self.data.len()) + field
    }

    pub fn children(self, skip: usize, allowed: &[&[u8; 4]]) -> Result<Boxes<'a>> {
        let mut data = self.data.get(skip..).context("MP4 子块缺失")?;
        let mut list: Vec<Atom<'a>> = Vec::new();
        while !data.is_empty() {
            ensure!(list.len() < 256, "MP4 数据块过多");
            let tag = data
                .get(4..)
                .and_then(|s| s.first_chunk::<4>())
                .context("MP4 数据头不完整")?;
            let (size, header) = match word(data, 0)? {
                1 => (usize::try_from(wide(data, 8)?)?, 16),
                n => (n as usize, 8),
            };
            ensure!(size >= header && size <= data.len(), "MP4 数据块长度无效");
            if matches!(
                tag,
                b"pssh"
                    | b"senc"
                    | b"saiz"
                    | b"saio"
                    | b"sinf"
                    | b"schm"
                    | b"tenc"
                    | b"encv"
                    | b"enca"
                    | b"uuid"
            ) {
                bail!("不支持加密或受保护的 MP4");
            }
            ensure!(allowed.contains(&tag), "不支持的 MP4 数据块");
            ensure!(
                matches!(tag, b"trun" | b"free" | b"skip") || !list.iter().any(|a| a.tag == tag),
                "MP4 数据块重复"
            );
            let (raw, rest) = data.split_at(size);
            list.push(Atom {
                tag,
                raw,
                data: &raw[header..],
                start: self.start + (self.raw.len() - data.len()),
            });
            data = rest;
        }
        Ok(Boxes(list))
    }
}

pub(super) fn wrap(tag: &[u8; 4], parts: &[&[u8]]) -> Result<Vec<u8>> {
    let size = parts
        .iter()
        .try_fold(8usize, |n, p| n.checked_add(p.len()))
        .context("MP4 数据块过大")?;
    let size = u32::try_from(size)?;
    let mut out = Vec::with_capacity(size as usize);
    out.extend(size.to_be_bytes());
    out.extend(tag);
    for part in parts {
        out.extend(*part);
    }
    Ok(out)
}
