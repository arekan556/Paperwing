//! Signed, opt-in desktop updates. Checking a feed never downloads an installer.
//! All network, disk and compression work runs outside GPUI and the transfer queue.
#[allow(dead_code)] // The publisher uses the encoder. The app only decodes.
mod delta;
mod image;
pub mod install;
mod manifest;

use anyhow::{Context, Result, bail, ensure};
use manifest::{Artifact, Manifest, hash};
use reqwest::{Client, redirect::Policy};
use semver::Version;
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    time::Duration,
};
use url::Url;

const PUBLIC_KEY: &[u8; 32] = include_bytes!("../../assets/update-key.bin");

pub fn validate_mirror(value: &str) -> Result<()> {
    manifest::expand_full_url(value, "update.pff").context("完整包地址无效")?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Web(Url),
    Local(PathBuf),
}

impl Source {
    pub fn web(value: &str) -> Result<Self> {
        ensure!(
            !value.trim().is_empty(),
            "请先填写更新源，或选择本地更新清单"
        );
        crate::preferences::feed(value.trim()).map(Self::Web)
    }

    fn sibling(&self, artifact: &Artifact) -> Result<Self> {
        // The name is already constrained to a single simple basename by verify().
        match self {
            Self::Web(url) => Ok(Self::Web(url.join(&artifact.name)?)),
            Self::Local(path) => Ok(Self::Local(path.with_file_name(&artifact.name))),
        }
    }
}

#[derive(Debug)]
pub struct Offer {
    signed: Vec<u8>,
    metadata: Manifest,
    source: Source,
    incremental: bool,
    full_override: Option<Url>,
}

impl Offer {
    pub fn version(&self) -> String {
        crate::display_version(&self.metadata.version.to_string()).to_owned()
    }
    pub fn notes(&self) -> &str {
        &self.metadata.notes
    }
    pub fn size(&self) -> usize {
        self.metadata
            .delta
            .as_ref()
            .filter(|_| self.incremental)
            .map_or(self.metadata.full.size, |d| d.artifact.size)
    }
    pub fn incremental(&self) -> bool {
        self.incremental
    }
}

pub enum Event {
    Current,
    Available(Box<Offer>),
    Progress {
        label: &'static str,
        percent: u8,
    },
    Ready {
        version: String,
        staged: install::Staged,
        method: &'static str,
    },
    Failed(String),
}

fn trusted_redirect(from: &Url, to: &Url) -> bool {
    if to.scheme() != "https" || !to.username().is_empty() || to.password().is_some() {
        return false;
    }
    from.origin() == to.origin()
        || (from.host_str() == Some("github.com")
            && from.port().is_none()
            && to.port().is_none()
            && matches!(
                to.host_str(),
                Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
            ))
}

fn client() -> Result<Client> {
    Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(12))
        .read_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(600))
        .user_agent(concat!("Peregrine-Falcon/", env!("CARGO_PKG_VERSION")))
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() <= 5
                && attempt
                    .previous()
                    .first()
                    .is_some_and(|from| trusted_redirect(from, attempt.url()))
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .context("无法创建更新连接")
}

type Progress<'a> = &'a dyn Fn(&'static str, u8) -> Result<()>;

async fn read_bytes(
    source: &Source,
    max: usize,
    label: &'static str,
    progress: Progress<'_>,
) -> Result<Vec<u8>> {
    progress(label, 0)?;
    let mut data = Vec::with_capacity(max.min(1024 * 1024));
    let mut last = 0;
    let mut push = |chunk: &[u8]| -> Result<()> {
        ensure!(chunk.len() <= max - data.len(), "更新文件超出声明大小");
        data.extend_from_slice(chunk);
        let percent = (data.len() * 100 / max) as u8;
        if percent > last {
            progress(label, percent)?;
            last = percent;
        }
        Ok(())
    };
    match source {
        Source::Web(url) => {
            let mut response = client()?
                .get(url.clone())
                .send()
                .await
                .map_err(|e| e.without_url())
                .context("更新连接失败")?;
            ensure!(
                response.status() == reqwest::StatusCode::OK,
                "更新源返回 {}",
                response.status()
            );
            ensure!(
                response.content_length().is_none_or(|n| n <= max as u64),
                "更新文件过大"
            );
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|e| e.without_url())
                .context("更新下载中断")?
            {
                push(&chunk)?;
            }
        }
        Source::Local(path) => {
            use std::io::Read;
            let meta =
                std::fs::symlink_metadata(path).context("请检查更新清单和数据包是否在同一目录")?;
            ensure!(
                meta.is_file() && meta.len() <= max as u64,
                "更新文件类型或大小无效"
            );
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(meta.file_attributes() & 0x400 == 0, "更新文件不能是链接");
            }
            let mut file = std::fs::File::open(path)?;
            let mut buf = vec![0; 64 * 1024];
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                push(&buf[..n])?;
            }
        }
    }
    Ok(data)
}

