//! A durable part is a complete, verified eD2k data part. Never infer
//! completion from a sparse file's length or trust the map at publication.
use super::super::{Progress, transfer::checkpoint};
use crate::ed2k::{FileLink, PART_SIZE, part_hash, root_matches};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering::Relaxed},
};
use tempfile::NamedTempFile;
use tokio::{
    io::{AsyncSeekExt, AsyncWriteExt},
    sync::watch,
    task::spawn_blocking,
};

// Fixed-width v1: magic, size, root, N data hashes, N bytes of 0/1 flags.
// The link supplies N. No count or offset is read from untrusted storage.
const MAGIC: &[u8; 8] = b"PFED2K01";
const HEADER: usize = 32;
const MAX_MAP: usize = 512 * 1024;

fn regular(path: &Path, write: bool) -> Result<Option<File>> {
    let before = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    ensure!(before.is_file(), "电驴临时文件或断点不是普通文件");
    let mut options = File::options();
    options.read(true).write(write);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        if write {
            options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        }
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "电驴临时文件或断点无效");
    #[cfg(windows)]
    {
        use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file owns the open handle and info is a writable output buffer.
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
        ensure!(
            ok != 0
                && info.nNumberOfLinks == 1
                && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "电驴临时文件或断点已被链接"
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.nlink() == 1 && (meta.dev(), meta.ino()) == (before.dev(), before.ino()),
            "电驴临时文件或断点已被链接或替换"
        );
    }
    Ok(Some(file))
}

#[derive(Clone)]
struct Map {
    part: PathBuf,
    link: FileLink,
    hashes: Arc<[[u8; 16]]>,
    have: Vec<u8>,
}

impl Map {
    fn load(part: &Path, link: &FileLink) -> Result<Self> {
        let count = usize::try_from(link.size.div_ceil(PART_SIZE))?;
        ensure!(
            (1..=(MAX_MAP - HEADER) / 17).contains(&count),
            "电驴分块数无效"
        );
        let mut map = Self {
            part: part.to_owned(),
            link: link.clone(),
            hashes: Arc::default(),
            have: vec![0; count],
        };
        let Some(file) = regular(&checkpoint(part), false)? else {
            return Ok(map);
        };
        let expected = HEADER + count * 17;
        if file.metadata()?.len() != expected as u64 {
            return Ok(map);
        }
        let mut raw = Vec::with_capacity(expected);
        file.take(expected as u64 + 1).read_to_end(&mut raw)?;
        if raw.len() != expected
            || &raw[..8] != MAGIC
            || raw[8..16] != link.size.to_le_bytes()
            || raw[16..HEADER] != link.hash
        {
            return Ok(map);
        }
        let (hashes, have) = raw[HEADER..].split_at(count * 16);
        let hashes = hashes.as_chunks::<16>().0;
        if have.iter().all(|&v| v <= 1) && root_matches(link, hashes) {
            map.hashes = hashes.into();
            map.have.copy_from_slice(have);
        }
        Ok(map)
    }

    fn persist(&self) -> Result<()> {
        let path = checkpoint(&self.part);
        // Refuse a newly substituted link. The subsequent rename replaces the
        // directory entry atomically and never opens the old map for writing.
        drop(regular(&path, false)?);
        let dir = path.parent().context("电驴断点目录无效")?;
        let mut temp = NamedTempFile::new_in(dir)?;
        temp.write_all(MAGIC)?;
        temp.write_all(&self.link.size.to_le_bytes())?;
        temp.write_all(&self.link.hash)?;
        temp.write_all(self.hashes.as_flattened())?;
        temp.write_all(&self.have)?;
        temp.as_file().sync_all()?;
        temp.persist(&path).context("无法保存电驴断点")?;
        #[cfg(unix)]
        File::open(dir)?.sync_all()?;
        Ok(())
    }

    fn bounds(&self, index: usize) -> (u64, u64) {
        let start = index as u64 * PART_SIZE;
        (start, (start + PART_SIZE).min(self.link.size))
    }

    fn done(&self, file_len: u64) -> u64 {
        self.have
            .iter()
            .enumerate()
            .filter_map(|(index, &saved)| {
                let (start, end) = self.bounds(index);
                (saved == 1 && end <= file_len).then_some(end - start)
            })
            .sum()
    }

