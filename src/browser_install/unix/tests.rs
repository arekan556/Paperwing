use super::*;
use Browser::{Chrome, Edge};
use Platform::{Linux, MacOs};

const NAME: &str = "app.peregrine_falcon.bridge.json";
const LOCAL: &str = "chrome-extension://ibmcjdmkoiibgppmlaojiffhajnemknk/";
const STORE: &str = "ponmlkjihgfedcbaponmlkjihgfedcba";

#[test]
fn user_manifests_are_independent_and_reading_settings_creates_nothing() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().canonicalize()?.join("新用户");
    let exe = home.join("Apps/Paperwing Desktop/paperwing");
    for (platform, root, chrome, edge) in [
        (
            MacOs,
            "Library/Application Support",
            "Google/Chrome",
            "Microsoft Edge",
        ),
        (Linux, ".config", "google-chrome", "microsoft-edge"),
    ] {
        let config = home.join(root);
        let chrome_file = config.join(chrome).join("NativeMessagingHosts").join(NAME);
        let edge_file = config.join(edge).join("NativeMessagingHosts").join(NAME);
        let chrome = host(platform, &config, &exe, Chrome, Some(STORE))?;
        let edge = host(platform, &config, &exe, Edge, Some(STORE))?;
        assert_eq!(chrome.inspect_file()?, Status::Missing);
        assert_eq!(edge.inspect_file()?, Status::Missing);
        chrome.change_file(false)?;
        assert!(!config.exists());

        chrome.change_file(true)?;
        chrome.change_file(true)?;
        assert_eq!(chrome.inspect_file()?, Status::Registered);
        assert_eq!(edge.inspect_file()?, Status::Missing);
        let bytes = fs::read(&chrome_file)?;
        let manifest: serde_json::Value = serde_json::from_slice(&bytes)?;
        assert_eq!(manifest["name"], "app.peregrine_falcon.bridge");
        assert_eq!(manifest["type"], "stdio");
        assert_eq!(manifest["path"], exe.to_str().unwrap());
        assert_eq!(manifest["allowed_origins"], serde_json::json!([LOCAL]));
        let unrelated = chrome_file.with_file_name("another.host.json");
        fs::write(&unrelated, "unrelated")?;

        edge.change_file(true)?;
        let manifest: serde_json::Value = serde_json::from_slice(&fs::read(&edge_file)?)?;
        assert_eq!(
            manifest["allowed_origins"],
            serde_json::json!([
                LOCAL,
                "chrome-extension://ponmlkjihgfedcbaponmlkjihgfedcba/"
            ])
        );
        assert_eq!(edge.inspect_file()?, Status::Registered);
        edge.change_file(false)?;
        edge.change_file(false)?;
        assert!(!edge_file.exists());
        assert_eq!(fs::read(&chrome_file)?, bytes);
        chrome.change_file(false)?;
        assert!(!chrome_file.exists());
        assert_eq!(fs::read(unrelated)?, b"unrelated");
    }
    Ok(())
}

#[test]
fn unix_edge_requires_explicit_upgrade_and_preserves_foreign_files() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let exe = root.join("Paperwing");
    let local = host(Linux, &root, &exe, Edge, None)?;
    let edge = host(Linux, &root, &exe, Edge, Some(STORE))?;
    local.change_file(true)?;
    let file = root.join("microsoft-edge/NativeMessagingHosts").join(NAME);
    let original = fs::read(&file)?;
    assert_eq!(edge.inspect_file()?, Status::NeedsUpdate);
    assert_eq!(fs::read(&file)?, original);
    edge.change_file(true)?;
    assert_eq!(edge.inspect_file()?, Status::Registered);
    assert_eq!(local.inspect_file()?, Status::Conflict);
    edge.change_file(false)?;

    let mut other: serde_json::Value = serde_json::from_slice(&original)?;
    other["path"] = serde_json::json!(root.join("paperwing"));
    let mut unknown: serde_json::Value = serde_json::from_slice(&original)?;
    unknown["description"] = "another app".into();
    for data in [
        serde_json::to_vec(&other)?,
        serde_json::to_vec(&unknown)?,
        b"{".to_vec(),
        vec![b'x'; MANIFEST_LIMIT as usize + 1],
    ] {
        fs::write(&file, &data)?;
        assert_eq!(edge.inspect_file()?, Status::Conflict);
        assert!(edge.change_file(true).is_err());
        assert!(edge.change_file(false).is_err());
        assert_eq!(fs::read(&file)?, data);
    }
    fs::write(&file, &original)?;
    edge.change_file(false)?;
    assert!(!file.exists());
    Ok(())
}