fn current(version: &Version) -> Result<bool> {
    let installed = Version::parse(env!("CARGO_PKG_VERSION"))?;
    Ok(!version.cmp_precedence(&installed).is_gt())
}

async fn inspect(
    source: Source,
    root: &Path,
    public: &[u8],
    progress: Progress<'_>,
) -> Result<Option<Offer>> {
    let signed = read_bytes(&source, manifest::MAX_MANIFEST, "检查更新", progress).await?;
    let metadata = manifest::verify(&signed, public)?;
    if current(&metadata.version)? {
        return Ok(None);
    }
    let incremental = if let Some(d) = &metadata.delta {
        progress("比对本地版本", 0)?;
        image::pack(root).is_ok_and(|base| hash(&base) == d.base_sha256)
    } else {
        false
    };
    Ok(Some(Offer {
        signed,
        metadata,
        source,
        incremental,
        full_override: None,
    }))
}

async fn fetch(
    source: &Source,
    artifact: &Artifact,
    label: &'static str,
    progress: Progress<'_>,
) -> Result<Vec<u8>> {
    let data = read_bytes(source, artifact.size, label, progress).await?;
    ensure!(
        data.len() == artifact.size && hash(&data) == artifact.sha256,
        "更新包完整性验证失败"
    );
    Ok(data)
}

fn full_sources(offer: &Offer) -> Result<Vec<Source>> {
    let mut sources = Vec::new();
    // Even a signed web URL may not turn local installation into a web request.
    if let Source::Web(_) = &offer.source {
        if let Some(override_url) = &offer.full_override {
            sources.push(Source::Web(override_url.clone()));
        }
        if let Some(signed) = &offer.metadata.full_url {
            let url = Source::Web(manifest::full_url(signed)?);
            if !sources.contains(&url) {
                sources.push(url);
            }
        }
    }
    let sibling = offer.source.sibling(&offer.metadata.full)?;
    if !sources.contains(&sibling) {
        sources.push(sibling);
    }
    Ok(sources)
}

async fn fetch_full(offer: &Offer, label: &'static str, progress: Progress<'_>) -> Result<Vec<u8>> {
    let mut failure = anyhow::anyhow!("完整包地址不可用");
    for (i, url) in full_sources(offer)?.into_iter().enumerate() {
        let text = if i == 0 {
            label
        } else {
            "改用备用完整包地址"
        };
        match fetch(&url, &offer.metadata.full, text, progress).await {
            Ok(body) => return Ok(body),
            Err(error) => failure = error,
        }
    }
    Err(failure)
}

fn verify_output(bytes: Vec<u8>, meta: &Manifest) -> Result<Vec<u8>> {
    ensure!(
        bytes.len() == meta.image_size && hash(&bytes) == meta.image_sha256,
        "还原后的程序与签名清单不符"
    );
    image::unpack(&bytes)?;
    Ok(bytes)
}

