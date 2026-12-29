//! Open requested files exclusively at admission, including for a full transfer.
//! Keep skipped paths completely outside the filesystem API.
//! A piece can straddle a file boundary, so the bytes on the unselected
//! side are retained in anonymous scratch storage for hash verification.
use super::metadata;
use anyhow::{Context, Result, ensure};
use librqbit::{
    ManagedTorrentShared, TorrentMetadata,
    storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt, TorrentStorage},
};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{ErrorKind, IoSlice, Read, Seek, SeekFrom, Write},
    ops::Range,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

#[derive(Clone)]
pub(super) struct Selection {
    pub folder: PathBuf,
    pub indices: Option<Vec<usize>>,
    pub outputs: Arc<Mutex<metadata::Outputs>>,
}

impl Selection {
    pub fn outputs(&self) -> Result<MutexGuard<'_, metadata::Outputs>> {
        self.outputs
            .lock()
            .map_err(|_| anyhow::anyhow!("无法校验 BT 文件身份"))
    }

    fn open_output(&self, id: usize, relative: &Path, len: u64) -> Result<File> {
        let mut path = self.folder.clone();
        let mut components = relative.components().peekable();
        while let Some(part) = components.next() {
            let Component::Normal(name) = part else {
                anyhow::bail!("种子文件路径无效");
            };
            path.push(name);
            if components.peek().is_none() {
                return match File::options()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(&path)
                {
                    Ok(file) => {
                        self.outputs()?.created(id, path, &file)?;
                        Ok(file)
                    }
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                        self.outputs()?.reopen(id, path, len)
                    }
                    Err(e) => Err(e.into()),
                };
            }
            match fs::create_dir(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    let entry = fs::symlink_metadata(&path)?;
                    ensure!(
                        entry.is_dir() && !metadata::linked(&entry),
                        "种子目录无效或含链接"
                    );
                }
                Err(e) => return Err(e.into()),
            }
        }
        anyhow::bail!("种子路径为空")
    }
}

impl StorageFactory for Selection {
    type Storage = SelectedFiles;
    fn create(&self, _: &ManagedTorrentShared, _: &TorrentMetadata) -> Result<SelectedFiles> {
        Ok(SelectedFiles {
            plan: self.clone(),
            data: Mutex::new(None),
        })
    }
    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

pub(super) struct SelectedFiles {
    plan: Selection,
    data: Mutex<Option<Files>>,
}

struct Output {
    file: Option<File>,
    start: u64,
    len: u64,
}

struct Files {
    outputs: Vec<Output>,
    piece_size: u64,
    scratch: Option<File>,
    // Compact piece indices prevent a skipped 100 GB file from producing a
    // 100 GB scratch file when only its last few bytes are needed.
    pieces: HashMap<u64, u64>,
}

impl Files {
    fn access(
        &mut self,
        id: usize,
        offset: u64,
        len: usize,
        writing: bool,
        mut transfer: impl FnMut(&mut File, Range<usize>) -> std::io::Result<()>,
    ) -> Result<()> {
        let output = self.outputs.get_mut(id).context("种子文件编号无效")?;
        ensure!(
            offset <= output.len && len as u64 <= output.len - offset,
            "BT 文件读写越界"
        );
        if let Some(file) = &mut output.file {
            file.seek(SeekFrom::Start(offset))?;
            transfer(file, 0..len)?;
            return Ok(());
        }
        // Two adjacent pieces may have arrived out of order and occupy
        // nonadjacent slots. Never let an operation run into the next slot.
        let mut done = 0;
        while done < len {
            let position = output.start + offset + done as u64;
            let piece = position / self.piece_size;
            let within = position % self.piece_size;
            let count = self.pieces.len() as u64;
            let slot = if writing {
                if self.scratch.is_none() {
                    self.scratch = Some(tempfile::tempfile()?);
                }
                *self.pieces.entry(piece).or_insert(count)
            } else {
                *self.pieces.get(&piece).context("尚未下载跨文件分片")?
            };
            let file = self.scratch.as_mut().context("分片缓存不可用")?;
            file.seek(SeekFrom::Start(slot * self.piece_size + within))?;
            let end = done + (len - done).min((self.piece_size - within) as usize);
            transfer(file, done..end)?;
            done = end;
        }
        Ok(())
    }
}

impl SelectedFiles {
    fn lock(&self) -> Result<MutexGuard<'_, Option<Files>>> {
        self.data
            .lock()
            .map_err(|_| anyhow::anyhow!("BT 文件读写失败"))
    }
}

impl TorrentStorage for SelectedFiles {
    fn init(&mut self, _: &ManagedTorrentShared, metadata: &TorrentMetadata) -> Result<()> {
        let mut outputs = Vec::with_capacity(metadata.file_infos.len());
        self.plan.outputs()?.check_folder(&self.plan.folder)?;
        for (id, info) in metadata.file_infos.iter().enumerate() {
            let selected = self
                .plan
                .indices
                .as_ref()
                .is_none_or(|ids| ids.binary_search(&id).is_ok());
            let file = if selected && !info.attrs.padding {
                Some(
                    self.plan
                        .open_output(id, &info.relative_filename, info.len)?,
                )
            } else {
                None
            };
            outputs.push(Output {
                file,
                start: info.offset_in_torrent,
                len: info.len,
            });
        }
        *self.lock()? = Some(Files {
            outputs,
            piece_size: metadata.lengths().default_piece_length().into(),
            scratch: None,
            pieces: HashMap::new(),
        });
        Ok(())
    }

