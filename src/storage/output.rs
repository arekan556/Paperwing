//! A history entry grants permission to remove only the original download.
//! Never follow a replacement link or reopen a checked file by name to delete it.
use anyhow::{Context, Result, ensure};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Stamp {
    // Same tuple as BT's metadata::identity, including the creation time.
    identity: (u64, u64, u64),
    modified: u64,
    len: u64,
    // A 64-bit file index alone is insufficient on ReFS.
    #[cfg(windows)]
    file_id: (u64, u64, u64),
}

impl Stamp {
    pub(crate) fn identity(&self) -> (u64, u64, u64) {
        self.identity
    }

    pub(crate) fn len(&self) -> u64 {
        self.len
    }
}

const CHANGED: &str = "原文件已被替换或修改，已保留本地文件";
const LINKED: &str = "下载路径包含链接或不是普通文件，已保留本地文件";

pub(crate) fn capture(path: &Path) -> Result<Option<Stamp>> {
    inspect(path, None, false)
}

/// Legacy records have no trusted stamp. Only establish absence, never
/// grant a same-name file permission to stand in for the original.
pub(crate) fn missing(path: &Path) -> Result<bool> {
    #[cfg(windows)]
    return Ok(windows::with_file(path, false, |_, _| Ok(()))?.is_none());
    #[cfg(not(windows))]
    Ok(capture(path)?.is_none())
}

pub(crate) fn verify(path: &Path, expected: &Stamp) -> Result<bool> {
    Ok(inspect(path, Some(expected), false)?.is_some())
}

pub(crate) fn remove(path: &Path, expected: &Stamp) -> Result<bool> {
    Ok(inspect(path, Some(expected), true)?.is_some())
}