    fn verify(&mut self, file: &mut File, cancel: &watch::Receiver<bool>) -> Result<()> {
        let before = file.metadata()?;
        let mut dirty = false;
        let mut bytes = Vec::new();
        for index in 0..self.have.len() {
            ensure!(!*cancel.borrow(), "已暂停");
            if self.have[index] == 0 {
                continue;
            }
            let (start, end) = self.bounds(index);
            if end <= before.len() {
                bytes.resize((end - start) as usize, 0);
                file.seek(SeekFrom::Start(start))?;
                file.read_exact(&mut bytes)?;
                if part_hash(&bytes) == self.hashes[index] {
                    continue;
                }
            }
            self.have[index] = 0;
            dirty = true;
        }
        ensure!(!*cancel.borrow(), "已暂停");
        let after = file.metadata()?;
        ensure!(
            before.len() == after.len() && before.modified()? == after.modified()?,
            "电驴临时文件在校验时发生变化"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let current = fs::symlink_metadata(&self.part)?;
            ensure!(
                current.nlink() == 1
                    && (current.dev(), current.ino()) == (after.dev(), after.ino()),
                "电驴临时文件已被替换"
            );
        }
        if dirty {
            self.persist()?;
        }
        Ok(())
    }
}

/// A bounded queue estimate only. Resuming and publishing both reread data.
pub(super) fn progress(part: &Path, link: &FileLink) -> u64 {
    let Some(file) = regular(part, false).ok().flatten() else {
        return 0;
    };
    match (file.metadata(), Map::load(part, link)) {
        (Ok(meta), Ok(map)) if meta.len() <= link.size => map.done(meta.len()),
        _ => 0,
    }
}

pub(super) struct Store {
    file: Option<tokio::fs::File>,
    map: Map,
}

impl Store {
    pub async fn open(
        part: &Path,
        link: &FileLink,
        progress: &Progress,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Self> {
        let (part, link, cancel) = (part.to_owned(), link.clone(), cancel.clone());
        let (file, map) = spawn_blocking(move || -> Result<_> {
            ensure!(!*cancel.borrow(), "已暂停");
            let mut file = regular(&part, true)?.context("电驴临时文件不存在")?;
            let mut map = Map::load(&part, &link)?;
            map.verify(&mut file, &cancel)?;
            if file.metadata()?.len() > link.size {
                file.set_len(link.size)?;
                file.sync_data()?;
            }
            Ok((file, map))
        })
        .await??;
        progress.done.store(map.done(map.link.size), Relaxed);
        Ok(Self {
            file: Some(tokio::fs::File::from_std(file)),
            map,
        })
    }

    pub fn has(&self, index: usize) -> bool {
        self.map.have.get(index) == Some(&1)
    }

    pub fn complete(&self) -> bool {
        self.map.have.iter().all(|&v| v == 1)
    }

    pub async fn write(
        &mut self,
        index: usize,
        bytes: &[u8],
        hashes: Option<&[[u8; 16]]>,
        progress: &Progress,
    ) -> Result<()> {
        ensure!(self.map.have.get(index) == Some(&0), "电驴分块重复或越界");
        let (start, end) = self.map.bounds(index);
        ensure!(bytes.len() as u64 == end - start, "电驴分块长度不符");
        let mut next = self.map.clone();
        let hashes = if next.link.size < PART_SIZE {
            std::slice::from_ref(&next.link.hash)
        } else {
            hashes.context("缺少电驴分块哈希表")?
        };
        // The caller already verified the payload against this peer's hash.
        // Persist only real parts, excluding an optional terminal empty part.
        if next.hashes.is_empty() {
            ensure!(root_matches(&next.link, hashes), "电驴分块哈希表无效");
            next.hashes = hashes[..next.have.len()].into();
        } else {
            ensure!(
                hashes.get(index) == Some(&next.hashes[index]),
                "电驴分块哈希冲突"
            );
        }
        let file = self.file.as_mut().context("电驴临时文件已关闭")?;
        file.seek(SeekFrom::Start(start)).await?;
        file.write_all(bytes).await?;
        file.flush().await?;
        file.sync_data().await?;
        next.have[index] = 1;
        self.map = spawn_blocking(move || -> Result<_> {
            next.persist()?;
            Ok(next)
        })
        .await??;
        progress
            .done
            .store(self.map.done(self.map.link.size), Relaxed);
        Ok(())
    }

    pub async fn finish(&mut self, cancel: &watch::Receiver<bool>) -> Result<()> {
        ensure!(self.complete(), "电驴文件仍有缺失分块");
        let mut file = self
            .file
            .take()
            .context("电驴临时文件已关闭")?
            .into_std()
            .await;
        let mut map = self.map.clone();
        let cancel = cancel.clone();
        self.map = spawn_blocking(move || -> Result<_> {
            file.sync_all()?;
            map.verify(&mut file, &cancel)?;
            ensure!(file.metadata()?.len() == map.link.size, "电驴文件大小不符");
            Ok(map)
        })
        .await??;
        ensure!(self.complete(), "电驴文件校验失败，已作废损坏的分块");
        Ok(())
    }
}

#[cfg(test)]
mod tests;
