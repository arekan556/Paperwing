//! Track ordering and validation for media with separate initializers.
use super::{Control, Job, Resource, mux, plan::Plan, receive};
use anyhow::{Context, Result};
use reqwest::Client;
use sha2::{Digest, Sha256};
use std::borrow::Cow;

/// One independently committed playlist item, possibly many samples.
pub(super) struct Frame<'a> {
    pub resource: &'a Resource,
    pub video: bool,
}

/// Preserve order within each track. Without explicit segment times (some
/// SegmentList manifests) spread both tracks by their relative segment counts.
/// Sample timestamps come exclusively from the validated MP4 fragments.
pub(super) fn frames(plan: &Plan) -> Vec<Frame<'_>> {
    let primary = &plan.clip;
    let audio = plan.audio.as_deref();
    let Some(audio) = audio else {
        return primary
            .items
            .iter()
            .skip(usize::from(plan.dash_video.is_some()))
            .map(|resource| Frame {
                resource,
                video: true,
            })
            .collect();
    };
    let (v, a) = (&primary.items[1..], &audio.items[1..]);
    let timed = primary.starts_us.len() == v.len() && audio.starts_us.len() == a.len();
    let mut result = Vec::with_capacity(v.len() + a.len());
    let (mut i, mut j) = (0usize, 0usize);
    while i < v.len() || j < a.len() {
        let video = j == a.len()
            || (i < v.len()
                && if timed {
                    primary.starts_us[i] <= audio.starts_us[j]
                } else {
                    i * a.len() <= j * v.len()
                });
        let resource = if video {
            i += 1;
            &v[i - 1]
        } else {
            j += 1;
            &a[j - 1]
        };
        result.push(Frame { resource, video });
    }
    result
}

pub(super) enum Tracks {
    Single(mux::Single, Option<u64>),
    Paired(mux::Mux),
}

impl Tracks {
    pub(super) fn restore(&mut self, ends: [Option<u64>; 2]) {
        match self {
            Self::Single(_, last) => *last = ends[0],
            Self::Paired(mux) => mux.restore(ends),
        }
    }

    pub(super) fn ends(&self) -> [Option<u64>; 2] {
        match self {
            Self::Single(_, last) => [*last, None],
            Self::Paired(mux) => mux.ends(),
        }
    }

    pub(super) fn fragment<'a>(
        &mut self,
        video: bool,
        seq: u32,
        data: &'a [u8],
    ) -> Result<Cow<'a, [u8]>> {
        match self {
            Self::Single(track, last) => {
                *last = Some(track.fragment(*last, seq, data)?);
                Ok(Cow::Borrowed(data))
            }
            Self::Paired(mux) => Ok(Cow::Owned(mux.fragment(video, seq, data)?)),
        }
    }

    pub(super) fn finish(&self) -> Result<()> {
        match self {
            Self::Single(track, last) => track.finish(*last),
            Self::Paired(mux) => mux.finish(),
        }
    }
}

pub(super) async fn prepare(
    client: &Client,
    job: &Job,
    control: &Control,
    plan: &Plan,
) -> Result<([u8; 32], Tracks, Vec<u8>)> {
    // Fetch sequentially so a one-connection job never exceeds its cap.
    // Re-read on resume to recover track descriptors and bind every original
    // init body to the checkpoint before touching the staging file.
    let mut primary = receive(client, job, control, &plan.clip.items[0])
        .await
        .context("读取媒体初始化片失败")?;
    let mut hash = Sha256::new()
        .chain_update(b"timed-fmp4-v1")
        .chain_update(plan.identity)
        .chain_update(Sha256::digest(&primary.data));
    let (tracks, header) = if let Some(audio) = &plan.audio {
        let audio = receive(client, job, control, &audio.items[0])
            .await
            .context("读取音频初始化片失败")?;
        hash.update(Sha256::digest(&audio.data));
        let (mux, header) = mux::init(&primary.data, &audio.data)?;
        (Tracks::Paired(mux), header)
    } else {
        let video = plan.dash_video.context("DASH 缺少轨道类型")?;
        let single = mux::validate_init(&primary.data, video)?;
        primary.commit(0);
        (
            Tracks::Single(single, None),
            std::mem::take(&mut primary.data),
        )
    };
    Ok((hash.finalize().into(), tracks, header))
}
