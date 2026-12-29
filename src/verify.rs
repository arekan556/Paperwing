//! Read-only checks of a single local file. Never interpret a path from pasted
//! checksum text. Identify the open file and re-check its directory entry.
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata},
    io::Read,
    path::{Component, Path},
    time::SystemTime,
};

const CHUNK: usize = 512 * 1024;
const CHANGED: &str = "文件已被替换或修改，请重新计算";
const NOT_FILE: &str = "仅支持单个普通文件，不能校验文件夹、链接或脱机文件";

/// Accept a single bare hash or a GNU sha256sum record ('  name' or ' *name').
pub fn expected(text: &str) -> Result<Option<&str>, &'static str> {
    let line = text.trim().trim_start_matches('\u{feff}').trim();
    if line.is_empty() {
        return Ok(None);
    }
    if line.contains(['\r', '\n']) {
        return Err("请只粘贴对应文件的那一行");
    }
    let invalid = "请输入 64 位十六进制 SHA-256 值或一行 SHA256SUMS";
    let (hex, suffix) = line.split_at_checked(64).ok_or(invalid)?;
    if !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(invalid);
    }
    if !suffix.is_empty()
        && !suffix
            .strip_prefix("  ")
            .or_else(|| suffix.strip_prefix(" *"))
            .is_some_and(|name| !name.trim().is_empty() && !name.contains(char::is_control))
    {
        return Err(invalid);
    }
    Ok(Some(hex))
}

#[derive(Clone, Debug, PartialEq)]
struct Stamp {
    identity: (u64, u64),
    modified: SystemTime,
    len: u64,
}

#[derive(Clone, Debug)]
pub struct Checksum {
    pub hex: String,
    stamp: Stamp,
}

impl Checksum {
    pub fn check_current(&self, path: &Path) -> Result<()> {
        ensure!(stamp(&open(path)?)? == self.stamp, CHANGED);
        Ok(())
    }
}

#[cfg(windows)]
fn check_drive(path: &Path) -> Result<()> {
    use std::path::Prefix;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        bail!("请选择本机磁盘上的文件");
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        bail!("校验仅支持本机文件，不能读取网络共享或设备路径");
    };
    let root = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
    // SAFETY: root holds a valid, NUL-terminated UTF-16 drive root.
    let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
    // Removable, fixed, CD-ROM and RAM disk. Exclude mapped network drives.
    ensure!(
        matches!(kind, 2 | 3 | 5 | 6),
        "请选择已连接的本机磁盘上的文件"
    );
    Ok(())
}

fn ordinary(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        meta.file_attributes() & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_OFFLINE) == 0
    }
    #[cfg(not(windows))]
    {
        !meta.is_symlink()
    }
}

fn open(path: &Path) -> Result<File> {
    ensure!(
        path.is_absolute() && path.file_name().is_some(),
        "文件路径无效"
    );
    #[cfg(windows)]
    check_drive(path)?;
    let mut part = std::path::PathBuf::new();
    for component in path.components() {
        part.push(component);
        match component {
            Component::Normal(name) => {
                #[cfg(windows)]
                crate::model::validate_filename(
                    name.to_str().context("文件路径包含无法识别的字符")?,
                )?;
                #[cfg(not(windows))]
                let _ = name;
            }
            Component::RootDir | Component::Prefix(_) => continue,
            _ => bail!("文件路径无效"),
        }
        let meta = fs::symlink_metadata(&part).context("找不到文件，可能已移动、删除或无权访问")?;
        #[cfg(target_os = "macos")]
        let meta = crate::macos_paths::system_directory(&part, meta)?;
        ensure!(ordinary(&meta), NOT_FILE);
        ensure!(
            if part == path {
                meta.is_file()
            } else {
                meta.is_dir()
            },
            NOT_FILE
        );
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_READ,
        };
        options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_SEQUENTIAL_SCAN);
    }
    options
        .open(path)
        .context("无法读取文件，请确认文件未被其他程序写入")
}

fn stamp(file: &File) -> Result<Stamp> {
    let meta = file.metadata().context("无法获取文件信息")?;
    ensure!(ordinary(&meta) && meta.is_file(), NOT_FILE);
    #[cfg(windows)]
    let identity = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the file owns this live handle and info is correctly sized.
        ensure!(
            unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } != 0,
            "无法确认文件身份"
        );
        (
            u64::from(info.dwVolumeSerialNumber),
            (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        )
    };
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    };
    #[cfg(not(any(unix, windows)))]
    let identity = (0, 0);
    Ok(Stamp {
        identity,
        modified: meta.modified().context("无法获取文件修改时间")?,
        len: meta.len(),
    })
}

