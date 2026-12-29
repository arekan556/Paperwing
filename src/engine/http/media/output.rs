//! A checkpoint describes only fully committed output. We re-read and hash
//! that prefix before issuing further requests; a partial frame is never reused.
use super::{BODY_LIMIT, transfer};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::SeekFrom,
    path::{Path, PathBuf},
};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    sync::watch,
};

#[derive(Debug, thiserror::Error)]
#[error("已暂停")]
pub(super) struct Paused;

#[derive(Serialize, Deserialize)]
pub(super) struct Checkpoint {
    hls: u8,
    identity: [u8; 32],
    next: usize,
    pub bytes: u64,
    digest: [u8; 32],
    // End decode times are expressed in the respective track's own clock.
    // Keep legacy single-track maps byte-for-byte compatible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ends: Option<[Option<u64>; 2]>,
}

impl Checkpoint {
    fn checksum(&self, digest: &Sha256) -> [u8; 32] {
        let mut digest = digest.clone();
        if let Some(ends) = self.ends {
            digest.update(b"timed-fmp4-v1");
            for end in ends {
                digest.update([u8::from(end.is_some())]);
                digest.update(end.unwrap_or(0).to_be_bytes());
            }
        }
        digest
            .chain_update(self.identity)
            .chain_update(self.bytes.to_be_bytes())
            .chain_update((self.next as u64).to_be_bytes())
            .finalize()
            .into()
    }

    pub(super) fn load(part: &Path) -> Option<Self> {
        let path = transfer::checkpoint(part);
        let m = std::fs::symlink_metadata(&path).ok()?;
        if !m.is_file() || m.len() > 2048 {
            return None;
        }
        let map: Self = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        let file = std::fs::symlink_metadata(part).ok()?;
        let tracks = if map.ends.is_some() { 2 } else { 1 };
        (map.hls == 1
            && file.is_file()
            && map.bytes <= file.len()
            && (1..=32768 * tracks).contains(&map.next)
            && map.bytes >= map.next as u64
            && map.bytes <= (map.next + tracks - 1) as u64 * BODY_LIMIT as u64)
            .then_some(map)
    }
}

pub(super) struct Writer {
    file: File,
    path: PathBuf,
    digest: Sha256,
    saved: Checkpoint,
}

impl Writer {
    pub(super) async fn open(
        part: &Path,
        identity: [u8; 32],
        frames: usize,
        timed: bool,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<Self> {
        ensure!(
            tokio::fs::symlink_metadata(part).await?.is_file(),
            "媒体临时文件无效"
        );
        let mut file = File::options().read(true).write(true).open(part).await?;
        let mut hash = Sha256::new();
        let path = transfer::checkpoint(part);
        if let Some(map) = Checkpoint::load(part)
            .filter(|m| m.identity == identity && m.next <= frames && m.ends.is_some() == timed)
        {
            let mut remaining = map.bytes;
            let mut data = vec![0; 256 * 1024];
            while remaining > 0 {
                if *stop.borrow() {
                    return Err(Paused.into());
                }
                let size = remaining.min(data.len() as u64) as usize;
                file.read_exact(&mut data[..size]).await?;
                hash.update(&data[..size]);
                remaining -= size as u64;
            }
            if map.checksum(&hash) == map.digest {
                file.set_len(map.bytes).await?;
                return Ok(Self {
                    file,
                    path,
                    digest: hash,
                    saved: map,
                });
            }
        }
        match tokio::fs::remove_file(&path).await {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        file.set_len(0).await?;
        file.seek(SeekFrom::Start(0)).await?;
        Ok(Self {
            file,
            path,
            digest: Sha256::new(),
            saved: Checkpoint {
                hls: 1,
                identity,
                next: 0,
                bytes: 0,
                digest: [0; 32],
                ends: timed.then_some([None; 2]),
            },
        })
    }

    pub(super) fn next(&self) -> usize {
        self.saved.next
    }
    pub(super) fn bytes(&self) -> u64 {
        self.saved.bytes
    }

    pub(super) fn ends(&self) -> Option<[Option<u64>; 2]> {
        self.saved.ends
    }

    pub(super) async fn append(
        &mut self,
        bytes: &[u8],
        ends: Option<[Option<u64>; 2]>,
    ) -> Result<()> {
        self.file.write_all(bytes).await?;
        self.digest.update(bytes);
        self.saved.next += 1;
        self.saved.bytes += bytes.len() as u64;
        self.saved.ends = ends;
        self.file.flush().await?;
        self.file.sync_data().await?;
        ensure!(
            self.file.metadata().await?.len() == self.saved.bytes,
            "媒体输出长度错误"
        );
        self.saved.digest = self.saved.checksum(&self.digest);
        let bytes = serde_json::to_vec(&self.saved)?;
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            use std::io::Write;
            let mut tmp =
                tempfile::NamedTempFile::new_in(path.parent().context("无法定位媒体下载目录")?)?;
            tmp.write_all(&bytes)?;
            tmp.as_file().sync_all()?;
            tmp.persist(path)?;
            Ok(())
        })
        .await??;
        Ok(())
    }
}

/// Validate packet/box boundaries rather than trusting a URL suffix or MIME
/// type. An HTTP 200 error page must never be published as a finished movie.
pub(super) fn validate(mut bytes: &[u8], mp4: bool, init: bool) -> Result<()> {
    if !mp4 {
        ensure!(
            !bytes.is_empty()
                && bytes.len().is_multiple_of(188)
                && bytes.as_chunks::<188>().0.iter().all(|p| p[0] == 0x47
                    && p[1] & 0x80 == 0
                    && p[3] & 0xc0 == 0
                    && p[3] & 0x30 != 0),
            "不是完整的未加密 MPEG-TS 数据"
        );
        return Ok(());
    }
    let mut header = false;
    let mut payload = false;
    while !bytes.is_empty() {
        let head = bytes.first_chunk::<8>().context("MP4 数据头不完整")?;
        let mut size = u32::from_be_bytes(head[..4].try_into()?) as u64;
        let mut prefix = 8;
        if size == 1 {
            prefix = 16;
            size = u64::from_be_bytes(
                bytes[8..]
                    .first_chunk::<8>()
                    .copied()
                    .context("MP4 数据头不完整")?,
            );
        }
        ensure!(
            size > prefix && size <= bytes.len() as u64,
            "MP4 数据长度无效"
        );
        let payload_bytes = &bytes[prefix as usize..size as usize];
        match &head[4..8] {
            b"ftyp" if init => header = true,
            b"moov" if init && header => {
                ensure!(
                    !payload_bytes
                        .windows(4)
                        .any(|s| matches!(s, b"pssh" | b"tenc" | b"encv" | b"enca")),
                    "不支持受保护的媒体"
                );
                payload = true;
            }
            b"moof" if !init => {
                ensure!(
                    !payload_bytes.windows(4).any(|s| s == b"senc"),
                    "不支持受保护的媒体"
                );
                header = true;
            }
            b"mdat" if !init && header => {
                header = false;
                payload = true;
            }
            b"pssh" | b"senc" => bail!("不支持受保护的媒体"),
            b"free" | b"styp" | b"prft" | b"sidx" | b"emsg" | b"skip" | b"uuid" => (),
            _ => bail!("不支持的 MP4 分片结构"),
        }
        bytes = &bytes[size as usize..];
    }
    ensure!(payload && (init || !header), "MP4 分片不完整");
    Ok(())
}
