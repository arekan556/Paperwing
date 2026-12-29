//! Platform-independent task state and validation shared by the UI and engine.
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose};
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
    pub flair: bool,
    pub flowers: bool,
    pub motion: bool,
}

impl Default for Effects {
    fn default() -> Self {
        Self {
            flair: true,
            flowers: true,
            motion: true,
        }
    }
}

impl Effects {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub gid: String,
    pub name: String,
    pub source: String,
    pub path: PathBuf,
    /// Captured from the verified staging file when it was published.
    /// A path alone cannot establish ownership of an older download.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) output_stamp: Option<crate::storage::output::Stamp>,
    pub status: Status,
    pub total: u64,
    pub done: u64,
    pub speed: u64,
    pub upload: u64,
    pub error: String,
    pub connections: u32,
    /// Optional ceiling for one ordinary HTTP transfer. Missing means automatic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_limit: Option<u32>,
    /// Live protocol status. Never infer a transfer from a cached snapshot.
    #[serde(skip)]
    pub peers: Option<PeerPhase>,
    /// Session-only counters, never endpoints, URLs, or cached network state.
    #[serde(skip)]
    pub diagnostics: Option<TransferDiagnostics>,
    /// Byte ranges use exclusive ends. Offsets are estimates for display only.
    #[serde(skip)]
    pub segments: Vec<(u64, u64, u64)>,
    /// Unix timestamp in seconds.
    pub created: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferDiagnostics {
    Ed2k(Ed2kDiagnostics),
    Http(HttpDiagnostics),
    Bt(BtDiagnostics),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HttpDiagnostics {
    pub limit: u32,
    pub target: u32,
    pub stalls: u32,
    pub retries: u32,
    pub handoffs: u32,
    pub cooling: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BtDiagnostics {
    pub attempts: usize,
    pub handshakes: usize,
    pub trackers: usize,
    pub tracker_peers: usize,
    pub dht_peers: usize,
    pub tcp: usize,
    pub utp: usize,
    pub connecting: u32,
    pub connected: u32,
    pub queued: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KadState {
    #[default]
    Off,
    Searching,
    NoBootstrap,
    Unavailable,
    Ready(u32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ed2kDiagnostics {
    pub candidates: u32,
    pub connecting: u32,
    pub confirmed: u32,
    pub queued: u32,
    pub transferring: u32,
    pub cooling: u32,
    pub best_rank: Option<u32>,
    pub next_retry: Option<std::time::Instant>,
    pub kad: KadState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerPhase {
    Resolving,
    Metadata {
        attempted: usize,
        answered: usize,
    },
    Checking,
    Connecting(u32),
    Sharing,
    Ed2k {
        tried: u32,
        connecting: u32,
        waiting: u32,
        transferring: u32,
    },
    Ed2kRetry(u32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Active,
    #[default]
    Waiting,
    Paused,
    Complete,
    Error,
    Removed,
    Seeding,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Active => "下载中",
            Self::Waiting => "等待中",
            Self::Paused => "已暂停",
            Self::Complete => "已完成",
            Self::Error => "下载失败",
            Self::Removed => "已删除",
            Self::Seeding => "做种中",
        }
    }

    pub fn is_finished(self) -> bool {
        matches!(self, Self::Complete | Self::Seeding)
    }

    pub fn is_running(self) -> bool {
        matches!(self, Self::Active | Self::Waiting | Self::Seeding)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub directory: PathBuf,
    pub concurrent: u32,
    /// Transfer limits in bytes per second. Zero disables the limit.
    pub download_limit: u64,
    pub upload_limit: u64,
    pub connections: u32,
    pub close_to_tray: bool,
    /// Separate the suggested action from a choice the user has confirmed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub close_choice_made: bool,
    #[serde(skip_serializing_if = "crate::preferences::Extra::is_default")]
    pub extra: Box<crate::preferences::Extra>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            directory: dirs::download_dir()
                .or_else(|| dirs::home_dir().map(|home| home.join("Downloads")))
                .unwrap_or_default(),
            concurrent: 6,
            download_limit: 0,
            upload_limit: 0,
            connections: 16,
            close_to_tray: cfg!(windows),
            close_choice_made: false,
            extra: Default::default(),
        }
    }
}

impl Settings {
    #[cfg(windows)]
    pub fn hides_on_close(&self) -> bool {
        self.close_choice_made && self.close_to_tray
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submission {
    /// A normalized network URI or an absolute path to local torrent metadata.
    pub source: String,
    pub directory: PathBuf,
    pub filename: Option<String>,
    pub paused: bool,
    /// Local torrents use visible row indices. Magnets use BEP 53 wire indices.
    pub files: Option<Vec<usize>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Video,
    Music,
    Archive,
    Document,
    Program,
    Other,
}

impl Category {
    pub fn label(self) -> &'static str {
        match self {
            Self::Video => "视频",
            Self::Music => "音乐",
            Self::Archive => "压缩包",
            Self::Document => "文档",
            Self::Program => "软件",
            Self::Other => "其他",
        }
    }
}

impl Task {
    pub fn peer_status(&self, displayed_rate: u64) -> Option<String> {
        if self.status != Status::Active {
            return None;
        }
        let text = match self.peers? {
            PeerPhase::Resolving => "正在获取种子信息".to_owned(),
            PeerPhase::Metadata {
                attempted,
                answered: 0,
            } => format!("正在获取种子信息 · 已尝试 {attempted} 个节点"),
            PeerPhase::Metadata { answered, .. } => {
                format!("正在获取种子信息 · {answered} 个节点已握手")
            }
            PeerPhase::Checking => "正在校验本地文件".to_owned(),
            PeerPhase::Ed2kRetry(attempt) => format!("等待第 {attempt} 次重新找源"),
            PeerPhase::Ed2k {
                tried,
                connecting,
                waiting,
                transferring,
            } => {
                if transferring > 0 {
                    if waiting > 0 {
                        format!("{transferring} 个来源传输中 · {waiting} 个等待上传")
                    } else {
                        format!("{transferring} 个来源传输中")
                    }
                } else if waiting > 0 {
                    format!("等待 {waiting} 个来源提供上传位置")
                } else if connecting > 0 {
                    format!("正在连接 {connecting} 个来源 · 已尝试 {tried} 个")
                } else if tried > 0 {
                    format!("继续找源 · 已尝试 {tried} 个")
                } else {
                    "正在查找电驴来源".to_owned()
                }
            }
            PeerPhase::Connecting(n) => format!("正在连接 {n} 个节点"),
            PeerPhase::Sharing if self.connections == 0 => "正在查找来源".to_owned(),
            PeerPhase::Sharing if displayed_rate == 0 => {
                format!("已连接 {} 个节点，等待数据", self.connections)
            }
            PeerPhase::Sharing => format!("已连接 {} 个节点", self.connections),
        };
        Some(text)
    }

    pub fn progress(&self) -> f32 {
        if self.status.is_finished() {
            1.0
        } else if self.total == 0 {
            0.0
        } else {
            self.done.min(self.total) as f32 / self.total as f32
        }
    }

    pub fn remaining_seconds(&self, rate: u64) -> Option<u64> {
        (self.status == Status::Active && rate > 0 && self.done < self.total)
            .then(|| (self.total - self.done).div_ceil(rate))
    }

    pub fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        query.is_empty()
            || self.name.to_lowercase().contains(&query)
            || self.source.to_lowercase().contains(&query)
    }

    pub fn category(&self) -> Category {
        if archive_volume(&self.name) {
            return Category::Archive;
        }
        let extension = Path::new(&self.name)
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match extension.as_str() {
            "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "ts" | "m4v" | "rmvb"
            | "m3u8" | "mpd" | "mpg" | "mpeg" | "3gp" | "ogv" => Category::Video,
            "mp3" | "flac" | "aac" | "ogg" | "wav" | "wma" | "m4a" | "opus" | "ape" | "aiff"
            | "oga" | "m4b" => Category::Music,
            "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "dmg" | "iso" | "zst" | "tgz"
            | "cab" | "img" => Category::Archive,
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "csv" | "epub"
            | "md" | "rtf" | "mobi" | "azw3" | "odt" | "ods" | "odp" => Category::Document,
            "exe" | "msi" | "deb" | "rpm" | "appimage" | "pkg" | "apk" | "snap" | "msix"
            | "msixbundle" | "appx" | "appxbundle" | "xapk" | "aab" | "jar" => Category::Program,
            _ => Category::Other,
        }
    }
}

pub fn format_eta(secs: u64) -> String {
    if secs >= 86_400 {
        return format!("{} 天 {} 小时", secs / 86_400, secs / 3600 % 24);
    }
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

pub fn bytes(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64;
    let mut unit = "B";
    for next in ["KB", "MB", "GB", "TB", "PB", "EB"] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    format!("{value:.1} {unit}")
}

pub fn rate(n: u64) -> String {
    format!("{}/s", bytes(n))
}

/// A bare number can be a version or page name. Only the conventional
/// three-digit, nonzero volume following a known archive type qualifies.
pub(crate) fn archive_volume(name: &str) -> bool {
    let leaf = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let Some((archive, index)) = leaf.rsplit_once('.') else {
        return false;
    };
    index.len() == 3
        && index != "000"
        && index.bytes().all(|b| b.is_ascii_digit())
        && archive.rsplit_once('.').is_some_and(|(base, ext)| {
            !base.is_empty() && (ext.eq_ignore_ascii_case("7z") || ext.eq_ignore_ascii_case("zip"))
        })
}

/// Validate the entire batch before dispatch so a bad line never causes a
/// partial submission. Keep the order of the first occurrence of each URI.
pub fn parse_submissions(
    input: &str,
    directory: &Path,
    filename: &str,
    paused: bool,
) -> Result<Vec<Submission>> {
    validate_directory(directory)?;
    if !filename.is_empty() {
        validate_filename(filename)?;
    }

    let mut seen = HashSet::new();
    let mut batch = Vec::new();
    for (index, line) in input.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let source =
            normalize_source(line).map_err(|err| anyhow::anyhow!("第 {} 行：{err}", index + 1))?;
        if !seen.insert(source_key(&source)) {
            continue;
        }
        if !filename.is_empty() {
            ensure!(batch.is_empty(), "批量下载时请留空文件名");
            ensure!(
                source.starts_with("http://") || source.starts_with("https://"),
                "仅 HTTP 和 HTTPS 链接支持自定义文件名"
            );
        }
        batch.push(Submission {
            source,
            directory: directory.into(),
            filename: (!filename.is_empty()).then(|| filename.to_owned()),
            paused,
            files: None,
        });
    }
    ensure!(!batch.is_empty(), "请输入下载链接或选择种子文件");
    Ok(batch)
}

/// Validate syntax without touching a potentially remote network share on the UI thread.
pub(crate) fn validate_directory(directory: &Path) -> Result<()> {
    ensure!(directory.is_absolute(), "请选择完整的下载目录");
    ensure!(
        !directory.to_string_lossy().contains(char::is_control),
        "下载目录包含无效字符"
    );
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let valid =
            |name: &std::ffi::OsStr| name.to_str().is_some_and(|s| validate_filename(s).is_ok());
        for component in directory.components() {
            let supported = match component {
                Component::Prefix(prefix) => match prefix.kind() {
                    Prefix::Disk(_) | Prefix::VerbatimDisk(_) => true,
                    Prefix::UNC(host, share) | Prefix::VerbatimUNC(host, share) => {
                        valid(host) && valid(share)
                    }
                    Prefix::DeviceNS(_) | Prefix::Verbatim(_) => false,
                },
                Component::Normal(name) => valid(name),
                Component::RootDir | Component::CurDir => true,
                Component::ParentDir => false,
            };
            ensure!(
                supported,
                "下载目录无效，请检查路径、特殊字符及系统保留名称"
            );
        }
    }
    Ok(())
}

/// The output name is one filename, never a subdirectory or a Windows device.
pub(crate) fn validate_filename(name: &str) -> Result<()> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    ensure!(
        !name.is_empty()
            && !device
            && !name.ends_with(['.', ' '])
            && !name
                .chars()
                .any(|ch| ch.is_control() || r#"\/:<>"|?*"#.contains(ch)),
        "文件名无效，请勿使用路径、特殊字符或系统保留名称"
    );
    Ok(())
}

pub(crate) fn normalize_source(line: &str) -> Result<String> {
    ensure!(!line.contains(char::is_control), "每行仅支持一个链接");
    if Path::new(line).is_absolute() {
        ensure!(
            line.to_ascii_lowercase().ends_with(".torrent"),
            "请选择 .torrent 种子文件"
        );
        return Ok(line.to_owned());
    }
    if is_btih(line) {
        return Ok(format!("magnet:?xt=urn:btih:{line}"));
    }
    if is_hex(line, 64) {
        bail!("暂不支持纯 BitTorrent v2 哈希，请使用 v1 哈希或混合磁力链接");
    }
    if let Some((scheme, data)) = line.split_once("://")
        && scheme.eq_ignore_ascii_case("thunder")
    {
        // Only accept network resources inside a Thunder wrapper. A copied
        // link must never cause a local metadata file to be opened.
        return network_uri(&decode_thunder(data)?);
    }
    network_uri(line)
}

fn is_hex(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|ch| ch.is_ascii_hexdigit())
}

fn is_btih(value: &str) -> bool {
    is_hex(value, 40)
        || (value.len() == 32
            && value
                .bytes()
                .all(|ch| ch.is_ascii_uppercase() || (b'2'..=b'7').contains(&ch)))
}

/// eD2k's pipe-delimited fields are not a URL authority. Detect the scheme
/// before passing user input to a parser that might repair the link.
pub(crate) fn has_ed2k_scheme(raw: &str) -> bool {
    raw.split_once(':')
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("ed2k"))
}

/// This local choice is validated against the exact manifest by the media
/// engine at download time. Credentials, paths and queries stay byte-exact.
pub(crate) fn valid_variant_fragment(fragment: &str) -> bool {
    let Some((index, digest)) = fragment
        .strip_prefix("pf-v1=")
        .and_then(|s| s.split_once('-'))
    else {
        return false;
    };
    index.parse::<u8>().is_ok_and(|n| n.to_string() == index)
        && digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

pub(crate) fn variant_origin(source: &str) -> &str {
    if let Some((origin, fragment)) = source.split_once('#')
        && valid_variant_fragment(fragment)
        && crate::engine::http::is_media(origin)
    {
        return origin;
    }
    source
}

fn network_uri(raw: &str) -> Result<String> {
    ensure!(
        !raw.chars().any(|ch| ch.is_control() || ch.is_whitespace()),
        "请每行填写一个链接，链接中的空格请写成 %20"
    );
    if has_ed2k_scheme(raw) {
        return Ok(crate::ed2k::FileLink::parse(raw)?.canonical());
    }
    if let Some((scheme, _)) = raw.split_once(':')
        && scheme.eq_ignore_ascii_case("sftp")
    {
        bail!("暂不支持 SFTP 链接，请使用 HTTP 或 HTTPS");
    }
    let mut url = Url::parse(raw).context("无效的下载链接")?;
    match url.scheme() {
        "http" | "https" => {
            // The URL parser repairs "https:///path" to "https://path/".
            // Do not silently reinterpret a path as a network destination.
            ensure!(
                url.host().is_some()
                    && raw.split_once("://").is_some_and(|(scheme, rest)| {
                        scheme.eq_ignore_ascii_case(url.scheme()) && !rest.starts_with(['/', '\\'])
                    }),
                "下载链接缺少主机地址"
            );
            reject_credentials(&url)?;
            // Only a pinned media choice may survive as part of a task key.
            if let Some(frag) = url.fragment()
                && frag.starts_with("pf-v1=")
                && crate::engine::http::is_media(url.as_str())
            {
                ensure!(valid_variant_fragment(frag), "视频选项无效，请重新选择画质");
            } else {
                url.set_fragment(None);
            }
        }
        "magnet" => {
            validate_magnet(&url)?;
        }
        _ => bail!("仅支持 HTTP、HTTPS、磁力链接、电驴文件链接及本地种子文件"),
    }
    Ok(url.into())
}

fn reject_credentials(url: &Url) -> Result<()> {
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "请移除链接中的明文用户名和密码"
    );
    Ok(())
}

pub(crate) type MagnetKey = (librqbit::dht::Id20, Option<Vec<usize>>);

pub(crate) fn magnet_key(input: &str) -> Option<MagnetKey> {
    let url = Url::parse(input).ok()?;
    if url.scheme() != "magnet" {
        return None;
    }
    validate_magnet(&url).ok()
}

/// Keep the first original URI for dispatch. A BT identity includes BEP 53
/// file choices, while an eD2k name is only a local label for hash and size.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum SourceKey {
    Magnet(MagnetKey),
    Ed2k([u8; 16], u64),
    Exact(String),
}

pub(crate) fn source_key(source: &str) -> SourceKey {
    if source.starts_with("magnet:")
        && let Some(key) = magnet_key(source)
    {
        return SourceKey::Magnet(key);
    }
    if source.starts_with("ed2k:")
        && let Ok(file) = crate::ed2k::FileLink::parse(source)
    {
        return SourceKey::Ed2k(file.hash, file.size);
    }
    SourceKey::Exact(source.to_owned())
}

fn validate_magnet(url: &Url) -> Result<MagnetKey> {
    ensure!(
        url.cannot_be_a_base() && url.path().is_empty(),
        "磁力链接应以 magnet:? 开头"
    );
    // Bound file selections before the engine parser can expand index ranges.
    let files = crate::engine::bt::magnet_selection(url)?;
    let mut v1 = None;
    let mut v2 = false;
    for (key, value) in url.query_pairs() {
        if key == "tr"
            && let Ok(tracker) = Url::parse(&value)
        {
            reject_credentials(&tracker)?;
        }
        if key != "xt" {
            continue;
        }
        if let Some(hash) = value.strip_prefix("urn:btih:").filter(|s| is_btih(s)) {
            // Validate the alphabet and exact length before decoding. Both
            // accepted encodings identify the same 20 bytes in the BT engine.
            let id = hash
                .parse::<librqbit::dht::Id20>()
                .context("无效的 BT 哈希值")?;
            ensure!(
                v1.is_none_or(|other| other == id),
                "磁力链接包含不同的 BT 哈希值"
            );
            v1 = Some(id);
        } else if value
            .strip_prefix("urn:btmh:1220")
            .is_some_and(|hash| is_hex(hash, 64))
        {
            v2 = true;
        } else {
            bail!("磁力链接的 xt 参数无效，请检查哈希值和格式");
        }
    }
    ensure!(v1.is_some() || v2, "磁力链接缺少有效的 xt 参数");
    let id = v1.context("暂不支持纯 BitTorrent v2 链接，请使用 v1 或混合磁力链接")?;
    Ok((id, files))
}

pub(crate) fn decode_thunder(data: &str) -> Result<String> {
    let data = percent_encoding::percent_decode_str(data)
        .decode_utf8()
        .context("迅雷链接编码无效")?;
    let data = data.trim_end_matches('=');
    let payload = general_purpose::STANDARD_NO_PAD
        .decode(data)
        .or_else(|_| general_purpose::URL_SAFE_NO_PAD.decode(data))
        .context("迅雷链接编码无效")?;
    let body = payload
        .strip_prefix(b"AA")
        .and_then(|v| v.strip_suffix(b"ZZ"))
        .context("迅雷链接格式无效")?;
    // Older Chinese clients encoded the URL as GBK instead of UTF-8.
    if let Ok(text) = std::str::from_utf8(body) {
        return Ok(text.into());
    }
    encoding_rs::GBK
        .decode_without_bom_handling_and_without_replacement(body)
        .map(|s| s.into_owned())
        .context("无法读取迅雷链接")
}

#[cfg(test)]
mod tests {
    use super::*;