#[test]
fn refuse_non_directory_ancestors_and_relative_executables() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    assert!(host(MacOs, &root, Path::new("paperwing"), Chrome, None).is_err());
    let chrome = host(MacOs, &root, &root.join("Paperwing"), Chrome, None)?;
    let google = root.join("Google");
    fs::write(&google, "untouched")?;
    assert_eq!(chrome.inspect_file()?, Status::Conflict);
    assert!(chrome.change_file(true).is_err());
    assert!(chrome.change_file(false).is_err());
    assert_eq!(fs::read(google)?, b"untouched");
    Ok(())
}

#[cfg(unix)]
#[test]
fn never_follow_linked_profile_directories_or_host_manifests() -> Result<()> {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let chrome = host(Linux, &root, &root.join("Paperwing"), Chrome, None)?;
    let conflict = || -> Result<()> {
        assert_eq!(chrome.inspect_file()?, Status::Conflict);
        assert!(chrome.change_file(true).is_err());
        assert!(chrome.change_file(false).is_err());
        Ok(())
    };
    let profile = root.join("google-chrome");
    let outside = root.join("other-profile");
    fs::create_dir(&outside)?;
    symlink(&outside, &profile)?;
    conflict()?;
    assert_eq!(fs::read_dir(&outside)?.count(), 0);
    fs::remove_file(&profile)?;
    chrome.change_file(true)?;
    let file = profile.join("NativeMessagingHosts").join(NAME);
    let other = outside.join(NAME);
    fs::rename(&file, &other)?;
    let bytes = fs::read(&other)?;
    symlink(&other, &file)?;
    conflict()?;
    assert_eq!(fs::read_link(&file)?, other);
    fs::remove_file(&file)?;
    fs::hard_link(&other, &file)?;
    conflict()?;
    assert_eq!(fs::read(&other)?, bytes);
    Ok(())
}

#[cfg(unix)]
#[test]
fn concurrent_changes_are_rejected_while_the_directory_is_locked() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let edge = host(MacOs, &root, &root.join("Paperwing"), Edge, None)?;
    edge.change_file(true)?;
    let path = root.join("Microsoft Edge/NativeMessagingHosts").join(NAME);
    assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o077, 0);
    let dir = fs::File::open(path.parent().unwrap())?;
    dir.try_lock()?;
    assert!(edge.change_file(false).is_err());
    assert_eq!(edge.inspect_file()?, Status::Registered);
    drop(dir);
    edge.change_file(false)?;
    assert!(!path.exists());
    Ok(())
}

#[test]
fn packaged_extension_uses_bundle_resources_or_linux_portable_and_prefix_layouts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let contents = root.join("Paperwing.app/Contents");
    let mac = contents.join("MacOS/Paperwing");
    let linux = root.join("bin/paperwing");
    let portable = root.join("bin/browser/extension");
    let shared = root.join("share/paperwing/browser/extension");
    let resources = contents.join("Resources/browser/extension");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("browser/extension");
    let copy = |target: &Path| -> Result<()> {
        fs::create_dir_all(target.join("icons"))?;
        for &name in EXTENSION_FILES
            .iter()
            .chain(OBSERVER_FILES)
            .chain([&"manifest.json"])
        {
            fs::copy(source.join(name), target.join(name))?;
        }
        Ok(())
    };
    copy(&resources)?;
    copy(&shared)?;
    assert_eq!(extension_dir_for(&mac, MacOs)?, resources);
    assert_eq!(extension_dir_for(&linux, Linux)?, shared);
    copy(&portable)?;
    assert_eq!(extension_dir_for(&linux, Linux)?, portable);
    fs::remove_file(portable.join("popup.js"))?;
    assert!(extension_dir_for(&linux, Linux).is_err());
    Ok(())
}