    fn pread_exact(&self, id: usize, offset: u64, buf: &mut [u8]) -> Result<()> {
        if !buf.is_empty() {
            self.lock()?.as_mut().context("BT 任务已停止")?.access(
                id,
                offset,
                buf.len(),
                false,
                |file, part| file.read_exact(&mut buf[part]),
            )?;
        }
        Ok(())
    }
    fn pwrite_all(&self, id: usize, offset: u64, buf: &[u8]) -> Result<()> {
        self.pwrite_all_vectored(id, offset, [IoSlice::new(buf), IoSlice::new(&[])])?;
        Ok(())
    }
    fn pwrite_all_vectored(
        &self,
        id: usize,
        offset: u64,
        [first, second]: [IoSlice<'_>; 2],
    ) -> Result<usize> {
        // Validate both halves of a split receive buffer before writing either.
        let len = first.len() + second.len();
        if len > 0 {
            self.lock()?.as_mut().context("BT 任务已停止")?.access(
                id,
                offset,
                len,
                true,
                |file, part| {
                    if part.start < first.len() {
                        file.write_all(&first[part.start..part.end.min(first.len())])?;
                    }
                    if part.end > first.len() {
                        let start = part.start.saturating_sub(first.len());
                        file.write_all(&second[start..part.end - first.len()])?;
                    }
                    Ok(())
                },
            )?;
        }
        Ok(len)
    }
    fn ensure_file_length(&self, id: usize, len: u64) -> Result<()> {
        let files = self.lock()?;
        let output = files
            .as_ref()
            .context("BT 任务已停止")?
            .outputs
            .get(id)
            .context("种子文件编号无效")?;
        ensure!(len == output.len, "种子文件长度不一致");
        let file = output.file.as_ref().context("不能写入未选中的文件")?;
        ensure!(file.metadata()?.len() <= len, "BT 文件已被替换");
        file.set_len(len)?;
        Ok(())
    }
    // Removing a task never removes user data.
    fn remove_file(&self, _: usize, _: &Path) -> Result<()> {
        Ok(())
    }
    fn remove_directory_if_empty(&self, _: &Path) -> Result<()> {
        Ok(())
    }
    fn take(&self) -> Result<Box<dyn TorrentStorage>> {
        let data = self.lock()?.take().context("BT 任务已停止")?;
        Ok(Box::new(Self {
            plan: self.plan.clone(),
            data: Mutex::new(Some(data)),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_transfer_refuses_replacement_and_linked_resume_targets() -> Result<()> {
        let root = tempfile::tempdir()?;
        let plan = Selection {
            folder: root.path().to_owned(),
            indices: None,
            outputs: Arc::new(Mutex::new(metadata::Outputs::new(root.path())?)),
        };
        let path = Path::new("files/a.bin");
        assert!(plan.open_output(0, Path::new("../outside"), 3).is_err());
        plan.open_output(0, path, 3)?.write_all(b"abc")?;
        assert!(plan.open_output(1, path, 3).is_err());
        assert!(plan.open_output(0, path, 2).is_err());
        plan.open_output(0, path, 3)?;
        fs::hard_link(root.path().join(path), root.path().join("link"))?;
        assert!(plan.open_output(0, path, 3).is_err());
        assert_eq!(fs::read(root.path().join(path))?, b"abc");
        Ok(())
    }

    #[test]
    fn out_of_order_shared_pieces_keep_wire_offsets_and_file_boundaries() -> Result<()> {
        let root = tempfile::tempdir()?;
        let plan = Selection {
            folder: root.path().to_owned(),
            indices: Some(vec![1]),
            outputs: Arc::new(Mutex::new(metadata::Outputs::new(root.path())?)),
        };
        let storage = SelectedFiles {
            data: Mutex::new(Some(Files {
                outputs: vec![
                    Output {
                        file: None,
                        start: 0,
                        len: 1,
                    },
                    Output {
                        file: Some(plan.open_output(1, Path::new("selected"), 2)?),
                        start: 1,
                        len: 2,
                    },
                    Output {
                        file: None,
                        start: 3,
                        len: 5,
                    },
                ],
                piece_size: 4,
                scratch: None,
                pieces: HashMap::new(),
            })),
            plan,
        };
        let mut bytes = [0; 8];
        assert!(storage.pread_exact(2, 1, &mut bytes[4..]).is_err());
        storage.pwrite_all(2, 1, b"efgh")?;
        storage.pwrite_all(0, 0, b"a")?;
        storage.pwrite_all_vectored(1, 0, [IoSlice::new(b"b"), IoSlice::new(b"c")])?;
        storage.pwrite_all_vectored(2, 0, [IoSlice::new(b"d"), IoSlice::new(b"e")])?;
        assert!(
            storage
                .pwrite_all_vectored(1, 1, [IoSlice::new(b"x"), IoSlice::new(b"y")])
                .is_err()
        );
        assert!(storage.pwrite_all(1, 1, b"cd").is_err());
        assert!(storage.pwrite_all(2, 5, b"x").is_err());
        let active = storage.take()?;
        assert!(storage.pwrite_all(1, 0, b"x").is_err());
        active.pread_exact(0, 0, &mut bytes[..1])?;
        active.pread_exact(1, 0, &mut bytes[1..3])?;
        active.pread_exact(2, 0, &mut bytes[3..])?;
        assert_eq!(&bytes, b"abcdefgh");
        assert_eq!(fs::read(root.path().join("selected"))?, b"bc");
        assert_eq!(fs::read_dir(root.path())?.count(), 1);
        Ok(())
    }
}
