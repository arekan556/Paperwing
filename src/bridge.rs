//! Native Messaging is local and origin-bound. Only drafts can open the GUI.
//! Automatic capture adds a receipt so the browser can wait for admission.
mod progress;
mod receipts;

use anyhow::{Context, Result, ensure};
pub(crate) use progress::Progress;
pub use receipts::{claim_for, finish, pending};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File, TryLockError},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};
use url::Url;
use uuid::Uuid;

#[cfg(test)]
const ORIGIN: &str = "chrome-extension://ibmcjdmkoiibgppmlaojiffhajnemknk/";
const MAX_BYTES: usize = 128 * 1024;
const MAX_LINKS: usize = 100;
const MAX_CAPTURE_BYTES: usize = 8192;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    links: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Request {
    Manual(Draft),
    Control(Operation),
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Operation {
    Ping {
        browser: String,
        version: String,
        automatic: bool,
    },
    Capture {
        browser: String,
        version: String,
        url: String,
    },
    Poll {
        receipt: String,
    },
    Cancel {
        receipt: String,
    },
    Progress {
        receipts: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Incoming {
    pub links: String,
    pub receipt: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heartbeat {
    pub version: String,
    pub automatic: bool,
    pub seen_secs: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LastSeen {
    version: String,
    automatic: bool,
    timestamp: u64,
}

fn now_ms() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

fn client(browser: &str, version: &str) -> Result<()> {
    ensure!(matches!(browser, "chrome" | "edge"), "未知浏览器");
    ensure!(
        version.len() <= 23
            && version.split('.').count() <= 4
            && version
                .split('.')
                .all(|part| { part.parse::<u16>().is_ok_and(|v| v.to_string() == part) }),
        "扩展版本无效"
    );
    Ok(())
}

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Also exclude directory junctions and other reparse points.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

fn check_dir(path: &Path) -> Result<()> {
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_dir() && !linked(&meta), "无效的接入目录");
    Ok(())
}

fn directory(profile: &Path, name: &str) -> Result<PathBuf> {
    ensure!(profile.is_absolute(), "无效的应用目录");
    fs::create_dir_all(profile)?;
    check_dir(profile)?;
    let path = profile.join(name);
    fs::create_dir_all(&path)?;
    check_dir(&path)?;
    Ok(path)
}

fn read_limited(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_file() && !linked(&meta), "无效的接入文件");
    let mut data = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= limit, "接入文件过大");
    Ok(data)
}

fn store(path: &Path, data: &impl Serialize, create: bool) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("无效的接入路径")?)?;
    file.write_all(&serde_json::to_vec(data)?)?;
    file.as_file().sync_all()?;
    if create {
        file.persist_noclobber(path)?;
    } else {
        file.persist(path)?;
    }
    Ok(())
}

/// Read-only, including when no browser has ever connected.
pub fn heartbeat(profile: &Path, browser: &str) -> Option<Heartbeat> {
    if !profile.is_absolute() || !matches!(browser, "chrome" | "edge") {
        return None;
    }
    let dir = profile.join("bridge");
    check_dir(profile).ok()?;
    check_dir(&dir).ok()?;
    let data = read_limited(&dir.join(format!("{browser}.json")), 256).ok()?;
    let last: LastSeen = serde_json::from_slice(&data).ok()?;
    client(browser, &last.version).ok()?;
    Some(Heartbeat {
        version: last.version,
        automatic: last.automatic,
        seen_secs: now_ms().ok()?.checked_sub(last.timestamp)? / 1000,
    })
}

fn public_address(url: &Url) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let name = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    if !name.contains('.')
        || name.split('.').any(str::is_empty)
        || name == "home.arpa"
        || name.contains(':')
        || [
            ".local",
            ".localhost",
            ".internal",
            ".lan",
            ".home",
            ".localdomain",
            ".home.arpa",
            ".intranet",
        ]
        .iter()
        .any(|suffix| name.ends_with(suffix))
    {
        return false;
    }
    if let Ok(ip) = name.parse::<std::net::Ipv4Addr>() {
        let [a, b, c, _] = ip.octets();
        return !(ip.is_private()
            || ip.is_loopback()
            || ip.is_link_local()
            || ip.is_documentation()
            || a == 0
            || a >= 224
            || (a == 192 && matches!((b, c), (0, 0) | (88, 99)))
            || (a == 100 && (64..=127).contains(&b))
            || (a == 198 && matches!(b, 18 | 19)));
    }
    true
}

fn private_key_name(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "authorization"
            | "password"
            | "pwd"
            | "passwd"
            | "cookie"
            | "access_token"
            | "refresh_token"
            | "api_key"
            | "apikey"
            | "sessionid"
            | "token"
            | "auth"
            | "signature"
            | "sig"
            | "secret"
            | "session"
            | "x-amz-signature"
            | "x-goog-signature"
            | "id_token"
            | "client_secret"
    )
}

