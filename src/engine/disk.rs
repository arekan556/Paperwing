//! Free space on the destination volume, for the current caller.
use crate::model::bytes;
use anyhow::{Result, bail};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[cfg(test)]
tokio::task_local! {
    pub(super) static TEST_FREE: Option<u64>;
}

pub(crate) fn available(path: &Path) -> Option<u64> {
    probe(path).map(|(_, free)| free)
}

// Keep the resolved directory for reporting. A junction may redirect
// C:\Downloads to a different drive or network share.
fn probe(path: &Path) -> Option<(PathBuf, u64)> {
    #[cfg(test)]
    if let Ok(value) = TEST_FREE.try_with(|&value| value) {
        return value.map(|free| (path.to_owned(), free));
    }
    #[cfg(any(windows, unix))]
    {
        use std::io::ErrorKind;
        // A new job may target a directory that does not exist yet. Only
        // ascend missing paths. Never substitute another volume on an I/O
        // or permission error at a mounted directory.
        if !path.is_absolute() {
            return None;
        }
        for parent in path.ancestors() {
            match fs::metadata(parent) {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) if parent == path => continue,
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    // A dangling symlink may later resolve on a different volume.
                    if !matches!(fs::symlink_metadata(parent), Err(e) if e.kind() == ErrorKind::NotFound)
                    {
                        return None;
                    }
                    continue;
                }
                _ => return None,
            }
            let directory = fs::canonicalize(parent).ok()?;
            return volume_free(&directory).map(|free| (directory, free));
        }
    }
    #[cfg(not(any(windows, unix)))]
    let _ = path;
    None
}

#[cfg(unix)]
fn volume_free(directory: &Path) -> Option<u64> {
    use std::{ffi::CString, mem::MaybeUninit, os::unix::ffi::OsStrExt};
    let path = CString::new(directory.as_os_str().as_bytes()).ok()?;
    let mut out = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path is NUL terminated and out is writable for one statvfs.
    if unsafe { libc::statvfs(path.as_ptr(), out.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statvfs initialized the structure on success. Use the blocks
    // available to the calling user, measured in fundamental allocation units.
    let info = unsafe { out.assume_init() };
    let unit = if info.f_frsize > 0 {
        info.f_frsize
    } else {
        info.f_bsize
    };
    #[allow(clippy::unnecessary_cast)]
    (unit > 0).then(|| (info.f_bavail as u64).saturating_mul(unit as u64))
}

#[cfg(windows)]
fn volume_free(directory: &Path) -> Option<u64> {
    use std::{os::windows::ffi::OsStrExt, ptr::null_mut};
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let mut wide: Vec<_> = directory.as_os_str().encode_wide().collect();
    // UNC shares require a trailing backslash.
    if !wide.ends_with(&[b'\\' as u16]) {
        wide.push(b'\\' as u16);
    }
    wide.push(0);
    let mut free = 0;
    // SAFETY: the canonical directory is NUL terminated. The first
    // output reflects this caller's quota, unlike total free space.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, null_mut(), null_mut()) };
    (ok != 0).then_some(free)
}

/// Bytes already occupying this job's own file. Reservations are reusable
/// even before a piece is verified, while holes consume no space.
pub(super) fn allocated(path: &Path, meta: &fs::Metadata) -> u64 {
    #[cfg(windows)]
    {
        use std::os::windows::{ffi::OsStrExt, fs::MetadataExt};
        use windows_sys::Win32::{
            Foundation::{ERROR_SUCCESS, GetLastError, SetLastError},
            Storage::FileSystem::{
                FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_SPARSE_FILE, GetCompressedFileSizeW,
                INVALID_FILE_SIZE,
            },
        };
        if meta.file_attributes() & (FILE_ATTRIBUTE_COMPRESSED | FILE_ATTRIBUTE_SPARSE_FILE) != 0 {
            let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
            let mut high = 0;
            // SAFETY: path came from successful metadata lookup and the high
            // DWORD has valid storage. 0xffffffff is also a valid low DWORD.
            unsafe {
                SetLastError(ERROR_SUCCESS);
                let low = GetCompressedFileSizeW(wide.as_ptr(), &mut high);
                if low != INVALID_FILE_SIZE || GetLastError() == ERROR_SUCCESS {
                    return ((u64::from(high) << 32) | u64::from(low)).min(meta.len());
                }
            }
        }
        // For an ordinary file, set_len has already reserved this space.
        // If the query failed, reject only when even this upper bound
        // on reusable space would be insufficient.
        meta.len()
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            meta.blocks().saturating_mul(512).min(meta.len())
        }
        #[cfg(not(unix))]
        meta.len()
    }
}

pub(crate) fn check(path: &Path, remaining: u64) -> Result<()> {
    if remaining > 0
        && let Some((directory, free)) = probe(path)
        && free < remaining
    {
        use std::path::{Component, Prefix};
        let volume = if let Some(Component::Prefix(prefix)) = directory.components().next()
            && let Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) = prefix.kind()
        {
            format!("{} 盘", char::from(drive).to_ascii_uppercase())
        } else {
            "目标磁盘".to_owned()
        };
        bail!(
            "{volume}空间不足，剩余 {}，本次仍需 {}，还差约 {}，请腾出空间后重试",
            bytes(free),
            bytes(remaining),
            bytes(remaining - free)
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn disk_space_compares_64_bit_bytes_and_allows_an_unknown_volume() {
        let directory = Path::new(r"D:\下载");
        TEST_FREE
            .scope(Some(3_006_477_108), async {
                let message = check(directory, 6_557_558_784).unwrap_err().to_string();
                #[cfg(windows)]
                assert!(message.contains("D 盘"));
                assert!(
                    message.contains("2.8 GB") && message.contains("6.1 GB"),
                    "{message}"
                );
                assert!(check(directory, 3_006_477_108).is_ok());
                assert!(check(directory, 3_006_477_109).is_err());
            })
            .await;
        TEST_FREE
            .scope(None, async {
                assert!(check(directory, u64::MAX).is_ok());
            })
            .await;
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn disk_space_finds_the_volume_for_a_future_subdirectory() -> Result<()> {
        let root = tempfile::tempdir()?;
        let future = root.path().join("未创建").join("下载");
        assert!(available(&future).is_some());
        assert!(!future.exists());
        assert!(available(Path::new("unresolved/path")).is_none());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn disk_space_does_not_assume_the_parent_of_a_dangling_link() -> Result<()> {
        let root = tempfile::tempdir()?;
        let alias = root.path().join("alias");
        std::os::unix::fs::symlink(root.path().join("missing"), &alias)?;
        assert!(available(&alias.join("downloads")).is_none());
        fs::create_dir(root.path().join("missing"))?;
        assert_eq!(
            probe(&alias.join("downloads")).unwrap().0,
            fs::canonicalize(&alias)?
        );
        Ok(())
    }
}