#[cfg(windows)]
use windows::inspect;

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{
        ffi::OsString,
        fs::File,
        io::{Error, ErrorKind},
        os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
        path::{Component, PathBuf, Prefix},
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE,
        FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
        FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_READ, FILE_TYPE_DISK, FileDispositionInfo,
        FileIdInfo, GetDriveTypeW, GetFileInformationByHandle, GetFileInformationByHandleEx,
        GetFileType, GetVolumeNameForVolumeMountPointW, SetFileInformationByHandle,
    };

    const LOCAL: &str = "只能处理已连接的本地磁盘上的文件";
    const BUSY: &str = "文件或下载目录正在使用或无权访问，请关闭占用程序后重试";

    // Resolve a drive letter once. A drive reassignment during the walk must
    // not redirect later opens to an unchecked directory or network share.
    fn volume(letter: u8) -> Result<PathBuf> {
        let root = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
        let mut guid = [0u16; 64];
        // SAFETY: root is NUL terminated and guid is a writable UTF-16 buffer.
        unsafe {
            // Removable, fixed and RAM disks.
            ensure!(matches!(GetDriveTypeW(root.as_ptr()), 2 | 3 | 6), LOCAL);
            ensure!(
                GetVolumeNameForVolumeMountPointW(
                    root.as_ptr(),
                    guid.as_mut_ptr(),
                    guid.len() as u32,
                ) != 0,
                LOCAL
            );
        }
        let end = guid.iter().position(|&c| c == 0).context(LOCAL)?;
        Ok(OsString::from_wide(&guid[..end]).into())
    }

    fn open(path: &Path, directory: bool, exclusive: bool) -> Result<Option<File>> {
        let mut options = File::options();
        options
            .access_mode(FILE_READ_ATTRIBUTES | FILE_READ_DATA | if exclusive { DELETE } else { 0 })
            .share_mode(if exclusive { 0 } else { FILE_SHARE_READ })
            .custom_flags(
                FILE_FLAG_OPEN_REPARSE_POINT
                    | if directory {
                        FILE_FLAG_BACKUP_SEMANTICS
                    } else {
                        0
                    },
            );
        match options.open(path) {
            Ok(file) => Ok(Some(file)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).context(BUSY),
        }
    }

    fn info(file: &File, directory: bool) -> Result<BY_HANDLE_FILE_INFORMATION> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file owns the live handle and info is a writable output buffer.
        unsafe {
            ensure!(GetFileType(file.as_raw_handle()) == FILE_TYPE_DISK, LOCAL);
            ensure!(
                GetFileInformationByHandle(file.as_raw_handle(), &mut info) != 0,
                "无法确认本地文件身份"
            );
        }
        ensure!(
            info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_OFFLINE) == 0
                && (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) == directory
                && (directory || info.nNumberOfLinks == 1),
            LINKED
        );
        Ok(info)
    }

    fn stamp(file: &File, info: &BY_HANDLE_FILE_INFORMATION) -> Result<Stamp> {
        let mut id = FILE_ID_INFO::default();
        // SAFETY: FileIdInfo expects precisely this structure on a live handle.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                (&raw mut id).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        };
        ensure!(
            ok != 0 && id.FileId.Identifier != [0; 16],
            "无法确认本地文件标识"
        );
        let full = u128::from_le_bytes(id.FileId.Identifier);
        let pair = |hi: u32, lo: u32| u64::from(hi) << 32 | u64::from(lo);
        Ok(Stamp {
            identity: (
                u64::from(info.dwVolumeSerialNumber),
                pair(info.nFileIndexHigh, info.nFileIndexLow),
                pair(
                    info.ftCreationTime.dwHighDateTime,
                    info.ftCreationTime.dwLowDateTime,
                ),
            ),
            modified: pair(
                info.ftLastWriteTime.dwHighDateTime,
                info.ftLastWriteTime.dwLowDateTime,
            ),
            len: pair(info.nFileSizeHigh, info.nFileSizeLow),
            file_id: (id.VolumeSerialNumber, full as u64, (full >> 64) as u64),
        })
    }

    pub(super) fn with_file<T>(
        path: &Path,
        exclusive: bool,
        action: impl FnOnce(&File, &BY_HANDLE_FILE_INFORMATION) -> Result<T>,
    ) -> Result<Option<T>> {
        crate::model::validate_directory(path)?;
        let mut parts = path.components();
        let Some(Component::Prefix(prefix)) = parts.next() else {
            anyhow::bail!(LOCAL)
        };
        let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
            anyhow::bail!(LOCAL)
        };
        ensure!(
            parts.next() == Some(Component::RootDir)
                && path.file_name().is_some()
                && !path.as_os_str().as_encoded_bytes().ends_with(b"\\")
                && !path.as_os_str().as_encoded_bytes().ends_with(b"/")
                && !path.as_os_str().as_encoded_bytes().ends_with(b"."),
            LOCAL
        );
        let mut current = volume(letter)?;
        // Keep every parent open without write/delete sharing through the
        // disposition call. Check each component before opening its child.
        let mut parents = Vec::new();
        let mut parts = parts.peekable();
        while let Some(part) = parts.next() {
            ensure!(matches!(part, Component::Normal(_)), LOCAL);
            current.push(part);
            if parts.peek().is_none() {
                break;
            }
            let Some(parent) = open(&current, true, false)? else {
                return Ok(None);
            };
            info(&parent, true)?;
            parents.push(parent);
        }
        let Some(file) = open(&current, false, exclusive)? else {
            return Ok(None);
        };
        let info = info(&file, false)?;
        action(&file, &info).map(Some)
    }

    pub(super) fn inspect(
        path: &Path,
        expected: Option<&Stamp>,
        delete: bool,
    ) -> Result<Option<Stamp>> {
        with_file(path, expected.is_some(), |file, info| {
            let actual = stamp(file, info)?;
            let Some(expected) = expected else {
                return Ok(actual);
            };
            ensure!(&actual == expected, CHANGED);
            ensure!(
                info.dwFileAttributes & FILE_ATTRIBUTE_READONLY == 0,
                "文件为只读，已保留本地文件"
            );
            if delete {
                let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
                // SAFETY: the same exclusively held, verified file has DELETE
                // access. The disposition takes effect as its handle closes.
                let ok = unsafe {
                    SetFileInformationByHandle(
                        file.as_raw_handle(),
                        FileDispositionInfo,
                        (&raw const disposition).cast(),
                        size_of::<FILE_DISPOSITION_INFO>() as u32,
                    )
                };
                if ok == 0 {
                    return Err(Error::last_os_error())
                        .context("无法删除本地文件，请检查文件权限或占用情况");
                }
            }
            Ok(actual)
        })
    }
}