fn public_tracker(value: &str) -> bool {
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    if !matches!(url.scheme(), "udp" | "https" | "http")
        || !public_address(&url)
        || url.query_pairs().any(|(k, _)| private_key_name(&k))
    {
        return false;
    }
    // Non-special URLs like udp:// do not otherwise canonicalize abbreviated
    // numeric IPv4 hosts in the same way a browser does for HTTPS.
    url.scheme() != "udp"
        || url.host_str().is_some_and(|host| {
            Url::parse(&format!("https://{host}/")).is_ok_and(|v| public_address(&v))
        })
}

pub(crate) fn allowed_link(raw: &str, capture: bool) -> bool {
    if raw.contains(|c: char| c.is_whitespace() || c.is_control() || c == '\\') {
        return false;
    }
    // Browser drafts carry the unwrapped file link. Never issue a capture
    // receipt for it, or accept a server list or additional source fields.
    if crate::model::has_ed2k_scheme(raw) {
        return !capture && crate::ed2k::FileLink::parse(raw).is_ok();
    }
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    let magnet = url.scheme() == "magnet";
    // Automatic capture may never carry tracker links, query parameters or
    // fragments. Manual drafts still support public magnets and queries.
    if capture
        && (url.scheme() != "https"
            || raw.len() > MAX_CAPTURE_BYTES
            || url.query().is_some()
            || url.fragment().is_some()
            || percent_encoding::percent_decode_str(raw).any(|b| b.is_ascii_control()))
    {
        return false;
    }
    let mut valid_hash = false;
    for (key, value) in url.query_pairs() {
        if private_key_name(&key)
            || (magnet && key.eq_ignore_ascii_case("tr") && !public_tracker(&value))
        {
            return false;
        }
        if magnet
            && key == "xt"
            && let Some(hash) = value.strip_prefix("urn:btih:")
        {
            valid_hash |= (hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
                || (hash.len() == 32
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || (b'2'..=b'7').contains(&b)));
        }
    }
    if magnet {
        raw.starts_with("magnet:?")
            && valid_hash
            && crate::engine::bt::magnet_selection(&url).is_ok()
    } else {
        matches!(url.scheme(), "http" | "https")
            && raw.split_once("://").is_some_and(|(scheme, rest)| {
                scheme.eq_ignore_ascii_case(url.scheme())
                    && rest
                        .split(['/', '?', '#'])
                        .next()
                        .is_some_and(|authority| !authority.is_empty() && !authority.contains('@'))
            })
            && public_address(&url)
    }
}

fn validate(draft: &Draft, capture: bool) -> Result<()> {
    let limit = if capture { 1 } else { MAX_LINKS };
    ensure!((1..=limit).contains(&draft.links.len()), "链接数量无效");
    ensure!(
        draft.links.iter().all(|raw| allowed_link(raw, capture)),
        "不支持的链接"
    );
    Ok(())
}

fn read_frame(mut input: impl Read) -> Result<Vec<u8>> {
    let mut len = [0; 4];
    input.read_exact(&mut len)?;
    let n = u32::from_ne_bytes(len) as usize;
    ensure!((1..=MAX_BYTES).contains(&n), "消息长度无效");
    let mut data = vec![0; n];
    input.read_exact(&mut data)?;
    Ok(data)
}

fn write_frame(mut out: impl Write, reply: Result<Value>) -> Result<()> {
    // Never echo paths, private URLs, or system errors to the extension.
    let body = serde_json::to_vec(
        &reply.unwrap_or_else(|_| json!({"ok":false,"error":"请求失败，请检查链接和应用目录。"})),
    )?;
    out.write_all(&(body.len() as u32).to_ne_bytes())?;
    out.write_all(&body)?;
    out.flush()?;
    Ok(())
}

fn start_desktop() -> Result<()> {
    let mut cmd = Command::new(std::env::current_exe()?);
    // The GUI must not keep the browser's input/output pipes open.
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        match cmd.creation_flags(CREATE_BREAKAWAY_FROM_JOB).spawn() {
            Ok(_child) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                cmd.creation_flags(0);
            }
            Err(e) => return Err(e.into()),
        }
    }
    let _child = cmd.spawn()?;
    Ok(())
}