    const URI: &str = "https://example.org/file.zip?token=a%2Fb+z";
    const ISO: &str = "ed2k://|file|zh-cn_falcon_demo_archive_set_4_x64.iso|5829044224|EF68EB4F1F5DC60EC76354786BC05C01|/";
    const UPDATED: &str = "ed2k://|file|zh-cn_falcon_demo_archive_set_2_x64.iso|6557558784|6DBE9491E4C28661C858D40AFFD97814|/";

    fn thunder(uri: &str) -> String {
        let wrapped = general_purpose::STANDARD.encode(format!("AA{uri}ZZ"));
        format!("Thunder://{wrapped}")
    }

    #[test]
    fn batch_keeps_order_and_deduplicates_after_normalizing() -> Result<()> {
        let dir = std::env::temp_dir();
        let wrapped = thunder(&format!("{URI}#mirror"));
        let input = format!(" # comment\r\n {URI}#one\n\nHTTP://host/file\r\n{wrapped}");
        let batch = parse_submissions(&input, &dir, "", true)?;
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0].source, URI);
        assert_eq!(batch[1].source, "http://host/file");
        assert!(batch.iter().all(|s| s.paused && s.directory == dir));
        assert!(parse_submissions(&input, &dir, "name.zip", false).is_err());
        let invalid = format!("{input}\nfile:///private/file");
        let err = parse_submissions(&invalid, &dir, "", false).expect_err("bad line");
        assert!(err.to_string().contains("第 6 行"));
        Ok(())
    }

    #[test]
    fn media_choice_keeps_only_a_canonical_manifest_selector() -> Result<()> {
        let digest = "ae".repeat(32);
        for extension in ["mpd", "M3U8"] {
            let plain = format!("https://example.org/course.{extension}?ref=%2F+A%23");
            let choice = format!("{plain}#pf-v1=10-{digest}");
            assert_eq!(network_uri(&choice)?, choice);
            assert_eq!(network_uri(&format!("{plain}#ignored"))?, plain);
            for invalid in ["+1", "01", "256", "", "1.0"] {
                assert!(network_uri(&format!("{plain}#pf-v1={invalid}-{digest}")).is_err());
            }
            for bad in [
                digest.to_uppercase(),
                "a".repeat(63),
                "b".repeat(65),
                "g".repeat(64),
            ] {
                assert!(network_uri(&format!("{plain}#pf-v1=0-{bad}")).is_err());
            }
        }
        assert_eq!(network_uri(&format!("{URI}#pf-v1=0-{digest}"))?, URI);
        Ok(())
    }

    #[test]
    fn http_identity_preserves_escaped_paths_and_query_but_ignores_fragments() -> Result<()> {
        let uri = "https://example.org/a%20b%23c?sig=%2B%23%26+%2F&key=1&key=2";
        let input = format!("{uri}#first\n{uri}#second\n{uri}\n{uri}&p=3");
        let batch = parse_submissions(&input, &std::env::temp_dir(), "", false)?;
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0].source, uri);
        assert_eq!(batch[1].source, format!("{uri}&p=3"));
        Ok(())
    }

    #[test]
    fn ed2k_clipboard_and_thunder_drafts_submit_the_same_canonical_files() -> Result<()> {
        let dir = std::env::temp_dir();
        let wrapped = thunder(&UPDATED.to_ascii_lowercase());
        let raw = format!("{ISO}\r\n{wrapped}\r\n{UPDATED}\r\n{}", thunder(ISO));
        let draft = crate::clipboard::links(&raw, false).expect("valid clipboard draft");
        assert_eq!(draft, format!("{ISO}\n{UPDATED}"));
        for text in [raw, draft] {
            let tasks = parse_submissions(&text, &dir, "", true)?;
            assert_eq!(tasks.len(), 2);
            assert_eq!(tasks[0].source, ISO);
            assert_eq!(tasks[1].source, UPDATED);
            assert!(tasks.iter().all(|t| {
                t.paused && t.directory == dir && t.filename.is_none() && t.files.is_none()
            }));
        }
        assert!(parse_submissions(ISO, &dir, "other.iso", false).is_err());
        Ok(())
    }

    #[test]
    fn ed2k_errors_abort_mixed_batches_even_inside_thunder() {
        let dir = std::env::temp_dir();
        for invalid in [
            ISO.replace("zh-cn", "..%2Fzh-cn"),
            ISO.replace("zh-cn", "%252e%252e%255czh-cn"),
            ISO.replace("5829044224", "0"),
            ISO.replace("EF68", "????"),
            format!("{ISO}|sources,127.0.0.1:80|/"),
        ] {
            for source in [thunder(&invalid), invalid] {
                let input = format!("{URI}\n{ISO}\n{source}");
                let error = parse_submissions(&input, &dir, "", false).expect_err("invalid link");
                assert!(error.to_string().contains("第 3 行"));
            }
        }
        assert!(normalize_source(&thunder(&thunder(ISO))).is_err());
    }

    #[test]
    fn unsupported_or_ambiguous_network_sources_also_fail_inside_thunder() {
        for raw in [
            "SFTP://host/private",
            "ed2k://|file|NUL.iso|123|0123456789abcdef0123456789abcdef|/",
            "https://user:secret@host/file",
            "https://user@host/file",
            "http://:secret@host/file",
            "https://host/a http://host/b",
            "https://host/a\thttp://host/b",
            "https://host/a\u{3000}b",
        ] {
            for source in [raw.to_owned(), thunder(raw)] {
                let error = normalize_source(&source).expect_err("invalid transfer");
                assert!(!error.to_string().contains("secret"));
            }
        }
    }

    #[test]
    fn thunder_supports_legacy_chinese_but_never_local_paths() -> Result<()> {
        let text = "AAhttps://example.org/安装包.zipZZ";
        let (gbk, _, _) = encoding_rs::GBK.encode(text);
        let data = general_purpose::STANDARD.encode(gbk);
        assert_eq!(
            normalize_source(&format!("thunder://{data}"))?,
            "https://example.org/%E5%AE%89%E8%A3%85%E5%8C%85.zip"
        );
        for payload in [
            "AAfile:///tmp/local.torrentZZ",
            "AA/tmp/file.torrentZZ",
            URI,
        ] {
            let encoded = general_purpose::STANDARD.encode(payload);
            assert!(normalize_source(&format!("thunder://{encoded}")).is_err());
        }
        Ok(())
    }

    #[test]
    fn accepts_v1_hashes_hybrid_magnets_and_local_metadata() -> Result<()> {
        for hash in ["a".repeat(40), "A2".repeat(16)] {
            let magnet = format!("magnet:?xt=urn:btih:{hash}");
            assert_eq!(normalize_source(&hash)?, magnet);
            assert_eq!(normalize_source(&magnet)?, magnet);
            let hybrid = format!("{magnet}&xt=urn:btmh:1220{}&dn=My%20File", "aa".repeat(32));
            assert_eq!(normalize_source(&hybrid)?, hybrid);
            assert_eq!(normalize_source(&thunder(&hybrid))?, hybrid);
            assert!(librqbit::Magnet::parse(&hybrid)?.as_id20().is_some());
        }
        let path = std::env::temp_dir().join("种子 1.TORRENT");
        assert_eq!(Path::new(&normalize_source(&path.to_string_lossy())?), path);
        for raw in [
            "magnet:?xt=urn:btih:1234",
            "ed2k://|server|foo|80|/",
            "file.torrent",
            "https:///missing-host",
            "http:example.org",
        ] {
            assert!(normalize_source(raw).is_err());
        }
        Ok(())
    }

    #[test]
    fn unsupported_magnets_fail_before_dispatch_even_in_mixed_batches() {
        let hash = "a".repeat(40);
        let v1 = format!("magnet:?xt=urn:btih:{hash}");
        let hash_v2 = "A".repeat(64);
        for raw in [
            hash_v2.clone(),
            format!("magnet:?xt=urn:btmh:1220{hash_v2}"),
            format!("magnet:?XT=urn:btih:{hash}"),
            format!("magnet:?xt=URN:BTIH:{hash}"),
            format!("magnet://host?xt=urn:btih:{hash}"),
            format!("{v1}&so=0-9999999999"),
            format!("{v1}&%73%6F=1-99999999"),
            format!("{v1}&xt=urn:btmh:1220invalid"),
            format!("{v1}&xt=urn:other:{hash}"),
            format!("{v1}&tr=https%3A%2F%2Fuser%3Asecret%40tracker.test"),
        ] {
            for source in [thunder(&raw), raw] {
                let input = format!("{URI}\n{source}");
                let error = parse_submissions(&input, &std::env::temp_dir(), "", false)
                    .expect_err("invalid magnet");
                assert!(error.to_string().contains("第 2 行"));
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn validates_drive_and_unc_roots_and_every_destination_component() {
        for directory in [
            r"C:\",
            r"D:\下载\my files",
            r"D:/valid/path",
            r"\\server\share\folder",
            r"\\server\C$\folder",
            r"\\?\C:\folder",
            r"\\?\UNC\server\share\folder",
        ] {
            assert!(
                validate_directory(Path::new(directory)).is_ok(),
                "{directory}"
            );
        }
        for directory in [
            r"C:relative",
            r"\missing-drive",
            r"D:\nul\ok",
            r"C:\bad:stream",
            r"C:\one?\two",
            r"D:\..",
            r"D:\trailing. ",
            r"\\server\share\COM1.txt",
            r"\\.\pipe\download",
            r"\\?\GLOBALROOT\Device",
        ] {
            assert!(
                parse_submissions(URI, Path::new(directory), "", false).is_err(),
                "{directory}"
            );
        }
    }

    #[test]
    fn file_names_cannot_select_another_directory_or_device() -> Result<()> {
        let dir = std::env::temp_dir();
        for name in [
            "..",
            "../escape",
            r"..\file.zip",
            "file:stream",
            "COM1.zip",
            "Nul .txt",
            "Lpt².txt",
            "file.",
            "trailing ",
            "a\nb",
            "bad?.zip",
        ] {
            assert!(parse_submissions(URI, &dir, name, false).is_err(), "{name}");
        }
        let batch = parse_submissions(URI, &dir, "文件 (1).zip", false)?;
        assert_eq!(batch[0].filename.as_deref(), Some("文件 (1).zip"));
        assert!(parse_submissions(URI, Path::new("relative"), "", false).is_err());
        Ok(())
    }

    #[test]
    fn progress_and_eta_handle_missing_or_inconsistent_counters() {
        let mut task = Task {
            status: Status::Active,
            speed: 4,
            ..Task::default()
        };
        assert_eq!(task.progress(), 0.0);
        assert_eq!(task.remaining_seconds(task.speed), None);
        task.total = 241;
        assert_eq!(task.remaining_seconds(0), None);
        assert_eq!(
            task.remaining_seconds(task.speed)
                .map(format_eta)
                .as_deref(),
            Some("00:01:01")
        );
        assert_eq!(format_eta(90_000), "1 天 1 小时");
        task.done = 300;
        assert_eq!(task.progress(), 1.0);
        assert_eq!(task.remaining_seconds(task.speed), None);
        task.status = Status::Seeding;
        task.total = 0;
        assert!(task.status.is_running() && task.status.is_finished());
        assert_eq!(task.progress(), 1.0);
        assert_eq!(rate(1536), "1.5 KB/s");
        assert_eq!(bytes(1024 * 1024), "1.0 MB");
    }

    #[test]
    fn common_download_formats_and_archive_volumes_use_their_file_category() {
        for (category, names) in [
            (
                Category::Archive,
                "a.tgz a.cab a.img a.7z.001 a.zip.010 a.part01.rar",
            ),
            (
                Category::Program,
                "a.msixbundle a.appx a.appxbundle a.xapk a.aab a.jar",
            ),
            (Category::Video, "a.ogv a.3gp"),
            (Category::Music, "a.aiff a.oga a.m4b"),
            (Category::Document, "a.odp a.ods a.odt a.azw3"),
            (Category::Other, "a.001 a.zip.000 a.mp4.003 a.tmp"),
        ] {
            for name in names.split_ascii_whitespace() {
                let task = Task {
                    name: name.to_uppercase(),
                    ..Task::default()
                };
                assert_eq!(task.category(), category, "{name}");
            }
        }
    }

    #[test]
    fn category_and_search_match_display_name_without_case_sensitivity() {
        let task = Task {
            name: "假期 Film.MKV".into(),
            source: URI.into(),
            ..Task::default()
        };
        assert_eq!(task.category(), Category::Video);
        assert!(task.matches("假期 film"));
        assert!(task.matches(" EXAMPLE.ORG "));
        assert!(!task.matches("another"));
    }
}
