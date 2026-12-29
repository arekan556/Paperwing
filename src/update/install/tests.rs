use super::*;
use tempfile::TempDir;

fn bundle(seed: u8) -> Result<TempDir> {
    let dir = tempfile::tempdir()?;
    fs::create_dir_all(dir.path().join("browser/extension/icons"))?;
    let mut app = [0; 512];
    app[..2].copy_from_slice(b"MZ");
    app[60] = 128;
    app[128..136].copy_from_slice(b"PE\0\0\x64\x86\x01\0");
    app[148..154].copy_from_slice(b"\xf0\0\x22\0\x0b\x02");
    app[511] = seed;
    fs::write(dir.path().join(image::APP), app)?;
    for name in [
        "LICENSE",
        "PORTABLE.md",
        "browser/README.md",
        "browser/register.ps1",
        "browser/unregister.ps1",
        "browser/extension/background.js",
        "browser/extension/common.js",
        "browser/extension/popup.css",
        "browser/extension/popup.html",
        "browser/extension/popup.js",
        "browser/extension/icons/128.png",
        "browser/extension/icons/16.png",
        "browser/extension/icons/32.png",
        "browser/extension/icons/48.png",
    ] {
        fs::write(dir.path().join(name), [seed])?;
    }
    let manifest = dir.path().join("browser/extension/manifest.json");
    if seed == 1 {
        fs::write(
            manifest,
            br#"{"manifest_version":3,"name":"Paperwing","version":"1.0.0"}"#,
        )?;
        fs::write(dir.path().join("THIRD-PARTY-NOTICES.txt"), [seed])?;
    } else {
        fs::write(
            manifest,
            include_bytes!("../../../browser/extension/manifest.json"),
        )?;
        for name in ["capture.js", "observer.js", "overlay.js"] {
            fs::write(dir.path().join("browser/extension").join(name), [seed])?;
        }
    }
    fs::write(dir.path().join("SHA256SUMS"), b"original sums")?;
    fs::write(dir.path().join("browser/personal"), b"do not touch")?;
    Ok(dir)
}

fn in_temp(f: impl FnOnce(&Path, &Path, &[u8], &str) -> Result<()>) -> Result<()> {
    let root = bundle(1)?;
    let image = image::pack(bundle(2)?.path())?;
    let dir = tempfile::tempdir_in(root.path())?;
    f(root.path(), dir.path(), &image, &manifest::hash(&image))?;
    assert_eq!(
        fs::read(root.path().join("browser/personal"))?,
        b"do not touch"
    );
    Ok(())
}

#[test]
fn commit_installs_the_exact_target_and_keeps_unmanaged_files() -> Result<()> {
    in_temp(|root, dir, target, hash| {
        fs::remove_file(root.join("browser/extension/manifest.json"))?;
        swap::replace(root, dir, target, hash, || {
            assert_eq!(read(&dir.join(PENDING), 64)?, hash.as_bytes());
            assert_eq!(image::pack(root)?, target);
            Ok(())
        })?;
        assert_eq!(image::pack(root)?, target);
        assert!(!root.join("THIRD-PARTY-NOTICES.txt").exists());
        assert!(root.join("browser/extension/capture.js").is_file());
        let sums = fs::read_to_string(root.join("SHA256SUMS"))?;
        assert!(sums.contains("Paperwing.exe"));
        for name in [
            "browser/extension/observer.js",
            "browser/extension/overlay.js",
        ] {
            assert_eq!(fs::read(root.join(name))?, [2]);
            assert!(sums.contains(&format!("  {name}\r\n")));
        }
        assert!(!dir.join("old").exists() && !dir.join("new").exists());
        Ok(())
    })
}

#[test]
fn failed_health_check_restores_replaced_added_removed_and_checksum_files() -> Result<()> {
    in_temp(|root, dir, target, hash| {
        let before = image::pack(root)?;
        let result = swap::replace(root, dir, target, hash, || {
            assert_eq!(image::pack(root)?, target);
            bail!("模拟初始化错误")
        });
        assert_eq!(result.unwrap_err().to_string(), "模拟初始化错误");
        assert_eq!(image::pack(root)?, before);
        assert!(!root.join("browser/extension/observer.js").exists());
        assert!(!root.join("browser/extension/overlay.js").exists());
        assert_eq!(fs::read(root.join("SHA256SUMS"))?, b"original sums");
        assert!(fs::read_dir(dir)?.next().is_none());
        Ok(())
    })
}

#[test]
fn failed_rollback_keeps_the_backup_instead_of_overwriting_a_later_edit() -> Result<()> {
    in_temp(|root, dir, target, hash| {
        let old_app = fs::read(root.join(image::APP))?;
        let result = swap::replace(root, dir, target, hash, || {
            fs::write(root.join("PORTABLE.md"), b"edited while checking")?;
            bail!("模拟启动失败")
        });
        assert!(result.unwrap_err().to_string().contains("部分文件无法恢复"));
        assert_eq!(
            fs::read(root.join("PORTABLE.md"))?,
            b"edited while checking"
        );
        assert_eq!(fs::read(dir.join("old/PORTABLE.md"))?, [1]);
        assert_eq!(fs::read(root.join(image::APP))?, old_app);
        assert!(dir.join(PENDING).is_file());
        Ok(())
    })
}

#[test]
fn changed_or_unsigned_image_cannot_run() -> Result<()> {
    in_temp(|root, dir, target, _| {
        let before = image::pack(root)?;
        let result = swap::replace(root, dir, target, &manifest::hash(b"other"), || panic!());
        assert!(result.is_err());
        assert_eq!(image::pack(root)?, before);
        assert!(fs::read_dir(dir)?.next().is_none());
        assert!(stage(b"{}", target).is_err());
        Ok(())
    })
}

#[test]
fn cancelled_stage_cleans_its_files_and_rejects_other_program_directories() -> Result<()> {
    in_temp(|root, _, target, hash| {
        let stage = prepare(root, b"test envelope", target, hash)?;
        let dir = stage.dir.clone();
        let helper = dir.join(HELPER);
        let id = token(&dir).unwrap();
        assert_eq!(helper_dir(&helper, id)?, dir);
        assert!(helper_dir(&helper, "../").is_err());
        assert!(helper_dir(&root.join(image::APP), id).is_err());
        assert!(root_of_app(&helper).is_err());
        assert_eq!(root_of_app(&root.join("Paperwing.exe"))?, root);
        #[cfg(windows)]
        if root.join("paperwing.exe").exists() {
            assert_eq!(root_of_app(&root.join("paperwing.exe"))?, root);
        }
        assert!(root_of_app(&root.join("Peregrine Falcon.exe")).is_err());
        assert!(token(Path::new(".pf-update-../../../outside")).is_none());
        assert!(token(Path::new(".pf-update-00000000000000000000000000000000")).is_none());
        #[cfg(windows)]
        assert!(fs::write(&helper, b"overwritten").is_err());
        drop(stage);
        assert!(!dir.exists());
        fs::remove_file(root.join("PORTABLE.md"))?;
        assert!(installed(root).is_err());
        Ok(())
    })
}

#[cfg(windows)]
#[test]
fn only_one_helper_per_portable_directory() -> Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    assert!(!busy(first.path()));
    let handle = exclusive(first.path())?;
    assert!(busy(first.path()));
    assert!(!busy(second.path()));
    assert!(exclusive(first.path()).is_err());
    assert!(exclusive(second.path()).is_ok());
    drop(handle);
    assert!(!busy(first.path()));
    assert!(exclusive(first.path()).is_ok());
    Ok(())
}