#[cfg(unix)]
fn inspect(path: &Path, expected: Option<&Stamp>, delete: bool) -> Result<Option<Stamp>> {
    use std::{fs, io::ErrorKind, os::unix::fs::MetadataExt, path::Component, time::UNIX_EPOCH};
    ensure!(
        path.is_absolute()
            && path.file_name().is_some()
            && !path.components().any(|c| c == Component::ParentDir),
        LINKED
    );
    let mut current = std::path::PathBuf::new();
    for part in path.components() {
        current.push(part);
        let meta = match fs::symlink_metadata(&current) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).context("无法确认本地文件身份"),
        };
        #[cfg(target_os = "macos")]
        let meta = crate::macos_paths::system_directory(&current, meta)?;
        if current != path {
            ensure!(meta.is_dir(), LINKED);
            continue;
        }
        ensure!(meta.is_file() && meta.nlink() == 1, LINKED);
        let created = meta
            .created()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok());
        let actual = Stamp {
            identity: (
                meta.dev(),
                meta.ino(),
                created.map_or(0, |d| d.as_nanos() as u64),
            ),
            modified: meta
                .modified()?
                .duration_since(UNIX_EPOCH)?
                .as_nanos()
                .try_into()?,
            len: meta.len(),
        };
        ensure!(expected.is_none_or(|s| s == &actual), CHANGED);
        // No portable unlink-by-handle. Do not risk unlinking a substitution.
        ensure!(!delete, "当前系统不支持安全删除，已保留本地文件");
        return Ok(Some(actual));
    }
    anyhow::bail!(LINKED)
}

