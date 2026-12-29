//! PFI1: file count (u16 LE), sorted records (u16 name length, u32 size,
//! UTF-8 name, file contents), then SHA-256 of all preceding bytes.
//! No timestamps, local settings, or regenerated SHA256SUMS enter the delta.

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};

pub const MAX_IMAGE: usize = 192 * 1024 * 1024;
pub const APP: &str = "Paperwing.exe";
const PREVIOUS_APP: &str = "Peregrine Falcon.exe";
const SUMS: &str = "SHA256SUMS";
const DIRS: &[&str] = &["browser", "browser/extension", "browser/extension/icons"];
const EXTENSION_MANIFEST: &str = "browser/extension/manifest.json";
const CAPTURE: &str = "browser/extension/capture.js";
const OBSERVER: &str = "browser/extension/observer.js";
const OVERLAY: &str = "browser/extension/overlay.js";

// Preserve package-windows.ps1's order when rebuilding SHA256SUMS.
// Explicit names prevent a local extension script or profile from becoming managed.
const FILES: &[&str] = &[
    APP,
    "LICENSE",
    "PORTABLE.md",
    "browser/README.md",
    "browser/register.ps1",
    "browser/unregister.ps1",
    "browser/extension/background.js",
    CAPTURE,
    "browser/extension/common.js",
    EXTENSION_MANIFEST,
    OBSERVER,
    OVERLAY,
    "browser/extension/popup.css",
    "browser/extension/popup.html",
    "browser/extension/popup.js",
    "browser/extension/icons/128.png",
    "browser/extension/icons/16.png",
    "browser/extension/icons/32.png",
    "browser/extension/icons/48.png",
    "THIRD-PARTY-NOTICES.txt",
];

pub fn validate_path(name: &str) -> Result<()> {
    ensure!(
        name == SUMS || FILES.contains(&name),
        "未知更新文件 {name:?}"
    );
    Ok(())
}

fn check_required(files: &[(&str, &[u8])]) -> Result<()> {
    // Both extension generations use version 1.0.0. Only the newer one
    // declares webRequest. A missing pair must not disguise it as a delta base.
    let (_, bytes) = files
        .iter()
        .find(|file| file.0 == EXTENSION_MANIFEST)
        .context("更新包缺少浏览器扩展清单")?;
    ensure!(bytes.len() <= 64 * 1024, "浏览器扩展清单过大");
    let manifest: serde_json::Value =
        serde_json::from_slice(bytes).context("无法解析浏览器扩展清单")?;
    ensure!(
        manifest["name"] == "Paperwing" && manifest["manifest_version"] == 3,
        "需要 Paperwing 浏览器扩展"
    );
    let has = |name: &str| files.iter().any(|file| file.0 == name);
    let observed = manifest["optional_permissions"]
        .as_array()
        .is_some_and(|permissions| permissions.iter().any(|v| v == "webRequest"));
    ensure!(
        has(OBSERVER) == observed && has(OVERLAY) == observed,
        "浏览器扩展清单与 observer.js、overlay.js 不匹配"
    );
    ensure!(!observed || has(CAPTURE), "浏览器扩展缺少 capture.js");
    for &name in FILES {
        if !matches!(
            name,
            CAPTURE | OBSERVER | OVERLAY | "THIRD-PARTY-NOTICES.txt"
        ) {
            ensure!(has(name), "更新包缺少 {name}");
        }
    }
    Ok(())
}

fn check_type(path: &Path, is_dir: bool) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "拒绝重解析点 {}",
            path.display()
        );
    }
    ensure!(
        if is_dir {
            meta.is_dir()
        } else {
            meta.is_file()
        },
        "文件类型不正确 {}",
        path.display()
    );
    Ok(())
}

// A new staging directory can itself be ordinary while its parent is a junction.
pub(super) fn check_parents(path: &Path) -> Result<()> {
    let absolute = std::path::absolute(path)?;
    let parents: Vec<_> = absolute.ancestors().skip(1).collect();
    for parent in parents.into_iter().rev() {
        check_type(parent, true)?;
    }
    Ok(())
}