fn lock_file(path: &Path) -> Result<File> {
    match path.symlink_metadata() {
        Ok(meta) => ensure!(meta.is_file() && !linked(&meta), "无效的接入锁"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?)
}

fn enqueue(
    profile: &Path,
    origin: &str,
    input: impl Read,
    launch: impl FnOnce() -> Result<()>,
) -> Result<Value> {
    ensure!(
        crate::browser_install::trusted_extension_origin(origin) && profile.is_absolute(),
        "拒绝未知来源"
    );
    let bytes = read_frame(input)?;
    ensure!(
        bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{'),
        "消息格式无效"
    );
    let (draft, capture) = match serde_json::from_slice::<Request>(&bytes)? {
        Request::Manual(draft) => (draft, false),
        Request::Control(Operation::Ping {
            browser,
            version,
            automatic,
        }) => {
            client(&browser, &version)?;
            let dir = directory(profile, "bridge")?;
            let last = LastSeen {
                version,
                automatic,
                timestamp: now_ms()?,
            };
            store(&dir.join(format!("{browser}.json")), &last, false)?;
            receipts::cleanup(profile, &dir);
            return Ok(json!({
                "ok": true,
                "version": env!("CARGO_PKG_VERSION"),
                "features": ["draft", "capture", "progress"]
            }));
        }
        Request::Control(Operation::Capture {
            browser,
            version,
            url,
        }) => {
            client(&browser, &version)?;
            (Draft { links: vec![url] }, true)
        }
        Request::Control(Operation::Poll { receipt }) => {
            let status = receipts::status(profile, &receipt, false)?;
            return Ok(json!({"ok":true, "status":status}));
        }
        Request::Control(Operation::Cancel { receipt }) => {
            let status = receipts::status(profile, &receipt, true)?;
            return Ok(json!({"ok":true, "status":status}));
        }
        Request::Control(Operation::Progress { receipts }) => {
            return progress::query(profile, &receipts);
        }
    };
    validate(&draft, capture)?;
    let inbox = directory(profile, "inbox")?;
    let lock = lock_file(&profile.join("profile.lock"))?;
    let start = match lock.try_lock() {
        Ok(()) => true,
        Err(TryLockError::WouldBlock) => false,
        Err(TryLockError::Error(e)) => return Err(e.into()),
    };
    let id = Uuid::new_v4().simple().to_string();
    let path = if capture {
        receipts::begin(profile, &id, &draft.links[0])?;
        inbox.join(format!("capture-{id}.json"))
    } else {
        inbox.join(format!("draft-{id}.json"))
    };
    if let Err(error) = store(&path, &draft, true) {
        if capture {
            let _ = finish(profile, &id, false);
        }
        return Err(error);
    }
    drop(lock);
    #[cfg(windows)]
    if !start {
        // Wake only the profile that accepted a validated, persisted draft.
        // Hand over foreground permission while the browser action is fresh.
        crate::tray::wake_existing(crate::tray::profile_id(profile));
    }
    if start && let Err(error) = launch() {
        let _ = fs::remove_file(&path);
        if capture {
            let _ = finish(profile, &id, false);
        }
        return Err(error);
    }
    Ok(if capture {
        json!({"ok":true, "receipt":id})
    } else {
        json!({"ok":true})
    })
}

fn disconnected(error: &anyhow::Error) -> bool {
    error.downcast_ref::<io::Error>().is_some_and(|e| {
        matches!(
            e.kind(),
            io::ErrorKind::BrokenPipe
                | io::ErrorKind::UnexpectedEof
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
        )
    })
}

/// A connectNative port can serialize all receipt polls and cancellations
/// through one process. A one-shot sendNativeMessage disconnects on reply.
fn serve(
    profile: &Path,
    origin: &str,
    mut input: impl Read,
    mut output: impl Write,
    mut launch: impl FnMut() -> Result<()>,
) -> Result<()> {
    loop {
        let result = enqueue(profile, origin, &mut input, &mut launch);
        if result.as_ref().is_err_and(disconnected) {
            return Ok(());
        }
        let reply = result.as_ref().ok();
        let keep_open = reply.is_some_and(|value| value.get("status").is_some());
        let issued = reply
            .and_then(|value| value["receipt"].as_str())
            .map(str::to_owned);
        if let Err(error) = write_frame(&mut output, result) {
            // If the extension never received its receipt it cannot resolve
            // the draft. Withdraw it unless the desktop has already claimed it.
            if let Some(id) = issued {
                let _ = receipts::status(profile, &id, true);
            }
            if disconnected(&error) {
                return Ok(());
            }
            return Err(error);
        }
        if !keep_open {
            return Ok(());
        }
    }
}

pub fn host(profile: &Path, origin: &str) -> Result<()> {
    serve(
        profile,
        origin,
        io::stdin().lock(),
        io::stdout().lock(),
        start_desktop,
    )
}

fn next_draft(inbox: &Path) -> Result<Option<(PathBuf, Option<String>)>> {
    if !inbox.try_exists()? {
        return Ok(None);
    }
    check_dir(inbox)?;
    let mut first = None;
    for item in fs::read_dir(inbox)? {
        let item = item?;
        let name = item.file_name();
        let Some(stem) = name.to_str().and_then(|s| s.strip_suffix(".json")) else {
            continue;
        };
        let receipt = if let Some(id) = stem.strip_prefix("capture-") {
            if !receipts::valid(id) {
                continue;
            }
            Some(id.to_owned())
        } else if stem
            .strip_prefix("draft-")
            .is_some_and(|id| id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            None
        } else {
            continue;
        };
        let meta = match item.metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            meta => meta?,
        };
        if !meta.is_file() || linked(&meta) {
            continue;
        }
        let candidate = (meta.modified()?, item.path(), receipt);
        if first.as_ref().is_none_or(|old| &candidate < old) {
            first = Some(candidate);
        }
    }
    Ok(first.map(|(_, path, receipt)| (path, receipt)))
}

/// The sole profile owner calls this on its worker thread. A malformed draft
/// is consumed as an error so it cannot block later legitimate submissions.
pub fn take(profile: &Path) -> Result<Option<Incoming>> {
    ensure!(profile.is_absolute(), "无效的应用目录");
    if !profile.try_exists()? {
        return Ok(None);
    }
    check_dir(profile)?;
    while let Some((path, receipt)) = next_draft(&profile.join("inbox"))? {
        let bytes = match read_limited(&path, MAX_BYTES) {
            Err(error)
                if error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
            {
                continue;
            }
            // Retry transient OS errors without deleting the draft.
            Err(error) if error.is::<io::Error>() => return Err(error),
            other => other,
        };
        let draft = bytes.and_then(|data| {
            let draft: Draft = serde_json::from_slice(&data)?;
            validate(&draft, receipt.is_some())?;
            Ok(draft)
        });
        let ready = match (&receipt, &draft) {
            (Some(id), Ok(data)) => receipts::ready(profile, id, &data.links[0])?,
            _ => true,
        };
        match fs::remove_file(path) {
            // The browser may have cancelled while we inspected the inbox.
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        }
        if !ready {
            continue;
        }
        if let Some(id) = &receipt
            && draft.is_err()
        {
            let _ = receipts::status(profile, id, true);
        }
        return Ok(Some(Incoming {
            links: draft.context("浏览器链接无效")?.links.join("\n"),
            receipt,
        }));
    }
    Ok(None)
}

#[cfg(test)]
pub(crate) use tests::{progress as test_progress, submit as test_capture};

#[test]
fn browser_drafts_reject_password_aliases_even_on_manual_send() {
    for field in ["pwd", "PwD", "p%77d", "password", "passwd"] {
        let url = format!("https://example.org/s/item?{field}=test");
        assert!(!allowed_link(&url, false), "{field}");
    }
    assert!(allowed_link(
        "https://example.org/file?view=download",
        false
    ));
}

#[test]
fn tracker_links_match_the_browser_privacy_rules() {
    for link in [
        "udp://127.1:80",
        "udp://10.0.0.1:1234",
        "https://example.org/announce?access_token=a",
        "http://me@example.org",
    ] {
        assert!(!public_tracker(link));
    }
    assert!(public_tracker("udp://tracker.example.org:8000/announce"));
}

#[cfg(test)]
pub(crate) fn test_status(profile: &Path, id: &str) -> Result<&'static str> {
    receipts::status(profile, id, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packet(value: Value) -> Vec<u8> {
        let body = serde_json::to_vec(&value).expect("json");
        [(body.len() as u32).to_ne_bytes().as_slice(), &body].concat()
    }

    fn frame(links: &[&str]) -> Vec<u8> {
        packet(json!({"links":links}))
    }

    fn control(profile: &Path, value: Value) -> Result<Value> {
        enqueue(profile, ORIGIN, &packet(value)[..], || {
            panic!("must not launch")
        })
    }

    fn capture(url: &str) -> Value {
        json!({"op":"capture","version":"0.2.0","browser":"chrome","url":url})
    }

    pub(crate) fn progress(profile: &Path, receipts: &[&str]) -> Result<Value> {
        control(profile, json!({"op":"progress", "receipts":receipts}))
    }

    pub(crate) fn submit(profile: &Path, url: &str) -> Result<String> {
        let reply = enqueue(profile, ORIGIN, &packet(capture(url))[..], || Ok(()))?;
        assert_eq!(reply["ok"], true);
        Ok(reply["receipt"].as_str().expect("receipt").to_owned())
    }
    #[test]
    fn frame_lengths_and_response_are_binary_safe() -> Result<()> {
        assert!(read_frame([0, 0, 0, 0].as_slice()).is_err());
        assert!(read_frame(((MAX_BYTES + 1) as u32).to_ne_bytes().as_slice()).is_err());
        assert!(read_frame([2, 0, 0, 0, 1].as_slice()).is_err());
        for ok in [false, true] {
            let mut reply = Vec::new();
            write_frame(
                &mut reply,
                if ok {
                    Ok(json!({"ok": true}))
                } else {
                    Err(anyhow::anyhow!("private-url"))
                },
            )?;
            let value: serde_json::Value = serde_json::from_slice(&read_frame(&reply[..])?)?;
            assert_eq!(value["ok"], ok);
            assert_eq!(value.get("error").is_some(), !ok);
            assert!(!value.to_string().contains("private-url"));
        }
        Ok(())
    }
    #[test]
    fn native_host_only_responds_to_exact_compiled_extension_origins() -> Result<()> {
        let root = tempfile::tempdir()?;
        let ping = packet(json!({
            "op":"ping", "browser":"edge", "version":"1.0.0", "automatic":false
        }));
        let send =
            |origin: &str| enqueue(root.path(), origin, &ping[..], || panic!("must not launch"));
        let store = crate::browser_install::edge_store_id();
        for id in [
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        ] {
            if Some(id) != store {
                assert!(send(&format!("chrome-extension://{id}/")).is_err());
            }
        }
        assert!(send(&format!("{ORIGIN}popup.html")).is_err());
        assert!(send(&format!("{ORIGIN}?id=1")).is_err());
        assert!(!root.path().join("bridge").exists());
        assert_eq!(send(ORIGIN)?["ok"], true);
        if let Some(id) = store {
            assert_eq!(send(&format!("chrome-extension://{id}/"))?["ok"], true);
        }
        Ok(())
    }

    #[test]
    fn rejects_foreign_origins_and_untrusted_drafts_before_any_launch() -> Result<()> {
        let root = tempfile::tempdir()?;
        let good = "https://example.org/file";
        let never = || -> Result<()> { panic!("must not launch") };
        assert!(
            enqueue(
                root.path(),
                "chrome-extension://unknown/",
                &frame(&[good])[..],
                never
            )
            .is_err()
        );
        for raw in [
            "file:///C:/x.torrent",
            "https://host.local/data",
            "http://127.0.0.1/f",
            "https://example.org/a\nfile:///bad",
            "https://example.org/?%63ookie=yes",
            "https://user:pass@example.org/file",
            "magnet:?xt=urn:btih:bad",
            "thunder://invalid",
            r"D:\one.torrent",
        ] {
            assert!(enqueue(root.path(), ORIGIN, &frame(&[good, raw])[..], never).is_err());
        }
        assert!(enqueue(root.path(), ORIGIN, &frame(&[good; 101])[..], never).is_err());
        assert!(take(root.path())?.is_none());
        Ok(())
    }
    #[test]
    fn ed2k_files_are_manual_drafts_only_and_rechecked_on_read() -> Result<()> {
        let root = tempfile::tempdir()?;
        let profile = root.path();
        let iso = "ed2k://|file|Windows%2011.iso|5829044224|EF68EB4F1F5DC60EC76354786BC05C01|/";
        let http = "https://example.org/file.zip";
        assert!(control(profile, capture(iso)).is_err());
        for invalid in [
            iso.replace("Windows%2011.iso", "%2E%2E%5Cunsafe.iso"),
            iso.replace("Windows%2011.iso", "NUL.iso"),
            iso.replace("5829044224", "0"),
            iso.replace("EF68", "zzzz"),
            format!("{iso}|sources,127.0.0.1:80|/"),
            "ed2k://|server|example.org|80|/".into(),
        ] {
            assert!(control(profile, json!({"links":[http, invalid]})).is_err());
        }
        assert_eq!(fs::read_dir(profile)?.count(), 0);
        let draft = frame(&[http, iso]);
        assert_eq!(
            enqueue(profile, ORIGIN, &draft[..], || Ok(()))?,
            json!({"ok":true})
        );
        let incoming = take(profile)?.expect("manual draft");
        assert_eq!(incoming.links, format!("{http}\n{iso}"));
        assert!(incoming.receipt.is_none());
        let tasks = crate::model::parse_submissions(&incoming.links, profile, "", false)?;
        assert_eq!(tasks[1].source, iso);

        let id = submit(profile, http)?;
        fs::write(
            profile.join(format!("inbox/capture-{id}.json")),
            serde_json::to_vec(&json!({"links":[iso]}))?,
        )?;
        assert!(take(profile).is_err());
        assert!(!pending(profile, &id));
        Ok(())
    }

    #[test]
    fn one_atomic_draft_and_launch_only_if_profile_is_idle() -> Result<()> {
        let root = tempfile::tempdir()?;
        let profile = root.path();
        let urls = ["https://example.org/a", "http://example.net/b"];
        let data = frame(&urls);
        let mut starts = 0;
        enqueue(profile, ORIGIN, &data[..], || {
            starts += 1;
            Ok(())
        })?;
        assert_eq!(starts, 1);
        assert_eq!(
            take(profile)?,
            Some(Incoming {
                links: urls.join("\n"),
                receipt: None
            })
        );
        assert!(take(profile)?.is_none());
        let owner = File::options()
            .write(true)
            .open(profile.join("profile.lock"))?;
        owner.try_lock()?;
        enqueue(profile, ORIGIN, &data[..], || {
            starts += 1;
            Ok(())
        })?;
        assert_eq!(starts, 1);
        assert_eq!(
            take(profile)?,
            Some(Incoming {
                links: urls.join("\n"),
                receipt: None
            })
        );
        drop(owner);
        assert!(enqueue(profile, ORIGIN, &data[..], || anyhow::bail!("cannot start")).is_err());
        assert!(take(profile)?.is_none());
        Ok(())
    }

    #[test]
    fn heartbeat_is_small_browser_specific_and_never_starts_desktop() -> Result<()> {
        let root = tempfile::tempdir()?;
        let profile = root.path();
        let ping = json!({"op":"ping","browser":"edge","version":"0.2.0","automatic":true});
        let never = || -> Result<()> { panic!("must not launch") };
        assert!(
            enqueue(
                profile,
                "chrome-extension://unknown/",
                &packet(ping.clone())[..],
                never
            )
            .is_err()
        );
        for (key, value) in [
            ("browser", json!("../chrome")),
            ("browser", json!("firefox")),
            ("version", json!("1.23456.000.0")),
            ("version", json!("1.2.3.4.5")),
            ("version", json!("upload-data")),
            ("version", json!("65536")),
            ("automatic", json!("true")),
            ("url", json!("https://example.com/")),
            ("links", json!(["https://example.com/"])),
        ] {
            let mut bad = ping.clone();
            bad[key] = value;
            assert!(control(profile, bad).is_err());
        }
        assert!(heartbeat(profile, "edge").is_none());
        assert_eq!(fs::read_dir(profile)?.count(), 0);
        let reply = control(profile, ping)?;
        assert_eq!(
            reply,
            json!({"ok":true,"version":env!("CARGO_PKG_VERSION"),"features":["draft","capture","progress"]})
        );
        let edge = heartbeat(profile, "edge").expect("heartbeat");
        assert_eq!(edge.version, "0.2.0");
        assert!(edge.automatic);
        assert!(edge.seen_secs < 10);
        assert!(heartbeat(profile, "chrome").is_none());
        assert!(heartbeat(profile, "../bridge/edge").is_none());
        assert!(fs::metadata(profile.join("bridge/edge.json"))?.len() < 256);
        assert!(!profile.join("profile.lock").exists());
        assert!(!profile.join("inbox").exists());
        Ok(())
    }

    #[test]
    fn progress_is_a_bounded_one_shot_read_even_without_a_profile() -> Result<()> {
        let root = tempfile::tempdir()?;
        let profile = &root.path().join("missing");
        let ids: Vec<_> = (0..12)
            .map(|_| Uuid::new_v4().simple().to_string())
            .collect();
        let request = json!({"op":"progress", "receipts":ids});
        let expected = json!({"ok":true, "items":[]});
        assert_eq!(control(profile, request.clone())?, expected);
        let never = || -> Result<()> { panic!("must not launch") };
        assert!(
            enqueue(
                profile,
                "chrome-extension://unknown/",
                &packet(request.clone())[..],
                never
            )
            .is_err()
        );
        for invalid in [
            json!({"op":"progress", "receipts":ids, "gid":"http-local"}),
            json!({"op":"progress", "receipts":[]}),
            json!({"op":"progress", "receipts":vec![&ids[0];13]}),
            json!({"op":"progress", "receipts":[ids[0], "../bridge"]}),
            json!({"op":"progress", "receipts":["AAAAAAAAAAAA4AAA8AAAAAAAAAAAAAAA"]}),
            json!({"op":"progress", "receipts":["00000000000000000000000000000000"]}),
            json!({"op":"progress", "receipts":[null]}),
        ] {
            assert!(control(profile, invalid).is_err());
        }
        let input = [packet(request), frame(&["https://example.org/file"])].concat();
        let mut output = Vec::new();
        serve(profile, ORIGIN, &input[..], &mut output, never)?;
        assert_eq!(output, packet(expected));
        assert!(!profile.exists());
        Ok(())
    }

    #[test]
    fn progress_rechecks_acceptance_and_freshness_without_waiting_on_locks() -> Result<()> {
        use std::{sync::mpsc, thread, time::Duration};
        let root = tempfile::tempdir()?;
        let profile = root.path();
        let url = "https://example.org/file";
        let pending_id = submit(profile, url)?;
        let claimed = submit(profile, url)?;
        claim_for(profile, &claimed, url)?;
        let cancelled = submit(profile, url)?;
        finish(profile, &cancelled, false)?;
        let accepted = submit(profile, url)?;
        claim_for(profile, &accepted, url)?;
        finish(profile, &accepted, true)?;
        let ids = [&pending_id[..], &claimed, &cancelled, &accepted];
        let dir = profile.join("bridge");
        let snapshot = dir.join("progress.json");
        let items: Vec<_> = ids
            .iter()
            .map(|id| json!({"receipt":id, "state":"running", "done":4, "total":7}))
            .collect();
        let now = now_ms()?;
        let write = |updated: u64| -> Result<()> {
            fs::write(
                &snapshot,
                serde_json::to_vec(&json!({"updated":updated, "items":items}))?,
            )?;
            Ok(())
        };
        write(now)?;
        let answer = thread::scope(|scope| -> Result<Value> {
            let owner = lock_file(&profile.join("profile.lock"))?;
            owner.try_lock()?;
            let guard = lock_file(&dir.join("receipts.lock"))?;
            guard.try_lock()?;
            let (send, receive) = mpsc::channel();
            scope.spawn(move || {
                let _ = send.send(progress(profile, &ids));
            });
            receive.recv_timeout(Duration::from_secs(2))?
        })?;
        assert_eq!(
            answer,
            json!({"ok":true, "items":[
                {"receipt":accepted, "state":"running", "done":4, "total":7}
            ]})
        );
        assert!(pending(profile, &pending_id));
        let empty = json!({"ok":true, "items":[]});
        let record = dir.join(format!("receipt-{accepted}.json"));
        fs::write(
            &record,
            serde_json::to_vec(&json!({"state":"accepted","changed":now-600_000}))?,
        )?;
        for stale in [now - 60_000, now + 60_000] {
            write(stale)?;
            assert_eq!(progress(profile, &ids)?, empty);
        }
        write(now)?;
        for changed in [now - 3_600_000, now + 60_000] {
            let data = serde_json::to_vec(&json!({"state":"accepted","changed":changed}))?;
            fs::write(&record, &data)?;
            assert_eq!(progress(profile, &ids)?, empty);
            assert_eq!(fs::read(&record)?, data);
        }
        Ok(())
    }

    #[test]
    fn capture_is_a_single_public_direct_link_without_credentials() -> Result<()> {
        let root = tempfile::tempdir()?;
        for raw in [
            "file:///tmp/a",
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
            "http://example.org/file",
            "https://example.org/file?token=secret",
            "https://example.org/file?unknown=private",
            "https://example.org/file#fragment",
            "https://example.org/a%0D%0Ax",
            "https://@example.org/file",
            "https://me:secret@example.org/file",
            "http://0x7f000001/file",
            "http://192.168.1.1/file",
            "http://192.0.2.1/file",
            "https://home.arpa/file",
            "https://example..org/file",
            "https://example.org../file",
            "https://router.home.arpa/file",
            "https://host.intranet/file",
        ] {
            assert!(control(root.path(), capture(raw)).is_err(), "{raw}");
        }
        let mut with_headers = capture("https://example.org/file");
        with_headers["headers"] = json!({"Cookie":"secret"});
        assert!(control(root.path(), with_headers).is_err());
        let long = format!("https://example.org/{}", "a".repeat(MAX_CAPTURE_BYTES));
        assert!(control(root.path(), capture(&long)).is_err());
        assert!(control(root.path(), json!([["https://example.org/file"]])).is_err());
        assert_eq!(fs::read_dir(root.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn multiple_polls_share_a_port_and_disconnect_without_an_extra_reply() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let profile = temp.path();
        let id = test_capture(profile, "https://example.org/archive.zip")?;
        assert_eq!(test_status(profile, &id)?, "pending");
        let input: Vec<u8> = ["poll", "poll", "cancel", "poll"]
            .into_iter()
            .flat_map(|op| packet(json!({"op":op, "receipt":id})))
            .collect();
        let mut replies = Vec::new();
        serve(profile, ORIGIN, &input[..], &mut replies, || {
            panic!("must not launch")
        })?;
        let mut frames = &replies[..];
        for status in ["pending", "pending", "cancelled", "cancelled"] {
            let reply: Value = serde_json::from_slice(&read_frame(&mut frames)?)?;
            assert_eq!(reply, json!({"ok":true,"status":status}));
        }
        assert!(frames.is_empty());
        assert!(take(profile)?.is_none());
        Ok(())
    }

    #[test]
    fn losing_the_output_pipe_retracts_an_unacknowledged_capture() -> Result<()> {
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let root = tempfile::tempdir()?;
        let input = packet(capture("https://example.org/archive.zip"));
        serve(root.path(), ORIGIN, &input[..], Closed, || Ok(()))?;
        assert!(take(root.path())?.is_none());
        Ok(())
    }

    #[test]
    fn browser_can_only_poll_or_revoke_its_opaque_receipt() -> Result<()> {
        let root = tempfile::tempdir()?;
        let other = tempfile::tempdir()?;
        let profile = root.path();
        let url = "https://example.org/file.zip";
        let id = submit(profile, url)?;
        assert!(receipts::valid(&id));
        let poll = json!({"op":"poll","receipt":id});
        let cancel = json!({"op":"cancel","receipt":id});
        assert!(pending(profile, &id));
        assert_eq!(
            control(profile, poll.clone())?,
            json!({"ok":true,"status":"pending"})
        );
        assert_eq!(
            control(other.path(), cancel.clone())?["status"],
            "cancelled"
        );
        assert_eq!(fs::read_dir(other.path())?.count(), 0);
        assert_eq!(
            take(profile)?,
            Some(Incoming {
                links: url.into(),
                receipt: Some(id.clone())
            })
        );
        assert!(take(profile)?.is_none());
        assert!(
            !fs::read_to_string(profile.join(format!("bridge/receipt-{id}.json")))?.contains(url)
        );
        assert!(control(profile, json!({"op":"finish","receipt":id,"accepted":true})).is_err());
        assert!(control(profile, json!({"op":"poll","receipt":id,"accepted":true})).is_err());
        assert!(finish(profile, &id, true).is_err());
        claim_for(profile, &id, url)?;
        assert!(!pending(profile, &id));
        assert!(claim_for(profile, &id, url).is_err());
        assert_eq!(control(profile, cancel.clone())?["status"], "pending");
        finish(profile, &id, true)?;
        finish(profile, &id, true)?;
        assert!(finish(profile, &id, false).is_err());
        assert_eq!(control(profile, poll)?["status"], "accepted");
        assert_eq!(control(profile, cancel)?["status"], "accepted");
        Ok(())
    }

    #[test]
    fn receipts_bind_the_original_url_at_both_inbox_and_submission() -> Result<()> {
        let root = tempfile::tempdir()?;
        let profile = root.path();
        let original = "https://EXAMPLE.org:443/file.zip";
        let other = "https://example.org/other.zip";
        let id = submit(profile, original)?;
        fs::write(
            profile.join(format!("inbox/capture-{id}.json")),
            serde_json::to_vec(&json!({"links":[other]}))?,
        )?;
        assert!(take(profile)?.is_none());
        assert_eq!(test_status(profile, &id)?, "cancelled");

        let edited = submit(profile, original)?;
        assert!(take(profile)?.is_some());
        assert!(claim_for(profile, &edited, other).is_err());
        assert_eq!(test_status(profile, &edited)?, "cancelled");

        let canonical = submit(profile, original)?;
        assert!(take(profile)?.is_some());
        claim_for(profile, &canonical, "https://example.org/file.zip")?;
        assert!(claim_for(profile, &canonical, other).is_err());
        finish(profile, &canonical, true)?;
        assert_eq!(test_status(profile, &canonical)?, "accepted");
        Ok(())
    }

    #[test]
    fn cancellation_drops_queued_drafts_and_failed_launch_retracts_capture() -> Result<()> {
        let root = tempfile::tempdir()?;
        let profile = root.path();
        let url = "https://example.org/instant.bin";
        let id = submit(profile, url)?;
        let cancel = json!({"op":"cancel","receipt":id});
        assert_eq!(control(profile, cancel.clone())?["status"], "cancelled");
        assert_eq!(control(profile, cancel)?["status"], "cancelled");
        assert!(!pending(profile, &id));
        assert!(claim_for(profile, &id, url).is_err());
        assert!(finish(profile, &id, true).is_err());
        assert!(take(profile)?.is_none());
        let second = submit(profile, url)?;
        assert_ne!(id, second);
        claim_for(profile, &second, url)?;
        finish(profile, &second, false)?;
        assert_eq!(
            control(profile, json!({"op":"poll","receipt":second}))?["status"],
            "cancelled"
        );
        assert!(
            enqueue(
                profile,
                ORIGIN,
                &packet(capture(url))[..],
                || anyhow::bail!("failed")
            )
            .is_err()
        );
        assert!(take(profile)?.is_none());
        Ok(())
    }

    #[test]
    fn hostile_receipt_strings_and_malformed_drafts_do_not_block_future_links() -> Result<()> {
        let root = tempfile::tempdir()?;
        let profile = root.path();
        for id in [
            "",
            "../settings",
            "0123456789abcdef0123456789abcdef",
            "AAAAAAAAAAAA4AAA8AAAAAAAAAAAAAAA",
        ] {
            assert!(control(profile, json!({"op":"cancel","receipt":id})).is_err());
            assert!(!pending(profile, id));
            assert!(claim_for(profile, id, "https://example.org/file").is_err());
            assert!(finish(profile, id, false).is_err());
        }
        assert_eq!(fs::read_dir(profile)?.count(), 0);
        let id = submit(profile, "https://example.org/file")?;
        fs::write(profile.join(format!("inbox/capture-{id}.json")), b"broken")?;
        assert!(take(profile).is_err());
        assert!(!pending(profile, &id));
        let next = submit(profile, "https://example.org/next")?;
        assert_eq!(take(profile)?.expect("next draft").receipt, Some(next));
        Ok(())
    }
}