#[cfg(not(any(windows, unix)))]
fn inspect(_: &Path, _: Option<&Stamp>, _: bool) -> Result<Option<Stamp>> {
    anyhow::bail!("当前系统不支持安全校验本地文件")
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{
        fs::{self, File, FileTimes},
        os::windows::fs::{FileTimesExt, symlink_dir},
        time::{Duration, SystemTime},
    };

    fn saved(path: &Path) -> Result<Stamp> {
        capture(path)?.context("缺少测试文件")
    }

    fn refuses(path: &Path, expected: &Stamp) {
        assert!(verify(path, expected).is_err());
        assert!(remove(path, expected).is_err());
    }

    #[test]
    fn rename_and_persistence_keep_identity_and_missing_is_idempotent() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let part = tmp.path().join(".peregrine-falcon-test.part");
        let path = tmp.path().join("新文件.bin");
        fs::write(&part, b"data")?;
        let stamp = saved(&part)?;
        assert_eq!(stamp.len(), 4);
        let restored: Stamp = serde_json::from_slice(&serde_json::to_vec(&stamp)?)?;
        fs::rename(&part, &path)?;
        assert_eq!(saved(&path)?, restored);
        assert!(!missing(&path)?);
        assert!(verify(&path, &stamp)?);
        assert!(remove(&path, &stamp)?);
        assert!(!path.try_exists()?);
        assert!(capture(&path)?.is_none());
        assert!(missing(&path)?);
        assert!(!verify(&path, &stamp)?);
        assert!(!remove(&path, &stamp)?);
        assert!(!remove(&tmp.path().join("missing").join("file"), &stamp)?);
        Ok(())
    }

    #[test]
    fn refuses_replacement_with_equal_times_and_size() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("file");
        fs::write(&path, b"data")?;
        let original = saved(&path)?;
        let meta = fs::metadata(&path)?;
        fs::rename(&path, tmp.path().join("original"))?;
        fs::write(&path, b"mine")?;
        let times = FileTimes::new()
            .set_modified(meta.modified()?)
            .set_created(meta.created()?);
        File::options().write(true).open(&path)?.set_times(times)?;
        let replacement = saved(&path)?;
        assert_ne!(original.identity(), replacement.identity());
        assert_eq!(original.modified, replacement.modified);
        assert_eq!(original.identity().2, replacement.identity().2);
        refuses(&path, &original);
        assert_eq!(fs::read(path)?, b"mine");
        Ok(())
    }

    #[test]
    fn refuses_edits_even_at_equal_size_or_equal_mtime() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("file");
        fs::write(&path, b"data")?;
        let original = saved(&path)?;
        let modified = fs::metadata(&path)?.modified()?;
        fs::write(&path, b"edit")?;
        File::options()
            .write(true)
            .open(&path)?
            .set_modified(SystemTime::now() + Duration::from_secs(10))?;
        assert_eq!(saved(&path)?.identity(), original.identity());
        refuses(&path, &original);
        fs::write(&path, b"more edits")?;
        File::options()
            .write(true)
            .open(&path)?
            .set_modified(modified)?;
        refuses(&path, &original);
        assert_eq!(fs::read(path)?, b"more edits");
        Ok(())
    }

    #[test]
    fn permits_shared_read_only_during_capture_and_rejects_in_use_files() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("data");
        fs::write(&path, b"local")?;
        let reader = File::open(&path)?;
        let stamp = saved(&path)?;
        refuses(&path, &stamp);
        drop(reader);
        let writer = File::options().write(true).open(&path)?;
        assert!(capture(&path).is_err());
        assert!(missing(&path).is_err());
        refuses(&path, &stamp);
        drop(writer);
        assert_eq!(fs::read(path)?, b"local");
        Ok(())
    }

    #[test]
    fn refuses_hard_links_directories_and_readonly_files() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("data");
        fs::write(&path, b"local")?;
        let stamp = saved(&path)?;
        let alias = tmp.path().join("other");
        fs::hard_link(&path, &alias)?;
        assert!(capture(&path).is_err());
        refuses(&path, &stamp);
        assert_eq!(fs::read(&alias)?, b"local");
        fs::remove_file(alias)?;
        let original = fs::metadata(&path)?.permissions();
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&path, readonly)?;
        refuses(&path, &stamp);
        assert!(fs::metadata(&path)?.permissions().readonly());
        fs::set_permissions(&path, original)?;
        fs::rename(&path, tmp.path().join("original"))?;
        fs::create_dir(&path)?;
        assert!(capture(&path).is_err());
        refuses(&path, &stamp);
        assert!(path.is_dir());
        Ok(())
    }

    #[test]
    fn linked_parent_cannot_redirect_deletion() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let folder = tmp.path().join("folder");
        let other = tmp.path().join("other");
        fs::create_dir(&folder)?;
        let path = folder.join("file");
        fs::write(&path, b"data")?;
        let stamp = saved(&path)?;
        fs::rename(&folder, &other)?;
        if let Err(error) = symlink_dir(&other, &folder) {
            if error.raw_os_error() == Some(1314) {
                // Windows may require Developer Mode to create symlinks.
                return Ok(());
            }
            return Err(error.into());
        }
        assert!(capture(&path).is_err());
        refuses(&path, &stamp);
        assert_eq!(fs::read(other.join("file"))?, b"data");
        Ok(())
    }

    #[test]
    fn rejects_device_stream_and_parent_paths_before_lookup() {
        for path in [
            r"relative.bin",
            r"\\server\share\data",
            r"\\?\UNC\server\share\data",
            r"\\.\C:\data",
            r"\\?\GLOBALROOT\Device\HarddiskVolume1\data",
            r"C:\dir\..\data",
            r"C:\dir\data:stream",
            r"C:\dir\LPT1.txt",
        ] {
            assert!(capture(Path::new(path)).is_err(), "{path}");
            assert!(missing(Path::new(path)).is_err(), "{path}");
        }
    }

    #[test]
    fn accepts_long_local_paths_in_both_forms() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let folder = tmp.path().join("a".repeat(140)).join("b".repeat(140));
        fs::create_dir_all(&folder)?;
        let path = folder.join("文件");
        fs::write(&path, [])?;
        let stamp = saved(&path)?;
        let verbatim = fs::canonicalize(&path)?;
        assert_eq!(stamp, saved(&verbatim)?);
        assert!(remove(&verbatim, &stamp)?);
        assert!(folder.is_dir());
        assert!(!path.try_exists()?);
        Ok(())
    }
}