#[cfg(windows)]
fn check_links(file: &File) -> Result<()> {
    use std::{ffi::c_void, os::windows::io::AsRawHandle};
    // std::os::windows::fs::MetadataExt::number_of_links is still unstable.
    #[repr(C)]
    #[derive(Default)]
    struct FileStandardInfo {
        allocation: i64,
        end: i64,
        links: u32,
        delete_pending: u8,
        directory: u8,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            file: *mut c_void,
            class: i32,
            data: *mut FileStandardInfo,
            size: u32,
        ) -> i32;
    }
    let mut info = FileStandardInfo::default();
    // SAFETY: the handle remains open; class 1 writes one FILE_STANDARD_INFO.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            1,
            &mut info,
            size_of::<FileStandardInfo>() as u32,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    ensure!(info.links == 1, "拒绝硬链接");
    Ok(())
}

pub(super) fn open_file(path: &Path) -> Result<File> {
    check_type(path, false)?;
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            file.metadata()?.file_attributes() & 0x400 == 0,
            "拒绝重解析点"
        );
        check_links(&file)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(file.metadata()?.nlink() == 1, "拒绝硬链接");
    }
    Ok(file)
}

/// Return only managed files present in a possibly incomplete installation.
pub fn list(dir: &Path) -> Result<Vec<String>> {
    Ok(managed_files(dir)?
        .into_iter()
        .map(|(name, _)| name.to_owned())
        .collect())
}

// Keep the verified handles for packing instead of reopening paths by name.
fn managed_files(dir: &Path) -> Result<Vec<(&'static str, File)>> {
    check_parents(dir)?;
    let mut files = Vec::new();
    let mut folders = vec![""];
    while let Some(prefix) = folders.pop() {
        let folder = if prefix.is_empty() {
            dir.to_owned()
        } else {
            dir.join(prefix)
        };
        check_type(&folder, true)?;
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let Some(leaf) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let name = if prefix.is_empty() {
                leaf
            } else {
                format!("{prefix}/{leaf}")
            };
            // A mixed installation shares browser scripts between two executables.
            // Refuse it rather than changing files used by the previous program.
            let normalized = name.trim_end_matches([' ', '.']);
            ensure!(
                !normalized.eq_ignore_ascii_case(PREVIOUS_APP),
                "检测到旧版程序，请将 Paperwing 完整解压到独立目录"
            );
            let Some(&key) = FILES
                .iter()
                .chain(DIRS)
                .chain([&SUMS])
                .find(|key| key.eq_ignore_ascii_case(normalized))
            else {
                continue;
            };
            ensure!(key == name, "更新路径存在冲突 {name:?}");
            if DIRS.contains(&key) {
                folders.push(key);
            } else {
                let file = open_file(&entry.path()).with_context(|| format!("无法检查 {key}"))?;
                files.push((key, file));
            }
        }
    }
    files.sort_unstable_by_key(|f| f.0);
    Ok(files)
}

fn check_app(bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.len() >= 64 && bytes.starts_with(b"MZ"),
        "程序缺少 DOS 头"
    );
    let offset = u32::from_le_bytes(bytes[60..64].try_into()?) as usize;
    let pe = bytes.get(offset..).context("PE 偏移超出范围")?;
    ensure!(
        offset >= 64 && pe.len() >= 26 && pe.starts_with(b"PE\0\0\x64\x86"),
        "需要 Windows x64 程序"
    );
    let word = |i: usize| u16::from_le_bytes([pe[i], pe[i + 1]]);
    let sections = word(6) as usize;
    let header = word(20) as usize;
    ensure!(
        (1..=96).contains(&sections)
            && header >= 112
            && 24 + header + 40 * sections <= pe.len()
            && word(22) & 0x2002 == 2
            && word(24) == 0x20b,
        "PE32+ 程序头无效"
    );
    Ok(())
}

pub fn pack(dir: &Path) -> Result<Vec<u8>> {
    let mut files = managed_files(dir)?;
    files.retain(|f| f.0 != SUMS);
    let mut size = 6 + 32;
    let mut lengths = Vec::with_capacity(files.len());
    for (name, file) in &files {
        let len = usize::try_from(file.metadata()?.len())?;
        size += 6 + name.len();
        ensure!(
            len > 0 && len <= MAX_IMAGE.saturating_sub(size),
            "更新文件大小无效 {name}"
        );
        size += len;
        lengths.push(len);
    }
    let mut image = Vec::new();
    image.try_reserve_exact(size)?;
    image.extend(b"PFI1");
    image.extend((files.len() as u16).to_le_bytes());
    for ((name, mut file), len) in files.into_iter().zip(lengths) {
        image.extend((name.len() as u16).to_le_bytes());
        image.extend((len as u32).to_le_bytes());
        image.extend(name.as_bytes());
        let start = image.len();
        image.resize(start + len, 0);
        file.read_exact(&mut image[start..])?;
        ensure!(file.read(&mut [0])? == 0, "打包时文件发生变化 {name}");
    }
    // Check the exact bytes just read, without reopening the manifest.
    records(&image)?;
    image.extend(Sha256::digest(&image));
    Ok(image)
}

