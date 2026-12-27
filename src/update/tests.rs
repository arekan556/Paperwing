use super::*;
use chrono::Utc;
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::fs;
use tempfile::TempDir;

fn quiet(_: &'static str, _: u8) -> Result<()> {
    Ok(())
}

struct Fixture {
    root: TempDir,
    _feed: TempDir,
    source: Source,
    public: Vec<u8>,
    target: Vec<u8>,
    full: PathBuf,
    patch: PathBuf,
}

fn release(version: &str) -> Result<Fixture> {
    let root = image::tests::package()?;
    let feed = tempfile::tempdir()?;
    let bytes: Vec<u8> = (0..4096usize)
        .flat_map(|i| (i.wrapping_mul(2654435761) as u32).to_le_bytes())
        .collect();
    fs::write(root.path().join("LICENSE"), bytes)?;
    let base = image::pack(root.path())?;
    fs::write(root.path().join("PORTABLE.md"), b"new documentation")?;
    let target = image::pack(root.path())?;
    fs::write(root.path().join("PORTABLE.md"), b"abc")?;
    let full = delta::full_encode(&target)?;
    let patch = delta::make(&base, &target)?;
    let descriptor = |name: &str, bytes: &[u8]| -> Result<Artifact> {
        fs::write(feed.path().join(name), bytes)?;
        Ok(Artifact {
            name: name.into(),
            size: bytes.len(),
            sha256: hash(bytes),
        })
    };
    let now = Utc::now().timestamp();
    let meta = Manifest {
        full_url: None,
        schema: manifest::SCHEMA,
        application: manifest::APPLICATION.into(),
        platform: manifest::PLATFORM.into(),
        version: Version::parse(version)?,
        issued_at: now,
        expires_at: now + 3600,
        notes: "测试更新".into(),
        image_sha256: hash(&target),
        image_size: target.len(),
        full: descriptor("whole.pff", &full)?,
        delta: Some(manifest::Delta {
            base_sha256: hash(&base),
            artifact: descriptor("patch.pfd", &patch)?,
        }),
    };
    let key = Ed25519KeyPair::from_seed_unchecked(&[84u8; 32]).unwrap();
    let signed = manifest::sign(&meta, &key)?;
    let path = feed.path().join("manifest.json");
    fs::write(&path, signed)?;
    Ok(Fixture {
        root,
        source: Source::Local(path),
        public: key.public_key().as_ref().to_vec(),
        target,
        full: feed.path().join("whole.pff"),
        patch: feed.path().join("patch.pfd"),
        _feed: feed,
    })
}

#[tokio::test]
async fn matching_install_needs_only_the_patch() -> Result<()> {
    let f = release("1000.0.0")?;
    fs::remove_file(&f.full)?;
    let offer = inspect(f.source, f.root.path(), &f.public, &quiet)
        .await?
        .unwrap();
    assert!(offer.incremental());
    assert_eq!(offer.size(), fs::metadata(f.patch)?.len() as usize);
    let (new, kind) = materialize(&offer, f.root.path(), &f.public, &quiet).await?;
    assert_eq!(kind, "增量包");
    assert_eq!(new, f.target);
    Ok(())
}

#[tokio::test]
async fn damaged_patch_and_changed_base_fall_back_but_damaged_full_stops() -> Result<()> {
    let f = release("1000.0.0")?;
    let root = f.root.path();
    let offer = inspect(f.source.clone(), root, &f.public, &quiet)
        .await?
        .unwrap();
    let mut bad = fs::read(&f.patch)?;
    bad[8] ^= 1;
    fs::write(&f.patch, bad)?;
    let (out, kind) = materialize(&offer, root, &f.public, &quiet).await?;
    assert_eq!(kind, "已回退到完整包");
    assert_eq!(out, f.target);
    fs::write(root.join("LICENSE"), b"local edit")?;
    let (out, kind) = materialize(&offer, root, &f.public, &quiet).await?;
    assert_eq!(kind, "已回退到完整包");
    assert_eq!(out, f.target);
    let offer = inspect(f.source, root, &f.public, &quiet).await?.unwrap();
    assert!(!offer.incremental());
    let (out, kind) = materialize(&offer, root, &f.public, &quiet).await?;
    assert_eq!(kind, "完整包");
    assert_eq!(out, f.target);
    let mut bad = fs::read(&f.full)?;
    bad[0] ^= 1;
    fs::write(&f.full, bad)?;
    assert!(materialize(&offer, root, &f.public, &quiet).await.is_err());
    assert_eq!(fs::read(root.join("LICENSE"))?, b"local edit");
    Ok(())
}

#[tokio::test]
async fn signed_source_no_downgrade_or_build_metadata_reinstall() -> Result<()> {
    for version in [
        "0.0.1",
        env!("CARGO_PKG_VERSION"),
        concat!(env!("CARGO_PKG_VERSION"), "+other"),
    ] {
        let f = release(version)?;
        assert!(
            inspect(f.source.clone(), f.root.path(), PUBLIC_KEY, &quiet)
                .await
                .is_err()
        );
        assert!(
            inspect(f.source, f.root.path(), &f.public, &quiet)
                .await?
                .is_none()
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_user_cancel_does_not_fetch_or_install_fallback() -> Result<()> {
    let f = release("1000.0.0")?;
    let offer = inspect(f.source, f.root.path(), &f.public, &quiet)
        .await?
        .unwrap();
    let aborted = |_: &'static str, _| bail!("cancelled");
    assert!(
        materialize(&offer, f.root.path(), &f.public, &aborted)
            .await
            .is_err()
    );
    assert_ne!(image::pack(f.root.path())?, f.target);
    Ok(())
}

#[test]
fn redirects_preserve_transport_and_origin_or_github_release_hosts() -> Result<()> {
    let source =
        Url::parse("https://github.com/demo/application/releases/latest/download/manifest.json")?;
    for next in [
        "https://github.com/demo/application/releases/download/1.0/manifest.json",
        "https://release-assets.githubusercontent.com/123?temporary=1",
    ] {
        assert!(trusted_redirect(&source, &Url::parse(next)?));
    }
    for next in [
        "https://example.com/archive",
        "https://github.com:9999/archive",
        "http://github.com/download",
        "https://user@github.com/payload",
        "https://release-assets.githubusercontent.com.example.org/a",
    ] {
        assert!(!trusted_redirect(&source, &Url::parse(next)?));
    }
    Ok(())
}