async fn materialize(
    offer: &Offer,
    root: &Path,
    public: &[u8],
    progress: Progress<'_>,
) -> Result<(Vec<u8>, &'static str)> {
    let meta = manifest::verify(&offer.signed, public)?;
    ensure!(
        offer.metadata == meta && !current(&meta.version)?,
        "清单已变化或版本无需更新"
    );
    let mut fallback = false;
    if let Some(d) = meta.delta.as_ref().filter(|_| offer.incremental) {
        let result: Result<Vec<u8>> = async {
            let base = image::pack(root)?;
            ensure!(hash(&base) == d.base_sha256, "安装目录已变化");
            let patch = fetch(
                &offer.source.sibling(&d.artifact)?,
                &d.artifact,
                "获取增量包",
                progress,
            )
            .await?;
            progress("还原增量包", 100)?;
            verify_output(delta::apply(&base, &patch, meta.image_size)?, &meta)
        }
        .await;
        if let Ok(image) = result {
            return Ok((image, "增量包"));
        }
        // A failed patch is never executed. Permission to fetch the full image
        // comes exclusively from the same, previously verified signed manifest.
        fallback = true;
    }
    let label = if fallback {
        "增量不可用，改用完整包"
    } else {
        "获取完整包"
    };
    let full = fetch_full(offer, label, progress).await?;
    progress("校验完整包", 100)?;
    let bytes = verify_output(delta::full_decode(&full, meta.image_size)?, &meta)?;
    Ok((
        bytes,
        if fallback {
            "已回退到完整包"
        } else {
            "完整包"
        },
    ))
}

enum Action {
    Check(Source),
    Get(Box<Offer>),
}

async fn run(action: Action, tx: &Sender<Event>) -> Result<Event> {
    let exe = std::env::current_exe()?;
    let root = exe.parent().context("无法识别安装目录")?;
    let progress = |label, percent| -> Result<()> {
        if tx.send(Event::Progress { label, percent }).is_err() {
            bail!("更新已取消");
        }
        Ok(())
    };
    match action {
        Action::Check(source) => Ok(match inspect(source, root, PUBLIC_KEY, &progress).await? {
            Some(offer) => Event::Available(Box::new(offer)),
            None => Event::Current,
        }),
        Action::Get(offer) => {
            let (bytes, method) = materialize(&offer, root, PUBLIC_KEY, &progress).await?;
            progress("准备安装", 100)?;
            let staged = install::stage(&offer.signed, &bytes)?;
            Ok(Event::Ready {
                version: offer.version(),
                staged,
                method,
            })
        }
    }
}

pub struct Work {
    pub rx: Receiver<Event>,
    cancel: Option<tokio::sync::oneshot::Sender<()>>,
}

impl Drop for Work {
    fn drop(&mut self) {
        if let Some(signal) = self.cancel.take() {
            let _ = signal.send(());
        }
    }
}

fn start(action: Action) -> Result<Work> {
    let (tx, rx) = mpsc::channel();
    let (signal, cancelled) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("pf-signed-update".into())
        .spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(anyhow::Error::from)
                .and_then(|rt| {
                    rt.block_on(async {
                        tokio::select! {
                            _=cancelled=>bail!("更新已取消"),
                            result=run(action,&tx)=>result,
                        }
                    })
                });
            let _ = tx.send(result.unwrap_or_else(|e| Event::Failed(format!("{e:#}"))));
        })?;
    Ok(Work {
        rx,
        cancel: Some(signal),
    })
}

pub fn check(source: Source) -> Result<Work> {
    start(Action::Check(source))
}
pub fn download(
    mut offer: Box<Offer>,
    full: bool,
    pref: &crate::preferences::Updates,
) -> Result<Work> {
    if full {
        offer.incremental = false;
    }
    if matches!(&offer.source, Source::Web(_)) {
        let mirror = if !pref.full_url.is_empty() {
            pref.full_url.trim()
        } else if offer.metadata.full_url.is_none() {
            pref.full_override()
        } else {
            ""
        };
        if !mirror.is_empty() {
            offer.full_override = Some(
                manifest::expand_full_url(mirror, &offer.metadata.full.name)
                    .context("完整包地址无效")?,
            );
        }
    }
    start(Action::Get(offer))
}

#[cfg(test)]
mod tests;