fn take<'a>(data: &mut &'a [u8], len: usize) -> Result<&'a [u8]> {
    let (head, tail) = data.split_at_checked(len).context("更新包不完整")?;
    *data = tail;
    Ok(head)
}

pub fn unpack(bytes: &[u8]) -> Result<Vec<(&str, &[u8])>> {
    ensure!((38..=MAX_IMAGE).contains(&bytes.len()), "更新包大小无效");
    let (rest, hash) = bytes.split_at(bytes.len() - 32);
    ensure!(Sha256::digest(rest)[..] == *hash, "更新包校验失败");
    records(rest)
}

fn records(mut rest: &[u8]) -> Result<Vec<(&str, &[u8])>> {
    ensure!(take(&mut rest, 4)? == b"PFI1", "不支持的更新格式");
    let count = u16::from_le_bytes(take(&mut rest, 2)?.try_into()?) as usize;
    ensure!(count <= FILES.len(), "更新文件过多");
    let mut entries: Vec<(&str, &[u8])> = Vec::with_capacity(count);
    for _ in 0..count {
        let n = u16::from_le_bytes(take(&mut rest, 2)?.try_into()?) as usize;
        let len = u32::from_le_bytes(take(&mut rest, 4)?.try_into()?) as usize;
        let name = std::str::from_utf8(take(&mut rest, n)?)?;
        validate_path(name)?;
        ensure!(name != SUMS && len != 0, "更新记录无效");
        ensure!(
            entries.last().is_none_or(|last| last.0 < name),
            "更新路径重复或乱序"
        );
        let contents = take(&mut rest, len)?;
        if name == APP {
            check_app(contents)?;
        }
        entries.push((name, contents));
    }
    ensure!(rest.is_empty(), "更新包存在额外数据");
    check_required(&entries)?;
    Ok(entries)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

/// Validate before any writes. The caller owns and discards the staging directory.
pub fn extract(bytes: &[u8], fresh_dir: &Path) -> Result<()> {
    let files = unpack(bytes)?;
    check_parents(fresh_dir)?;
    match fs::create_dir(fresh_dir) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            check_type(fresh_dir, true)?;
            ensure!(
                fs::read_dir(fresh_dir)?.next().is_none(),
                "更新暂存目录非空"
            );
        }
        Err(e) => return Err(e.into()),
    }
    for sub in DIRS {
        fs::create_dir(fresh_dir.join(sub))?;
    }
    let mut sums = Vec::new();
    for &name in FILES {
        if let Some((_, contents)) = files.iter().find(|e| e.0 == name) {
            write_new(&fresh_dir.join(name), contents)?;
            write!(sums, "{:x}  {name}\r\n", Sha256::digest(contents))?;
        }
    }
    write_new(&fresh_dir.join(SUMS), &sums)
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::delta;
    use super::*;

    const LEGACY_MANIFEST: &[u8] =
        br#"{"manifest_version":3,"name":"Paperwing","version":"1.0.0","optional_permissions":["downloads"]}"#;

    pub(crate) fn package() -> Result<tempfile::TempDir> {
        let dir = tempfile::tempdir()?;
        let mut app = [0u8; 512];
        app[..2].copy_from_slice(b"MZ");
        app[60] = 128;
        app[128..136].copy_from_slice(b"PE\0\0\x64\x86\x01\0");
        app[148..154].copy_from_slice(b"\xf0\0\x22\0\x0b\x02");
        fs::write(dir.path().join(APP), app)?;
        fs::create_dir_all(dir.path().join("browser/extension/icons"))?;
        for name in FILES {
            if *name != APP {
                fs::write(dir.path().join(name), b"abc")?;
            }
        }
        fs::write(
            dir.path().join(EXTENSION_MANIFEST),
            include_bytes!("../../browser/extension/manifest.json"),
        )?;
        Ok(dir)
    }

    fn use_legacy_extension(src: &Path) -> Result<()> {
        fs::write(src.join(EXTENSION_MANIFEST), LEGACY_MANIFEST)?;
        fs::remove_file(src.join(OBSERVER))?;
        fs::remove_file(src.join(OVERLAY))?;
        Ok(())
    }

    #[test]
    fn deterministic_roundtrip_ignores_user_files_and_rebuilds_checksums() -> Result<()> {
        let dir = package()?;
        let src = dir.path();
        let image = pack(src)?;
        fs::write(src.join("SHA256SUMS"), b"stale")?;
        fs::write(src.join("settings.json"), b"private")?;
        fs::write(src.join("browser/extension/custom.js"), b"extra")?;
        assert_eq!(pack(src)?, image);
        let files = unpack(&image)?;
        assert_eq!(files.len(), 20);
        assert!(files.windows(2).all(|pair| pair[0].0 < pair[1].0));
        let dst = src.join("fresh");
        extract(&image, &dst)?;
        assert!(!dst.join("settings.json").exists());
        assert!(!dst.join("browser/extension/custom.js").exists());
        assert_eq!(pack(&dst)?, image);
        assert_eq!(list(&dst)?.len(), 21);
        let sums = fs::read_to_string(dst.join("SHA256SUMS"))?;
        assert_eq!(sums.lines().count(), 20);
        assert!(
            sums.lines()
                .map(|line| &line[66..])
                .eq(FILES.iter().copied())
        );
        assert!(sums.contains("  Paperwing.exe\r\nba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  LICENSE\r\n"));
        use_legacy_extension(src)?;
        assert_eq!(unpack(&pack(src)?)?.len(), 18);
        fs::remove_file(src.join("browser/extension/capture.js"))?;
        fs::remove_file(src.join("THIRD-PARTY-NOTICES.txt"))?;
        assert_eq!(unpack(&pack(src)?)?.len(), 16);
        Ok(())
    }

    #[test]
    fn legacy_base_can_reconstruct_new_scripts_and_checksums_from_a_delta() -> Result<()> {
        let dir = package()?;
        let src = dir.path();
        fs::write(src.join(OBSERVER), b"observe()")?;
        fs::write(src.join(OVERLAY), b"show()")?;
        let target = pack(src)?;
        use_legacy_extension(src)?;
        let base = pack(src)?;
        let old = src.join("old");
        extract(&base, &old)?;
        assert_eq!(pack(&old)?, base);
        assert_eq!(fs::read_to_string(old.join(SUMS))?.lines().count(), 18);
        let patch = delta::make(&base, &target)?;
        let new = delta::apply(&base, &patch, target.len())?;
        assert_eq!(new, target);
        let dst = src.join("new");
        extract(&new, &dst)?;
        let sums = fs::read_to_string(dst.join(SUMS))?;
        for name in [OBSERVER, OVERLAY] {
            let hash = Sha256::digest(fs::read(dst.join(name))?);
            assert!(sums.contains(&format!("{hash:x}  {name}\r\n")));
        }
        Ok(())
    }

    #[test]
    fn paperwing_rejects_mixed_bundles_and_incomplete_or_foreign_extensions() -> Result<()> {
        let dir = package()?;
        let root = dir.path();
        let legacy = root.join(PREVIOUS_APP);
        fs::copy(root.join(APP), &legacy)?;
        assert!(list(root).is_err());
        assert!(pack(root).is_err());
        fs::remove_file(legacy)?;
        fs::remove_file(root.join(CAPTURE))?;
        assert!(pack(root).is_err());
        fs::write(root.join(CAPTURE), b"abc")?;
        let mut ext: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join(EXTENSION_MANIFEST))?)?;
        ext["name"] = "Other".into();
        fs::write(root.join(EXTENSION_MANIFEST), serde_json::to_vec(&ext)?)?;
        assert!(pack(root).is_err());
        Ok(())
    }

    #[test]
    fn new_manifest_requires_both_scripts_even_if_both_are_missing() -> Result<()> {
        for first in [OBSERVER, OVERLAY] {
            let dir = package()?;
            let src = dir.path();
            fs::remove_file(src.join(first))?;
            assert!(pack(src).is_err());
            // Partial installations remain enumerable for repair and rollback.
            assert_eq!(list(src)?.len(), FILES.len() - 1);
            let other = if first == OBSERVER { OVERLAY } else { OBSERVER };
            fs::remove_file(src.join(other))?;
            assert!(pack(src).is_err());
            fs::write(src.join(EXTENSION_MANIFEST), LEGACY_MANIFEST)?;
            assert!(pack(src).is_ok());
            fs::write(src.join(first), b"stray")?;
            assert!(pack(src).is_err());
        }
        Ok(())
    }

    #[test]
    fn invalid_paths_and_nonempty_destinations_are_rejected() -> Result<()> {
        for name in [
            "",
            "../LICENSE",
            PREVIOUS_APP,
            "paperwing.exe",
            "C:/LICENSE",
            "/LICENSE",
            "LICENSE:stream",
            "LICENSE.",
            "license",
            r"browser\extension\common.js",
            "browser/extension/../register.ps1",
            "browser/extension/extra.js",
        ] {
            assert!(validate_path(name).is_err(), "{name}");
        }
        validate_path("SHA256SUMS")?;
        let src = package()?;
        let dst = tempfile::tempdir()?;
        fs::write(dst.path().join("private"), b"keep")?;
        assert!(extract(&pack(src.path())?, dst.path()).is_err());
        assert_eq!(fs::read(dst.path().join("private"))?, b"keep");
        assert!(!dst.path().join(APP).exists());
        Ok(())
    }

    #[test]
    fn damaged_or_noncanonical_images_never_write_files() -> Result<()> {
        let src = package()?;
        let image = pack(src.path())?;
        let dst = tempfile::tempdir()?;
        for n in [0, 32, image.len() - 1] {
            assert!(extract(&image[..n], dst.path()).is_err());
        }
        let mut damaged = image.clone();
        damaged[image.len() - 33] ^= 1;
        assert!(extract(&damaged, dst.path()).is_err());
        // Recompute the digest to exercise structural checks independently.
        let mut files = unpack(&image)?;
        let check = |entries: &[(&str, &[u8])], extra: &[u8]| {
            let mut bytes = b"PFI1".to_vec();
            bytes.extend((entries.len() as u16).to_le_bytes());
            for (key, value) in entries {
                bytes.extend((key.len() as u16).to_le_bytes());
                bytes.extend((value.len() as u32).to_le_bytes());
                bytes.extend(key.as_bytes());
                bytes.extend(*value);
            }
            bytes.extend(extra);
            bytes.extend(Sha256::digest(&bytes));
            assert!(extract(&bytes, dst.path()).is_err());
        };
        check(&files, b"trailing");
        for missing in [
            &[CAPTURE][..],
            &[OBSERVER][..],
            &[OVERLAY][..],
            &[OBSERVER, OVERLAY][..],
        ] {
            let mut partial = files.clone();
            partial.retain(|file| !missing.contains(&file.0));
            check(&partial, b"");
        }
        files.swap(0, 1);
        check(&files, b"");
        files.swap(0, 1);
        check(&files[1..], b"");
        files[0] = files[1];
        check(&files, b"");
        for key in ["SHA256SUMS", "../outside", "license", ""] {
            files[0] = (key, b"abc");
            check(&files, b"");
        }
        assert!(fs::read_dir(dst.path())?.next().is_none());
        Ok(())
    }

    #[test]
    fn rejects_non_x64_empty_missing_and_oversized_files() -> Result<()> {
        let src = package()?;
        let exe = src.path().join(APP);
        let mut pe = fs::read(&exe)?;
        pe[132..134].copy_from_slice(&0x14cu16.to_le_bytes());
        fs::write(&exe, pe)?;
        assert!(pack(src.path()).is_err());
        fs::write(&exe, [])?;
        assert!(pack(src.path()).is_err());
        fs::File::options()
            .write(true)
            .open(&exe)?
            .set_len(MAX_IMAGE as u64)?;
        assert!(pack(src.path()).is_err());
        fs::remove_file(&exe)?;
        assert!(pack(src.path()).is_err());
        Ok(())
    }

    #[test]
    fn linked_files_are_not_managed() -> Result<()> {
        let dir = package()?;
        fs::hard_link(dir.path().join("LICENSE"), dir.path().join("other"))?;
        assert!(list(dir.path()).is_err());
        assert!(pack(dir.path()).is_err());
        Ok(())
    }
}
