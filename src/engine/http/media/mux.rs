//! Lossless interleaving of clear single-track AVC and AAC-LC fragments.
//! The caller commits one complete fragment at a time in sequence order and
//! saves both decode clocks with the output checkpoint. No samples are decoded.
mod boxes;
mod codec;
#[cfg(test)]
pub(super) mod fixtures;
mod movie;
mod segment;
#[cfg(test)]
mod tests;

use anyhow::{Result, ensure};

struct Track {
    original: u32,
    rate: u32,
    edit: i128,
    trim: u64,
    codec: codec::Codec,
    duration: u32,
    size: u32,
}

impl Track {
    fn micros(&self, timestamp: u64) -> i128 {
        i128::from(timestamp) * 1_000_000 / i128::from(self.rate) + self.edit
    }
}

pub(super) struct Mux {
    tracks: [Track; 2],
    ends: [Option<u64>; 2],
    last: Option<u32>,
}

pub(super) fn init(video: &[u8], audio: &[u8]) -> Result<(Mux, Vec<u8>)> {
    let video = movie::parse(video, true)?;
    let audio = movie::parse(audio, false)?;
    let output = movie::combine(&video, &audio)?;
    Ok((
        Mux {
            tracks: [video.track, audio.track],
            ends: [None; 2],
            last: None,
        },
        output,
    ))
}

pub(super) struct Single(Track);

pub(super) fn validate_init(data: &[u8], video: bool) -> Result<Single> {
    Ok(Single(movie::parse(data, video)?.track))
}

impl Single {
    pub(super) fn fragment(&self, previous: Option<u64>, seq: u32, data: &[u8]) -> Result<u64> {
        ensure!(
            seq > 0 && (seq == 1) == previous.is_none(),
            "MP4 单轨分片断点无效"
        );
        Ok(segment::validate(&self.0, previous, data)?.end)
    }

    pub(super) fn finish(&self, end: Option<u64>) -> Result<()> {
        ensure!(
            end.is_some_and(|time| time > self.0.trim),
            "MP4 缺少可播放样本"
        );
        Ok(())
    }
}

impl Mux {
    pub(super) fn fragment(&mut self, video: bool, seq: u32, data: &[u8]) -> Result<Vec<u8>> {
        ensure!(
            seq != 0 && self.last.is_none_or(|n| n.checked_add(1) == Some(seq)),
            "MP4 分片序号不连续"
        );
        let index = usize::from(!video);
        let segment = segment::validate(&self.tracks[index], self.ends[index], data)?;
        self.ends[index] = Some(segment.end);
        self.last = Some(seq);
        Ok(segment.remap(index as u32 + 1, seq))
    }

    pub(super) fn ends(&self) -> [Option<u64>; 2] {
        self.ends
    }

    pub(super) fn restore(&mut self, ends: [Option<u64>; 2]) {
        self.ends = ends;
        self.last = None;
    }

    pub(super) fn finish(&self) -> Result<()> {
        let [Some(video), Some(audio)] = self.ends else {
            anyhow::bail!("MP4 缺少音频或视频分片");
        };
        ensure!(
            video > self.tracks[0].trim && audio > self.tracks[1].trim,
            "MP4 编辑列表超出可用样本"
        );
        let delta = self.tracks[0].micros(video) - self.tracks[1].micros(audio);
        // Allow end-of-stream padding and codec reorder delay, but don't
        // silently publish a clip with substantially different track tails.
        ensure!(delta.abs() <= 500_000, "MP4 音视频结束时间相差超过半秒");
        Ok(())
    }
}
