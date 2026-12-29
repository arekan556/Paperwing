//! Offline Windows release tooling. This binary has no network or install step.

#[path = "../update/delta.rs"]
mod delta;
#[allow(dead_code)] // Installer-only helpers share the image format.
#[path = "../update/image.rs"]
mod image;
#[path = "../update/manifest.rs"]
mod manifest;

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::Utc;
use manifest::{Artifact, Delta, Manifest, hash};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use semver::Version;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const USAGE: &str = "\
pf-release keygen <private.dpapi> <public.bin>
pf-release verify-key <private.dpapi> <public.bin>
pf-release make --key <private.dpapi> --target <bundle-root> --version <x.y.z> --output <fresh-dir>
                [--base <old-bundle-root>] [--notes <text>] [--days <1..180>]
                [--public <public.bin>] [--feed-url <manifest-url>] [--full-url <https-url-or-template>]

密钥保存在当前 Windows 账户中。私钥文件应留在发布机，公钥为 32 字节原始数据。
输出目录必须是新目录。清单默认有效期 90 天，增量包至少节省 10% 时才会写出。
--full-url 支持 HTTPS 路径中的 {file}。只传 --feed-url 时自动签入清单同目录的完整包地址。";

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [cmd] if cmd == "--help" || cmd == "-h" => println!("{USAGE}"),
        [cmd, private, public] if cmd == "keygen" => keygen(Path::new(private), Path::new(public))?,
        [cmd, private, public] if cmd == "verify-key" => {
            check_public(&read_key(Path::new(private))?, Path::new(public))?;
            println!("发布私钥与项目公钥匹配");
        }
        [cmd, rest @ ..] if cmd == "make" => {
            let opts = Options::parse(rest)?;
            ensure!(!opts.output.try_exists()?, "输出目录已存在");
            let key = read_key(&opts.key)?;
            if let Some(public) = &opts.public {
                check_public(&key, public)?;
            }
            let target = image::pack(&opts.target).context("读取目标软件包失败")?;
            if opts.public.is_some() {
                let (_, app) = image::unpack(&target)?
                    .into_iter()
                    .find(|(name, _)| *name == image::APP)
                    .context("更新镜像缺少主程序")?;
                check_embedded(
                    app,
                    key.public_key().as_ref(),
                    opts.feed_url.as_deref(),
                    opts.full_url.as_deref(),
                )?;
            }
            let base = opts
                .base
                .as_deref()
                .map(image::pack)
                .transpose()
                .context("读取基准软件包失败")?;
            let release = publish(&opts, &key, &target, base.as_deref())?;
            println!(
                "已生成 {} 的签名清单，完整包 {} 字节",
                release.version, release.full.size
            );
            if let Some(delta) = release.delta {
                println!("增量包 {} 字节", delta.artifact.size);
            } else if base.is_some() {
                println!("基准相同或节省流量不足 10%，仅生成完整包");
            }
        }
        _ => bail!("{USAGE}"),
    }
    Ok(())
}

struct Options {
    key: PathBuf,
    public: Option<PathBuf>,
    feed_url: Option<String>,
    full_url: Option<String>,
    target: PathBuf,
    output: PathBuf,
    version: Version,
    base: Option<PathBuf>,
    notes: String,
    days: i64,
}

