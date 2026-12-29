//! Validate the outer AVC and AAC framing without decoding or transcoding.
use super::boxes::{Atom, read, word};
use anyhow::{Context, Result, ensure};

#[derive(Clone, Copy)]
pub(super) enum Codec {
    Avc(usize),
    Aac,
}

impl Codec {
    pub fn sample(self, mut data: &[u8], first: bool) -> Result<()> {
        match self {
            Self::Aac => ensure!(
                data.len() >= 2 && data[0] >> 5 != 7 && data.iter().any(|&b| b != 0),
                "AAC 样本为空或格式不符"
            ),
            Self::Avc(prefix) => {
                let mut slice = false;
                while !data.is_empty() {
                    let bytes = data.get(..prefix).context("AVC 样本长度不完整")?;
                    let size = bytes.iter().fold(0usize, |n, b| (n << 8) | usize::from(*b));
                    data = &data[prefix..];
                    ensure!(
                        size >= 2 && size <= data.len() && data[0] & 0x80 == 0,
                        "AVC 样本越界或格式不符"
                    );
                    let kind = data[0] & 31;
                    if !slice && matches!(kind, 1 | 5) {
                        ensure!(!first || kind == 5, "AVC 视频必须从 IDR 关键帧开始");
                        slice = true;
                    }
                    data = &data[size..];
                }
                ensure!(slice, "AVC 样本缺少图像");
            }
        }
        Ok(())
    }
}

fn parameter_sets(mut data: &[u8], count: u8, kind: u8) -> Result<&[u8]> {
    ensure!(count != 0, "AVC 缺少参数集");
    for _ in 0..count {
        let n = usize::from(u16::from_be_bytes(read(data, 0)?));
        data = &data[2..];
        ensure!(
            n >= 2 && n <= data.len() && data[0] & 0x9f == kind,
            "AVC 参数集无效"
        );
        data = &data[n..];
    }
    Ok(data)
}

fn avc(config: &[u8]) -> Result<Codec> {
    ensure!(
        config.len() >= 13
            && config[0] == 1
            && config[4] & 3 != 2
            && u16::from_be_bytes(read(config, 6)?) >= 5
            && config[1..4] == config[9..12],
        "AVC 解码配置无效"
    );
    let pps = parameter_sets(&config[6..], config[5] & 31, 7)?;
    let count = *pps.first().context("AVC 缺少 PPS")?;
    let extra = parameter_sets(&pps[1..], count, 8)?;
    if !extra.is_empty() {
        ensure!(extra.len() >= 4, "AVC 扩展配置无效");
        if extra[3] == 0 {
            ensure!(extra.len() == 4, "AVC 扩展配置长度错误");
        } else {
            ensure!(
                parameter_sets(&extra[4..], extra[3], 13)?.is_empty(),
                "AVC 扩展参数集无效"
            );
        }
    }
    Ok(Codec::Avc(usize::from((config[4] & 3) + 1)))
}

// MPEG-4 Systems descriptors use one to four 7-bit length groups. Some
// encoders pad even short descriptors out to four groups.
fn descriptor<'a>(input: &mut &'a [u8], tag: u8) -> Result<&'a [u8]> {
    ensure!(input.first() == Some(&tag), "AAC 描述符类型不符");
    let mut len = 0;
    for i in 1..=4 {
        let b = *input.get(i).context("AAC 描述符缺失")?;
        len = (len << 7) | usize::from(b & 127);
        if b & 128 == 0 {
            let (body, tail) = input[i + 1..]
                .split_at_checked(len)
                .context("AAC 描述符越界")?;
            *input = tail;
            return Ok(body);
        }
    }
    anyhow::bail!("AAC 描述符长度无效")
}

fn aac(esds: Atom<'_>, rate: u32) -> Result<usize> {
    ensure!(word(esds.data, 0)? == 0, "AAC 描述符版本无效");
    let mut fields = &esds.data[4..];
    let es = descriptor(&mut fields, 3)?;
    ensure!(
        fields.is_empty() && es.len() >= 3 && es[2] & 0xe0 == 0,
        "AAC 不支持外部依赖"
    );
    let mut rest = &es[3..];
    let decoder = descriptor(&mut rest, 4)?;
    ensure!(
        decoder.len() >= 13 && decoder[..2] == [0x40, 0x15],
        "不支持此 MP4 音频编码"
    );
    let mut config = &decoder[13..];
    let asc = descriptor(&mut config, 5)?;
    let bits = u16::from_be_bytes(read(asc, 0)?);
    let rates = [
        96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
    ];
    let frequency = rates.get(usize::from((bits >> 7) & 15));
    ensure!(
        bits >> 11 == 2
            && (1..=7).contains(&((bits >> 3) & 15))
            && bits & 7 == 0
            && frequency == Some(&rate)
            && config.is_empty()
            && matches!(&asc[2..], [] | [0x56, 0xe5, 0]),
        "仅支持标准采样率的 AAC-LC 音轨"
    );
    ensure!(
        descriptor(&mut rest, 6)? == [2] && rest.is_empty(),
        "AAC 同步描述符不支持"
    );
    Ok(esds.offset(esds.data.len() - es.len()))
}

pub(super) fn description(
    stsd: Atom<'_>,
    video: bool,
    rate: u32,
) -> Result<(Codec, Option<usize>)> {
    ensure!(
        word(stsd.data, 0)? == 0 && word(stsd.data, 4)? == 1,
        "MP4 仅支持单个样本描述"
    );
    let tag = if video { b"avc1" } else { b"mp4a" };
    let sample = stsd.children(8, &[tag])?.require(tag)?;
    ensure!(
        read::<8>(sample.data, 0)? == [0, 0, 0, 0, 0, 0, 0, 1],
        "MP4 样本不能引用外部媒体"
    );
    if video {
        ensure!(
            u16::from_be_bytes(read(sample.data, 24)?) != 0
                && u16::from_be_bytes(read(sample.data, 26)?) != 0,
            "AVC 画面尺寸无效"
        );
        let boxes = sample.children(
            78,
            &[
                b"avcC", b"pasp", b"colr", b"btrt", b"clap", b"fiel", b"gama",
            ],
        )?;
        Ok((avc(boxes.require(b"avcC")?.data)?, None))
    } else {
        ensure!(
            word(sample.data, 8)? == 0 && u16::from_be_bytes(read(sample.data, 16)?) != 0,
            "AAC 音频样本描述无效"
        );
        if rate <= u32::from(u16::MAX) {
            ensure!(
                word(sample.data, 24)? == rate << 16,
                "AAC 样本采样率与媒体时基不符"
            );
        }
        let boxes = sample.children(28, &[b"esds", b"btrt", b"chan"])?;
        Ok((Codec::Aac, Some(aac(boxes.require(b"esds")?, rate)?)))
    }
}
