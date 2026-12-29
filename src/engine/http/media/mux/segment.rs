use super::{
    Track,
    boxes::{Atom, Boxes, wide, word},
};
use anyhow::{Context, Result, ensure};

struct Defaults {
    duration: u32,
    size: u32,
}

fn optional(data: &mut &[u8], present: bool, default: u32) -> Result<u32> {
    if !present {
        return Ok(default);
    }
    let field = word(data, 0)?;
    *data = &data[4..];
    Ok(field)
}

fn defaults(tfhd: Atom<'_>, track: &Track) -> Result<Defaults> {
    let flags = word(tfhd.data, 0)?;
    // Exactly one traf. An implicit moof base and default-base-is-moof are
    // both relative. Explicit base-data-offset and duration-is-empty are not.
    ensure!(flags & !0x02003a == 0, "MP4 分片含绝对偏移或不支持的标志");
    ensure!(
        word(tfhd.data, 4)? == track.original,
        "MP4 分片轨道编号不符"
    );
    let mut fields = &tfhd.data[8..];
    ensure!(
        optional(&mut fields, flags & 2 != 0, 1)? == 1,
        "MP4 样本描述编号无效"
    );
    let duration = optional(&mut fields, flags & 8 != 0, track.duration)?;
    let size = optional(&mut fields, flags & 16 != 0, track.size)?;
    optional(&mut fields, flags & 32 != 0, 0)?;
    ensure!(fields.is_empty(), "MP4 分片头长度错误");
    Ok(Defaults { duration, size })
}

fn decode_time(data: &[u8]) -> Result<u64> {
    match (word(data, 0)?, data.len()) {
        (0, 8) => Ok(u64::from(word(data, 4)?)),
        (0x01000000, 12) => wide(data, 4),
        _ => anyhow::bail!("MP4 分片解码时间无效"),
    }
}

struct Cursor<'a> {
    time: u64,
    samples: u32,
    first: bool,
    offset: usize,
    payload: &'a [u8],
}

impl Cursor<'_> {
    fn run(&mut self, trun: Atom<'_>, track: &Track, defaults: &Defaults) -> Result<()> {
        let flags = word(trun.data, 0)?;
        ensure!(
            flags & !0x01000f05 == 0 && flags & 0x404 != 0x404,
            "MP4 样本表标志无效"
        );
        let n = word(trun.data, 4)?;
        ensure!(n != 0 && n <= 262144 - self.samples, "MP4 分片样本数无效");
        let mut fields = &trun.data[8..];
        if flags & 1 != 0 {
            let offset = optional(&mut fields, true, 0)?;
            ensure!(
                offset <= i32::MAX as u32 && offset as usize == self.offset,
                "MP4 样本偏移不连续或越界"
            );
        } else {
            ensure!(self.samples != 0, "MP4 首组样本缺少相对偏移");
        }
        optional(&mut fields, flags & 4 != 0, 0)?;
        let stride = 4 * (flags & 0xf00).count_ones() as usize;
        ensure!(fields.len() == stride * n as usize, "MP4 样本表长度不符");
        for _ in 0..n {
            let duration = optional(&mut fields, flags & 0x100 != 0, defaults.duration)?;
            let size = optional(&mut fields, flags & 0x200 != 0, defaults.size)? as usize;
            optional(&mut fields, flags & 0x400 != 0, 0)?;
            let composition = optional(&mut fields, flags & 0x800 != 0, 0)?;
            let delta = if flags >> 24 == 1 {
                i64::from(composition as i32)
            } else {
                i64::from(composition)
            };
            ensure!(
                duration > 0 && size > 0 && size <= self.payload.len(),
                "MP4 样本大小或时长无效"
            );
            track.codec.sample(&self.payload[..size], self.first)?;
            self.first = false;
            self.payload = &self.payload[size..];
            self.offset += size;
            self.time = self
                .time
                .checked_add(u64::from(duration))
                .context("MP4 解码时间溢出")?;
            i64::try_from(self.time)?
                .checked_add(delta)
                .context("MP4 显示时间溢出")?;
        }
        self.samples += n;
        Ok(())
    }
}

pub(super) struct Segment<'a> {
    pub end: u64,
    bytes: &'a [u8],
    sequence: usize,
    track_id: usize,
}

impl Segment<'_> {
    pub fn remap(self, id: u32, seq: u32) -> Vec<u8> {
        // Keep the verified moof-relative offsets and sample data intact.
        let mut out = self.bytes.to_vec();
        for (start, value) in [(self.sequence, seq), (self.track_id, id)] {
            out[start..start + 4].copy_from_slice(&value.to_be_bytes());
        }
        out
    }
}

pub(super) fn validate<'a>(
    track: &Track,
    previous: Option<u64>,
    bytes: &'a [u8],
) -> Result<Segment<'a>> {
    let boxes = Boxes::parse(
        bytes,
        &[
            b"styp", b"sidx", b"emsg", b"prft", b"free", b"skip", b"moof", b"mdat",
        ],
    )?;
    let moof = boxes.require(b"moof")?;
    let mdat = boxes.require(b"mdat")?;
    ensure!(
        mdat.start == moof.start + moof.raw.len(),
        "MP4 分片必须紧跟一个媒体数据块"
    );
    let movie = moof.children(0, &[b"mfhd", b"traf"])?;
    let mfhd = movie.require(b"mfhd")?;
    let traf = movie.require(b"traf")?;
    ensure!(
        mfhd.start < traf.start && mfhd.data.len() == 8 && word(mfhd.data, 0)? == 0,
        "MP4 分片序号头无效"
    );
    let parts = traf.children(0, &[b"tfhd", b"tfdt", b"trun"])?;
    let tfhd = parts.require(b"tfhd")?;
    let tfdt = parts.require(b"tfdt")?;
    ensure!(
        tfhd.start < tfdt.start && tfdt.start < parts.require(b"trun")?.start,
        "MP4 分片头顺序无效"
    );
    let defaults = defaults(tfhd, track)?;
    let time = decode_time(tfdt.data)?;
    ensure!(
        previous.is_none_or(|end| end == time),
        "MP4 分片解码时间不连续"
    );
    let mut cursor = Cursor {
        time,
        samples: 0,
        first: previous.is_none(),
        offset: mdat.offset(0) - moof.start,
        payload: mdat.data,
    };
    for run in parts.0.into_iter().filter(|p| p.tag == b"trun") {
        cursor.run(run, track, &defaults)?;
    }
    ensure!(cursor.payload.is_empty(), "MP4 分片有未引用的媒体数据");
    // Discard old stream indexes only on remux. A single-track caller
    // validates the exact same ranges without allocating another buffer.
    Ok(Segment {
        end: cursor.time,
        bytes: &bytes[moof.start..mdat.start + mdat.raw.len()],
        sequence: mfhd.offset(4) - moof.start,
        track_id: tfhd.offset(4) - moof.start,
    })
}