impl Options {
    fn parse(args: &[OsString]) -> Result<Self> {
        let mut opts = BTreeMap::new();
        let (pairs, remainder) = args.as_chunks::<2>();
        ensure!(remainder.is_empty(), "{USAGE}");
        for [name, value] in pairs {
            let flag = name.to_str().context(USAGE)?;
            ensure!(
                matches!(
                    flag,
                    "--key"
                        | "--public"
                        | "--feed-url"
                        | "--full-url"
                        | "--target"
                        | "--version"
                        | "--output"
                        | "--base"
                        | "--notes"
                        | "--days"
                ),
                "{USAGE}"
            );
            ensure!(!value.is_empty(), "{flag} 不能为空");
            ensure!(opts.insert(flag, value).is_none(), "重复参数 {flag}");
        }
        let required = |flag| {
            opts.get(flag)
                .copied()
                .with_context(|| format!("缺少参数 {flag}"))
        };
        let text = |flag| required(flag)?.to_str().context("文本参数的字符编码无效");
        let days = if opts.contains_key("--days") {
            text("--days")?.parse()?
        } else {
            90
        };
        ensure!(
            (1..=manifest::MAX_DAYS).contains(&days),
            "清单有效期应为 1 至 180 天"
        );
        let feed_url = if opts.contains_key("--feed-url") {
            let url = text("--feed-url")?;
            manifest::file_url(url)?;
            Some(url.to_owned())
        } else {
            None
        };
        let full_url = if opts.contains_key("--full-url") {
            let url = text("--full-url")?;
            manifest::expand_full_url(url, "full.pff")?;
            Some(url.to_owned())
        } else {
            None
        };
        Ok(Self {
            key: required("--key")?.into(),
            public: opts.get("--public").copied().map(PathBuf::from),
            feed_url,
            full_url,
            target: required("--target")?.into(),
            output: required("--output")?.into(),
            version: Version::parse(text("--version")?).context("版本号格式无效")?,
            base: opts.get("--base").copied().map(PathBuf::from),
            notes: if opts.contains_key("--notes") {
                text("--notes")?.to_owned()
            } else {
                String::new()
            },
            days,
        })
    }

    fn signed_full_url(&self, name: &str) -> Result<Option<String>> {
        let url = if let Some(template) = &self.full_url {
            manifest::expand_full_url(template, name)?
        } else if let Some(feed) = &self.feed_url {
            manifest::file_url(feed)?.join(name)?
        } else {
            return Ok(None);
        };
        Ok(Some(url.into()))
    }
}

// Persist each completed file once. In particular never overwrite an old signing
// key or expose a truncated manifest if a write runs out of disk space.
fn stage_file(path: &Path, bytes: &[u8]) -> Result<NamedTempFile> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    stage_file(path, bytes)?
        .persist_noclobber(path)
        .context("文件写入失败，请确认文件不存在")?;
    Ok(())
}

fn parse_key(pkcs8: &[u8]) -> Result<Ed25519KeyPair> {
    Ed25519KeyPair::from_pkcs8(pkcs8).map_err(|_| anyhow::anyhow!("发布私钥格式无效"))
}

fn check_public(key: &Ed25519KeyPair, path: &Path) -> Result<()> {
    let mut public = Vec::new();
    File::open(path)
        .context("无法打开项目公钥")?
        .take(33)
        .read_to_end(&mut public)?;
    ensure!(
        public == key.public_key().as_ref(),
        "发布私钥与项目公钥不匹配，请核对版本与账户"
    );
    Ok(())
}

// Packaging sanity checks for stale builds. Trust comes from the signed
// manifest, not the mere occurrence of these byte strings in an executable.
fn check_embedded(app: &[u8], public: &[u8], feed: Option<&str>, full: Option<&str>) -> Result<()> {
    // The previous executable also embeds the publisher's public key. A copy
    // renamed on disk still lacks the Paperwing updater's managed filename.
    ensure!(
        app.windows(image::APP.len())
            .any(|part| part == image::APP.as_bytes()),
        "请使用 Paperwing 桌面程序重新打包"
    );
    ensure!(
        public.len() == 32 && app.windows(public.len()).any(|part| part == public),
        "目标程序没有内置当前公钥，请重新构建"
    );
    for url in [feed, full].into_iter().flatten() {
        ensure!(
            !url.is_empty() && app.windows(url.len()).any(|part| part == url.as_bytes()),
            "目标程序没有内置指定的更新地址，请重新构建"
        );
    }
    Ok(())
}

fn keygen(private: &Path, public: &Path) -> Result<()> {
    ensure!(
        !std::path::absolute(private)?
            .as_os_str()
            .eq_ignore_ascii_case(std::path::absolute(public)?.as_os_str())
            && !private.try_exists()?
            && !public.try_exists()?,
        "请指定两个不同且未被使用的文件名"
    );
    let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
        .map_err(|_| anyhow::anyhow!("生成发布密钥失败"))?;
    let key = parse_key(doc.as_ref())?;
    let encrypted = dpapi(doc.as_ref(), true, |bytes| Ok(bytes.to_vec()))?;
    let restored = dpapi(&encrypted, false, parse_key)?;
    ensure!(
        restored.public_key().as_ref() == key.public_key().as_ref(),
        "发布密钥保护自检失败"
    );
    // Check both destinations are writable before committing either file.
    let staged_public = stage_file(public, key.public_key().as_ref())?;
    write_new(private, &encrypted)?;
    staged_public
        .persist_noclobber(public)
        .context("无法写入公钥，请保留已生成的受保护私钥")?;
    println!("{}", STANDARD.encode(key.public_key().as_ref()));
    Ok(())
}

