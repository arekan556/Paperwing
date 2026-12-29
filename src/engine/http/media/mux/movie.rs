use super::{
    Track,
    boxes::{Atom, Boxes, read, wide, word, wrap},
    codec::description,
};
use anyhow::{Context, Result, ensure};

pub(super) struct Source<'a> {
    pub track: Track,
    movie_rate: u32,
    duration: u64,
    mvhd: Atom<'a>,
    trak: Atom<'a>,
    trex: Atom<'a>,
    tkhd: Atom<'a>,
    edits: Option<Atom<'a>>,
    es_id: Option<usize>,
}

fn version(atom: Atom<'_>, len: usize) -> Result<usize> {
    let v = usize::from(*atom.data.first().context("MP4 时间头缺失")?);
    ensure!(
        v <= 1 && atom.data.len() == len + 12 * v,
        "MP4 时间头版本或长度无效"
    );
    Ok(v)
}

fn rate(atom: Atom<'_>, v: usize) -> Result<u32> {
    let value = word(atom.data, 12 + 8 * v)?;
    ensure!(value != 0, "MP4 时间基准无效");
    Ok(value)
}

// A leading empty edit may delay the track. The following normal-rate edit
// may trim encoder delay. Keep the original edits, compare clocks in µs.
fn edit_offset(elst: Atom<'_>, movie_rate: u32, rate: u32) -> Result<(i128, u64)> {
    let list = elst.data;
    let v = word(list, 0)?;
    let n = word(list, 4)? as usize;
    ensure!(
        matches!(v, 0 | 0x01000000) && matches!(n, 1 | 2),
        "不支持复杂 MP4 编辑列表"
    );
    let width = if v == 0 { 4 } else { 8 };
    let stride = 2 * width + 4;
    ensure!(list.len() == 8 + n * stride, "MP4 编辑列表长度无效");
    let mut offset = 0i128;
    let mut trim = 0;
    for (i, entry) in list[8..].chunks_exact(stride).enumerate() {
        ensure!(
            word(entry, 2 * width)? == 1 << 16,
            "不支持变速 MP4 编辑列表"
        );
        let (len, time) = if width == 4 {
            (
                u64::from(word(entry, 0)?),
                i64::from(i32::from_be_bytes(read(entry, 4)?)),
            )
        } else {
            (wide(entry, 0)?, i64::from_be_bytes(read(entry, 8)?))
        };
        if i + 1 == n {
            ensure!(time >= 0, "MP4 缺少实际媒体编辑");
            trim = time as u64;
            offset -= i128::from(time) * 1_000_000 / i128::from(rate);
        } else {
            ensure!(time == -1 && len > 0, "不支持多段 MP4 编辑列表");
            offset += i128::from(len) * 1_000_000 / i128::from(movie_rate);
        }
    }
    Ok((offset, trim))
}

fn sample_table<'a>(minf: Atom<'a>, video: bool) -> Result<Atom<'a>> {
    let media_header = if video { b"vmhd" } else { b"smhd" };
    let info = minf.children(0, &[media_header, b"dinf", b"stbl"])?;
    let header = info.require(media_header)?;
    ensure!(
        header.data.len() == if video { 12 } else { 8 },
        "MP4 媒体头不完整"
    );
    let refs = info
        .require(b"dinf")?
        .children(0, &[b"dref"])?
        .require(b"dref")?;
    ensure!(
        word(refs.data, 0)? == 0 && word(refs.data, 4)? == 1,
        "MP4 数据引用不唯一"
    );
    let url = refs.children(8, &[b"url "])?.require(b"url ")?;
    ensure!(url.data == [0, 0, 0, 1], "不支持外部 MP4 数据引用");
    let table = info.require(b"stbl")?.children(
        0,
        &[
            b"stsd", b"stco", b"co64", b"stts", b"stsc", b"stsz", b"ctts", b"stss",
        ],
    )?;
    ensure!(
        table.get(b"stco").is_some() ^ table.get(b"co64").is_some(),
        "MP4 块偏移表不唯一"
    );
    table.require(b"stts")?;
    table.require(b"stsc")?;
    table.require(b"stsz")?;
    for entry in &table.0 {
        if entry.tag != b"stsd" {
            let len = if entry.tag == b"stsz" { 12 } else { 8 };
            ensure!(
                entry.data.len() == len && entry.data.iter().all(|&b| b == 0),
                "MP4 初始化段含非分片样本"
            );
        }
    }
    table.require(b"stsd")
}

