//! macOS exposes temporary data at /var/folders and /tmp via two system
//! aliases. Resolve only those exact root entries. Callers still inspect
//! every subsequent component without following links.
use std::{
    ffi::OsStr,
    fs::{self, Metadata},
    io,
    os::unix::fs::MetadataExt,
    path::Path,
};

fn approved(path: &Path, target: &Path, owner: u32) -> Option<&'static Path> {
    if owner != 0 {
        return None;
    }
    let (short, full) = if path.as_os_str() == OsStr::new("/var") {
        ("private/var", "/private/var")
    } else if path.as_os_str() == OsStr::new("/tmp") {
        ("private/tmp", "/private/tmp")
    } else {
        return None;
    };
    (target.as_os_str() == OsStr::new(short) || target.as_os_str() == OsStr::new(full))
        .then_some(Path::new(full))
}

pub(crate) fn system_directory(path: &Path, metadata: Metadata) -> io::Result<Metadata> {
    if !metadata.is_symlink() || (path != Path::new("/var") && path != Path::new("/tmp")) {
        return Ok(metadata);
    }
    let Some(target) = approved(path, &fs::read_link(path)?, metadata.uid()) else {
        return Ok(metadata);
    };
    let parent = fs::symlink_metadata("/private")?;
    if !parent.is_dir() || parent.uid() != 0 || parent.mode() & 0o022 != 0 {
        return Ok(metadata);
    }
    let actual = fs::symlink_metadata(target)?;
    if actual.is_dir() && actual.uid() == 0 {
        return Ok(actual);
    }
    Ok(metadata)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_require_exact_root_owned_pairs() {
        for (name, target) in [("/var", "private/var"), ("/tmp", "/private/tmp")] {
            assert!(approved(Path::new(name), Path::new(target), 0).is_some());
            assert!(approved(Path::new(name), Path::new(target), 501).is_none());
        }
        for (name, target) in [
            ("/tmp", "private/var"),
            ("/tmp", "private/tmp/other"),
            ("/var", "other/../private/var"),
            ("/tmp/subdir", "/private/tmp"),
            ("/Users/me/tmp", "/private/tmp"),
        ] {
            assert!(approved(Path::new(name), Path::new(target), 0).is_none());
        }
    }

    #[test]
    fn nested_links_are_never_treated_as_system_directories() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let alias = root.path().join("var");
        std::os::unix::fs::symlink("/private/var", &alias)?;
        assert!(system_directory(&alias, fs::symlink_metadata(&alias)?)?.is_symlink());
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn temporary_roots_and_their_real_directories_agree() -> io::Result<()> {
        for name in ["/var", "/tmp"] {
            let metadata = system_directory(Path::new(name), fs::symlink_metadata(name)?)?;
            assert!(metadata.is_dir());
            let actual = fs::metadata(name)?;
            assert_eq!(
                (metadata.dev(), metadata.ino()),
                (actual.dev(), actual.ino())
            );
        }
        Ok(())
    }
}