fn read_key(path: &Path) -> Result<Ed25519KeyPair> {
    const LIMIT: usize = 64 * 1024;
    let mut encrypted = Vec::new();
    let file = File::open(path).context("无法打开发布私钥")?;
    ensure!(file.metadata()?.is_file(), "发布私钥必须是普通文件");
    file.take(LIMIT as u64 + 1).read_to_end(&mut encrypted)?;
    ensure!((1..=LIMIT).contains(&encrypted.len()), "发布私钥大小无效");
    dpapi(&encrypted, false, parse_key)
}

// DPAPI owns the returned allocation. Consume the cleartext directly so that
// parsing the key does not create an extra plaintext PKCS#8 Vec or file.
#[cfg(windows)]
fn dpapi<T>(data: &[u8], protect: bool, consume: impl FnOnce(&[u8]) -> Result<T>) -> Result<T> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };
    struct Output(CRYPT_INTEGER_BLOB);

    impl Drop for Output {
        fn drop(&mut self) {
            // SAFETY: only constructed on success from a non-null DPAPI result.
            // The buffer is exclusively ours until LocalFree.
            unsafe {
                for i in 0..self.0.cbData as usize {
                    self.0.pbData.add(i).write_volatile(0);
                }
                LocalFree(self.0.pbData.cast());
            }
        }
    }

    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into()?,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: DPAPI reads input for the call duration only and initializes output
    // on success. Omit LOCAL_MACHINE so protection is scoped to the current user.
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error())
            .context("Windows DPAPI 操作失败，请检查发布账户与密钥");
    }
    ensure!(!output.pbData.is_null(), "Windows DPAPI 返回空指针");
    let output = Output(output);
    // SAFETY: This slice does not outlive the guard or escape the callback.
    let bytes = unsafe { std::slice::from_raw_parts(output.0.pbData, output.0.cbData as usize) };
    consume(bytes)
}

#[cfg(not(windows))]
fn dpapi<T>(_data: &[u8], _protect: bool, _consume: impl FnOnce(&[u8]) -> Result<T>) -> Result<T> {
    bail!("发布工具需要 Windows DPAPI")
}

fn artifact(bytes: &[u8], extension: &str) -> Artifact {
    let sha256 = hash(bytes);
    Artifact {
        name: format!("pf-{sha256}.{extension}"),
        size: bytes.len(),
        sha256,
    }
}