pub(super) fn parse(bytes: &[u8], video: bool) -> Result<Source<'_>> {
    let top = Boxes::parse(bytes, &[b"ftyp", b"moov", b"free", b"skip", b"sidx"])?;
    let ftyp = top.require(b"ftyp")?;
    let moov = top.require(b"moov")?;
    ensure!(
        ftyp.start < moov.start && ftyp.data.len() >= 8 && ftyp.data.len().is_multiple_of(4),
        "MP4 文件类型无效"
    );
    let compatible = ftyp
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .any(|(i, brand)| {
            i != 1
                && matches!(
                    brand,
                    b"isom"
                        | [b'i', b's', b'o', b'2'..=b'9']
                        | b"mp41"
                        | b"mp42"
                        | b"dash"
                        | b"cmfc"
                        | b"cmff"
                        | b"cmfs"
                        | b"msdh"
                        | b"msix"
                        | b"M4A "
                        | b"M4V "
                        | b"avc1"
                )
        });
    ensure!(compatible, "不支持此 MP4 文件类型");
    let movie = moov.children(0, &[b"mvhd", b"trak", b"mvex", b"free", b"udta"])?;
    let mvhd = movie.require(b"mvhd")?;
    let v = version(mvhd, 100)?;
    let movie_rate = rate(mvhd, v)?;
    let duration = if v == 0 {
        u64::from(word(mvhd.data, 16)?)
    } else {
        wide(mvhd.data, 24)?
    };
    let trak = movie.require(b"trak")?;
    let track = trak.children(0, &[b"tkhd", b"edts", b"mdia"])?;
    let tkhd = track.require(b"tkhd")?;
    let original = word(tkhd.data, 12 + 8 * version(tkhd, 84)?)?;
    ensure!(
        original != 0 && tkhd.data[3] & 1 != 0,
        "MP4 轨道无效或未启用"
    );
    let extensions = movie.require(b"mvex")?.children(0, &[b"trex", b"mehd"])?;
    let trex = extensions.require(b"trex")?;
    ensure!(
        trex.data.len() == 24
            && word(trex.data, 0)? == 0
            && word(trex.data, 4)? == original
            && word(trex.data, 8)? == 1,
        "MP4 默认样本引用无效"
    );
    let media = track
        .require(b"mdia")?
        .children(0, &[b"mdhd", b"hdlr", b"minf"])?;
    let mdhd = media.require(b"mdhd")?;
    let rate = rate(mdhd, version(mdhd, 24)?)?;
    let handler = media.require(b"hdlr")?.data;
    let role = if video { b"vide" } else { b"soun" };
    ensure!(
        handler.len() >= 24 && &handler[8..12] == role,
        "MP4 音视频轨道类型不符"
    );
    let stsd = sample_table(media.require(b"minf")?, video)?;
    let (codec, es_id) = description(stsd, video, rate)?;
    let edits = track
        .get(b"edts")
        .map(|b| b.children(0, &[b"elst"])?.require(b"elst"))
        .transpose()?;
    let (edit, trim) = edits
        .map(|b| edit_offset(b, movie_rate, rate))
        .transpose()?
        .unwrap_or_default();
    let track = Track {
        original,
        rate,
        edit,
        trim,
        codec,
        duration: word(trex.data, 12)?,
        size: word(trex.data, 16)?,
    };
    Ok(Source {
        track,
        movie_rate,
        duration,
        mvhd,
        trak,
        trex,
        tkhd,
        edits,
        es_id,
    })
}

// Only movie-level durations use the output movie clock. Media timestamps,
// edit media_time and per-sample durations must stay in their own clocks.
fn scale(ticks: u64, from: u32, to: u32) -> Result<u64> {
    let numerator = u128::from(ticks) * u128::from(to);
    let denominator = u128::from(from);
    ensure!(
        numerator.is_multiple_of(denominator),
        "MP4 影片时长无法精确换算"
    );
    u64::try_from(numerator / denominator).context("MP4 影片时长溢出")
}

impl Source<'_> {
    fn remap(&self, id: u32, rate: u32) -> Result<(Vec<u8>, Vec<u8>)> {
        let mut trak = self.trak.raw.to_vec();
        let mut trex = self.trex.raw.to_vec();
        let v = usize::from(self.tkhd.data[0]);
        let tk = self.tkhd.offset(0) - self.trak.start;
        let field = tk + 12 + 8 * v;
        trak[field..field + 4].copy_from_slice(&id.to_be_bytes());
        let group = tk + 34 + 12 * v;
        trak[group..group + 2].fill(0);
        if self.movie_rate != rate {
            let mut convert = |pos: usize, version: usize| -> Result<()> {
                if version == 0 {
                    let ticks = scale(u64::from(word(&trak, pos)?), self.movie_rate, rate)?;
                    let ticks = u32::try_from(ticks).context("MP4 轨道时长溢出")?;
                    trak[pos..pos + 4].copy_from_slice(&ticks.to_be_bytes());
                } else {
                    let ticks = scale(wide(&trak, pos)?, self.movie_rate, rate)?;
                    trak[pos..pos + 8].copy_from_slice(&ticks.to_be_bytes());
                }
                Ok(())
            };
            convert(tk + 20 + 8 * v, v)?;
            if let Some(edits) = self.edits {
                let version = usize::from(edits.data[0]);
                let start = edits.offset(8) - self.trak.start;
                for n in 0..word(edits.data, 4)? as usize {
                    convert(start + n * (12 + 8 * version), version)?;
                }
            }
        }
        if let Some(es_id) = self.es_id {
            let field = es_id - self.trak.start;
            trak[field..field + 2].copy_from_slice(&(id as u16).to_be_bytes());
        }
        let field = self.trex.offset(4) - self.trex.start;
        trex[field..field + 4].copy_from_slice(&id.to_be_bytes());
        Ok((trak, trex))
    }
}

pub(super) fn combine(video: &Source<'_>, audio: &Source<'_>) -> Result<Vec<u8>> {
    let (v, vt) = video.remap(1, video.movie_rate)?;
    let (a, at) = audio.remap(2, video.movie_rate)?;
    let mut header = video.mvhd.data.to_vec();
    let duration = video
        .duration
        .max(scale(audio.duration, audio.movie_rate, video.movie_rate)?);
    if header[0] == 0 {
        header[16..20].copy_from_slice(&u32::try_from(duration)?.to_be_bytes());
    } else {
        header[24..32].copy_from_slice(&duration.to_be_bytes());
    }
    let end = header.len();
    header[end - 4..].copy_from_slice(&3u32.to_be_bytes());
    let mvhd = wrap(b"mvhd", &[&header])?;
    let mvex = wrap(b"mvex", &[&vt, &at])?;
    let moov = wrap(b"moov", &[&mvhd, &v, &a, &mvex])?;
    // Do not carry over single-track brands, indexes or movie metadata.
    let mut output = wrap(b"ftyp", &[b"iso6\0\0\0\x01iso6isommp41"])?;
    output.extend(moov);
    Ok(output)
}