/// A false progress callback stops the next read. Never publish a partial
/// checksum, even when cancellation arrives with the last chunk.
pub fn calculate(
    path: &Path,
    recorded: u64,
    mut progress: impl FnMut(u64, u64) -> bool,
) -> Result<Checksum> {
    let mut file = open(path)?;
    let initial = stamp(&file)?;
    ensure!(
        initial.len == recorded,
        "文件大小与下载记录不同，请检查文件是否被修改"
    );
    ensure!(progress(0, initial.len), "已取消校验");
    let mut read = 0;
    let mut sha = Sha256::new();
    let mut buffer = vec![0u8; CHUNK];
    while read < initial.len {
        let remaining = (initial.len - read).min(CHUNK as u64) as usize;
        let chunk = &mut buffer[..remaining];
        file.read_exact(chunk)
            .context("读取中断，请确认文件完整后重试")?;
        sha.update(&*chunk);
        read += remaining as u64;
        ensure!(progress(read, initial.len), "已取消校验");
    }
    ensure!(stamp(&file)? == initial, CHANGED);
    let checksum = Checksum {
        hex: format!("{:x}", sha.finalize()),
        stamp: initial,
    };
    checksum.check_current(path)?;
    Ok(checksum)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn accepts_raw_and_gnu_records_only() {
        assert_eq!(expected("  \n"), Ok(None));
        for line in [
            ABC.to_owned(),
            format!("\u{feff}{ABC}  示例 1.txt\r\n"),
            format!("{ABC} *archive.zip"),
            ABC.to_uppercase(),
        ] {
            assert!(expected(&line).unwrap().unwrap().eq_ignore_ascii_case(ABC));
        }
        for invalid in [
            "123".to_owned(),
            format!("{ABC}00"),
            format!("{ABC} archive"),
            format!("{ABC} *"),
            format!("{ABC}\n{ABC}"),
            format!("{}Z", &ABC[..63]),
            "字".repeat(65),
        ] {
            assert!(expected(&invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn reports_a_real_hash_and_rejects_replaced_or_missing_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("完整文件.bin");
        fs::write(&path, b"abc")?;
        let digest = calculate(&path, 3, |_, _| true)?;
        assert_eq!(digest.hex, ABC);
        digest.check_current(&path)?;
        assert!(calculate(&path, 5, |_, _| true).is_err());
        fs::rename(&path, dir.path().join("old.bin"))?;
        fs::write(&path, b"xyz")?;
        assert!(digest.check_current(&path).is_err());
        fs::remove_file(&path)?;
        assert!(calculate(&path, 3, |_, _| true).is_err());
        assert!(calculate(dir.path(), 0, |_, _| true).is_err());
        assert!(calculate(Path::new("relative.bin"), 3, |_, _| true).is_err());
        Ok(())
    }

    #[test]
    fn empty_files_chunks_and_cancellation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("sample.bin");
        fs::write(&path, b"")?;
        assert_eq!(
            calculate(&path, 0, |_, _| true)?.hex,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let data = vec![0x5a; CHUNK * 2 + 13];
        let n = data.len() as u64;
        fs::write(&path, &data)?;
        let mut updates = Vec::new();
        let result = calculate(&path, n, |read, total| {
            assert_eq!(total, n);
            updates.push(read);
            true
        })?;
        assert_eq!(updates, [0, CHUNK as u64, 2 * CHUNK as u64, n]);
        assert_eq!(result.hex, format!("{:x}", Sha256::digest(&data)));
        for stop_at in [0, CHUNK as u64, n] {
            let mut last = 0;
            assert!(
                calculate(&path, n, |read, _| {
                    last = read;
                    read < stop_at
                })
                .is_err()
            );
            assert_eq!(last, stop_at);
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn hashing_excludes_writers_and_releases_its_handle_on_cancel() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("sample.bin");
        fs::write(&path, b"abc")?;
        let writer = File::options().write(true).open(&path)?;
        assert!(calculate(&path, 3, |_, _| true).is_err());
        drop(writer);
        let mut checked = false;
        assert!(
            calculate(&path, 3, |_, _| {
                checked = true;
                assert!(File::options().write(true).open(&path).is_err());
                assert!(fs::rename(&path, dir.path().join("renamed.bin")).is_err());
                false
            })
            .is_err()
        );
        assert!(checked);
        fs::write(&path, b"xyz")?;
        assert_eq!(fs::read(&path)?, b"xyz");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn unc_and_alternate_streams_are_rejected() {
        for path in [
            r"\\server\share\x",
            r"\\?\UNC\host\dir\file",
            r"\\.\NUL",
            r"C:\Windows\file:stream",
        ] {
            assert!(calculate(Path::new(path), 0, |_, _| true).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn changing_a_path_during_read_invalidates_the_result() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("example");
        fs::write(&path, b"aaa")?;
        assert!(
            calculate(&path, 3, |read, _| {
                if read > 0 {
                    fs::rename(&path, dir.path().join("old")).unwrap();
                    fs::write(&path, b"bbb").unwrap();
                }
                true
            })
            .is_err()
        );
        std::os::unix::fs::symlink(dir.path().join("old"), dir.path().join("link"))?;
        assert!(calculate(&dir.path().join("link"), 3, |_, _| true).is_err());
        Ok(())
    }
}