fn publish(
    opts: &Options,
    key: &Ed25519KeyPair,
    target: &[u8],
    base: Option<&[u8]>,
) -> Result<Manifest> {
    let full = delta::full_encode(target)?;
    ensure!(
        delta::full_decode(&full, target.len())? == target,
        "完整包重建不一致"
    );
    let mut patch = None;
    if let Some(old) = base.filter(|&old| old != target) {
        let bytes = delta::make(old, target)?;
        if bytes.len() * 10 <= full.len() * 9 {
            ensure!(
                delta::apply(old, &bytes, target.len())? == target,
                "增量包重建不一致"
            );
            patch = Some((hash(old), bytes));
        }
    }

    let issued_at = Utc::now().timestamp();
    let artifact_full = artifact(&full, "pff");
    let release = Manifest {
        schema: manifest::SCHEMA,
        application: manifest::APPLICATION.to_owned(),
        platform: manifest::PLATFORM.to_owned(),
        version: opts.version.clone(),
        notes: opts.notes.clone(),
        issued_at,
        expires_at: issued_at + opts.days * 86_400,
        image_size: target.len(),
        image_sha256: hash(target),
        full_url: opts.signed_full_url(&artifact_full.name)?,
        full: artifact_full,
        delta: patch.as_ref().map(|(base_sha256, bytes)| Delta {
            base_sha256: base_sha256.clone(),
            artifact: artifact(bytes, "pfd"),
        }),
    };
    let signed = manifest::sign(&release, key)?;
    fs::create_dir(&opts.output).context("无法新建输出目录，请确认父目录存在且目标目录尚未创建")?;
    write_new(&opts.output.join(&release.full.name), &full)?;
    if let (Some(delta), Some((_, bytes))) = (&release.delta, patch) {
        write_new(&opts.output.join(&delta.artifact.name), &bytes)?;
    }
    write_new(&opts.output.join("manifest.json"), &signed)?;
    Ok(release)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(output: &Path) -> Options {
        Options {
            key: "unused".into(),
            public: None,
            feed_url: None,
            full_url: None,
            target: "unused".into(),
            version: Version::new(0, 2, 1),
            output: output.to_owned(),
            notes: "更新说明".into(),
            base: None,
            days: 12,
        }
    }

    fn ephemeral() -> Ed25519KeyPair {
        let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        parse_key(doc.as_ref()).unwrap()
    }

    #[test]
    fn publishing_checks_matching_key_and_app_before_staging() {
        let temp = tempfile::tempdir().unwrap();
        let key = ephemeral();
        let public = key.public_key().as_ref();
        let path = temp.path().join("public.bin");
        write_new(&path, public).unwrap();
        check_public(&key, &path).unwrap();
        assert!(check_public(&ephemeral(), &path).is_err());
        let url = "https://example.invalid/manifest.json";
        let previous = [b"Peregrine Falcon.exe".as_slice(), public, url.as_bytes()].concat();
        assert!(check_embedded(&previous, public, Some(url), None).is_err());
        let app = [image::APP.as_bytes(), public, url.as_bytes()].concat();
        check_embedded(&app, public, Some(url), None).unwrap();
        assert!(check_embedded(&app, ephemeral().public_key().as_ref(), None, None).is_err());
        assert!(
            check_embedded(
                &app,
                public,
                Some("https://old.invalid/manifest.json"),
                None
            )
            .is_err()
        );
        assert!(check_embedded(&app, public, Some(""), None).is_err());
        let cdn = "https://cdn.example.org/release/{file}";
        assert!(check_embedded(&app, public, Some(url), Some(cdn)).is_err());
        let app = [app.as_slice(), cdn.as_bytes()].concat();
        check_embedded(&app, public, Some(url), Some(cdn)).unwrap();
    }

    #[test]
    fn generated_mirrors_use_the_final_artifact_name_without_requiring_public_flag() {
        let temp = tempfile::tempdir().unwrap();
        let key = ephemeral();
        let feed = "https://example.org/releases/latest/download/manifest.json";
        let template = "https://cdn.example.org/releases/{file}";
        let fixed = "https://cdn.example.org/download/whole.pff";
        for (index, flags) in [
            vec![],
            vec!["--feed-url", feed],
            vec!["--feed-url", feed, "--full-url", template],
            vec!["--full-url", fixed],
        ]
        .into_iter()
        .enumerate()
        {
            let mut args = vec![
                "--target",
                "unused",
                "--key",
                "unused",
                "--output",
                "unused",
                "--version",
                "1.0.0",
            ];
            args.extend(flags);
            let mut opts =
                Options::parse(&args.into_iter().map(OsString::from).collect::<Vec<_>>()).unwrap();
            opts.output = temp.path().join(index.to_string());
            publish(&opts, &key, b"release", None).unwrap();
            let bytes = fs::read(opts.output.join("manifest.json")).unwrap();
            let release = manifest::verify(&bytes, key.public_key().as_ref()).unwrap();
            let expected = match index {
                0 => None,
                1 => Some(feed.replace("manifest.json", &release.full.name)),
                2 => Some(template.replace("{file}", &release.full.name)),
                _ => Some(fixed.into()),
            };
            assert_eq!(release.full_url, expected);
            assert!(opts.output.join(&release.full.name).is_file());
        }
    }

    #[test]
    fn parse_paths_and_reject_ambiguous_flags() {
        let valid = [
            "--target",
            "中文 路径",
            "--version",
            "0.2.1",
            "--key",
            "key",
            "--output",
            "out",
        ]
        .map(OsString::from);
        let opts = Options::parse(&valid).unwrap();
        assert_eq!(opts.days, 90);
        assert_eq!(opts.target, Path::new("中文 路径"));
        for tail in [
            "--key k",
            "--unknown x",
            "--base",
            "--days 0",
            "--days 181",
            "--feed-url http://a.example/manifest.json",
            "--full-url https://a.example/portable.zip",
            "--full-url https://a.example/{file}?token=x",
        ] {
            let mut args = valid.to_vec();
            args.extend(tail.split_whitespace().map(OsString::from));
            assert!(Options::parse(&args).is_err());
        }
        assert!(Options::parse(&[]).is_err());
    }

    #[test]
    fn release_with_a_useful_patch_round_trips_both_paths_and_preserves_existing_files() {
        let temp = tempfile::tempdir().unwrap();
        let opts = options(&temp.path().join("out"));
        let key = ephemeral();
        let base: Vec<u8> = (0..64_000u32).flat_map(u32::to_le_bytes).collect();
        let mut target = base.clone();
        target[16_000..16_128].fill(0x42);
        publish(&opts, &key, &target, Some(&base)).unwrap();
        let manifest_file = opts.output.join("manifest.json");
        let original = fs::read(&manifest_file).unwrap();
        let release = manifest::verify(&original, key.public_key().as_ref()).unwrap();
        assert_eq!(release.application, "paperwing");
        assert_eq!(release.version, opts.version);
        assert_eq!(release.expires_at - release.issued_at, 12 * 86_400);
        assert_eq!(release.image_sha256, hash(&target));
        assert_eq!(release.image_size, target.len());
        let full = fs::read(opts.output.join(&release.full.name)).unwrap();
        assert_eq!(release.full.sha256, hash(&full));
        assert_eq!(release.full.size, full.len());
        assert_eq!(
            delta::full_decode(&full, release.image_size).unwrap(),
            target
        );
        let delta = release.delta.unwrap();
        let bytes = fs::read(opts.output.join(&delta.artifact.name)).unwrap();
        assert_eq!(delta.artifact.sha256, hash(&bytes));
        assert_eq!(delta.artifact.size, bytes.len());
        assert_eq!(delta.base_sha256, hash(&base));
        assert!(bytes.len() * 10 <= full.len() * 9);
        assert_eq!(
            delta::apply(&base, &bytes, release.image_size).unwrap(),
            target
        );
        assert!(publish(&opts, &key, b"another", None).is_err());
        assert!(write_new(&manifest_file, b"another").is_err());
        assert_eq!(fs::read(manifest_file).unwrap(), original);
    }

    #[test]
    fn full_only_for_missing_identical_and_uneconomical_bases() {
        let key = ephemeral();
        let temp = tempfile::tempdir().unwrap();
        for (index, base) in [None, Some(b"a"), Some(b"b")].into_iter().enumerate() {
            let opts = options(&temp.path().join(index.to_string()));
            let release = publish(&opts, &key, b"a", base.map(|b| b.as_slice())).unwrap();
            assert!(release.delta.is_none());
            assert_eq!(fs::read_dir(&opts.output).unwrap().count(), 2);
        }
    }

    #[test]
    fn invalid_release_never_creates_output() {
        let temp = tempfile::tempdir().unwrap();
        let mut opts = options(&temp.path().join("out"));
        opts.notes = "invalid\0".into();
        assert!(publish(&opts, &ephemeral(), b"abc", None).is_err());
        assert!(!opts.output.exists());
    }

    #[cfg(windows)]
    #[test]
    fn user_dpapi_is_reversible_in_memory_and_rejects_non_key_data() {
        let message = b"DPAPI round trip test";
        let encrypted = dpapi(message, true, |bytes| Ok(bytes.to_vec())).unwrap();
        assert_ne!(encrypted, message);
        dpapi(&encrypted, false, |bytes| {
            assert_eq!(bytes, message);
            Ok(())
        })
        .unwrap();
        assert!(dpapi(&encrypted, false, parse_key).is_err());
    }
}
