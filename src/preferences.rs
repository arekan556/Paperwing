//! Settings shared by the editor, persistent store and transfer workers.
//! Existing profiles without an "extra" object retain their original behavior.
use anyhow::{Context, Result, ensure};
use chrono::Timelike;
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Extra {
    #[serde(skip_serializing_if = "crate::model::Effects::is_default")]
    pub effects: crate::model::Effects,
    pub files: Files,
    pub network: Network,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sites: Vec<crate::site_rules::Rule>,
    pub schedule: Schedule,
    pub system: System,
    pub updates: Updates,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Files {
    pub remember: bool,
    pub categorize: bool,
    pub reject_duplicate: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(not(windows), derive(Default))]
#[serde(default)]
pub struct System {
    pub clipboard_links: bool,
    pub keep_awake: bool,
    pub notify_success: bool,
    pub notify_failure: bool,
}

#[cfg(windows)]
impl Default for System {
    fn default() -> Self {
        Self {
            clipboard_links: true,
            keep_awake: false,
            notify_success: false,
            notify_failure: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Updates {
    pub source: String,
    pub automatic: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub full_url: String,
    #[serde(skip_serializing_if = "UpdateAction::check_only")]
    pub action: UpdateAction,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateAction {
    #[default]
    Check,
    Download,
    Install,
}
impl UpdateAction {
    fn check_only(&self) -> bool {
        *self == Self::Check
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Network {
    pub proxy: String,
    pub connect_timeout_s: u64,
    pub idle_timeout_s: u64,
    pub retries: u32,
    pub retry_delay_ms: u64,
    pub hls_parallel: usize,
    pub hls_retries: u32,
    pub magnet_timeout_s: u64,
    pub public_trackers: bool,
    pub ed2k_kad: bool,
}

impl Default for Network {
    fn default() -> Self {
        Self {
            proxy: String::new(),
            connect_timeout_s: 15,
            idle_timeout_s: 30,
            retries: 2,
            retry_delay_ms: 300,
            hls_parallel: 4,
            hls_retries: 2,
            magnet_timeout_s: 180,
            public_trackers: true,
            ed2k_kad: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Schedule {
    pub enabled: bool,
    pub start_minute: u16,
    pub end_minute: u16,
    pub download_limit: u64,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            enabled: false,
            start_minute: 9 * 60,
            end_minute: 18 * 60,
            download_limit: 2048 * 1024,
        }
    }
}

impl Schedule {
    pub fn limit_now(&self, normal: u64) -> u64 {
        if !self.enabled {
            return normal;
        }
        let t = chrono::Local::now();
        self.at((t.hour() * 60 + t.minute()) as u16, normal)
    }

    fn at(&self, minute: u16, normal: u64) -> u64 {
        let inside = if self.start_minute < self.end_minute {
            (self.start_minute..self.end_minute).contains(&minute)
        } else {
            minute >= self.start_minute || minute < self.end_minute
        };
        if self.enabled && inside {
            self.download_limit
        } else {
            normal
        }
    }
}

pub fn time_text(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

pub fn parse_time(text: &str) -> Result<u16> {
    let value = text.trim().replace('：', ":");
    let (h, m) = value
        .split_once(':')
        .context("请输入 24 小时制时间，例如 09:30")?;
    ensure!(
        (1..=2).contains(&h.len())
            && m.len() == 2
            && h.bytes().chain(m.bytes()).all(|v| v.is_ascii_digit()),
        "时间格式应为 HH:MM"
    );
    let (h, m) = (h.parse::<u16>()?, m.parse::<u16>()?);
    ensure!(h < 24 && m < 60, "时间应介于 00:00 和 23:59 之间");
    Ok(h * 60 + m)
}

fn plain_url(text: &str) -> Result<Url> {
    ensure!(
        text.len() <= 2048
            && !text.contains(['\\', '@'])
            && !text.chars().any(|c| c.is_control() || c.is_whitespace()),
        "地址含无效字符或登录信息"
    );
    let url = Url::parse(text).context("地址格式无效")?;
    ensure!(
        url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.port() != Some(0),
        "请填写不含登录信息、参数或片段的地址"
    );
    Ok(url)
}

#[cfg(any(windows, test))]
pub fn feed(text: &str) -> Result<Url> {
    let url = plain_url(text)?;
    ensure!(
        url.scheme() == "https" && text.starts_with("https://") && !url.path().ends_with('/'),
        "更新源需指向 HTTPS 清单文件"
    );
    Ok(url)
}

#[cfg(any(windows, test))]
impl Updates {
    pub fn policy(&self) -> Option<UpdateAction> {
        self.automatic.then_some(self.action)
    }
    #[cfg(windows)]
    pub fn full_override(&self) -> &str {
        if self.full_url.is_empty() && self.source.is_empty() {
            option_env!("PEREGRINE_FULL_UPDATE_URL")
                .unwrap_or("")
                .trim()
        } else {
            self.full_url.trim()
        }
    }
    /// An explicit choice always takes precedence over a publisher's build-time feed.
    pub fn source(&self) -> &str {
        if self.source.is_empty() {
            option_env!("PEREGRINE_UPDATE_URL").unwrap_or("").trim()
        } else {
            self.source.trim()
        }
    }
}

impl Extra {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn validate(&self) -> Result<()> {
        crate::site_rules::validate(&self.sites)?;
        let net = &self.network;
        if !matches!(net.proxy.as_str(), "" | "direct") {
            let url = plain_url(&net.proxy).context("代理地址无效")?;
            ensure!(
                (net.proxy.starts_with("http://") || net.proxy.starts_with("https://"))
                    && url.path() == "/",
                "代理只支持 HTTP 或 HTTPS 地址和端口"
            );
        }
        ensure!(
            (3..=180).contains(&net.connect_timeout_s),
            "连接超时应为 3 至 180 秒"
        );
        ensure!(
            (5..=600).contains(&net.idle_timeout_s),
            "读取超时应为 5 至 600 秒"
        );
        ensure!(
            net.retries <= 10 && net.hls_retries <= 10,
            "重试次数应为 0 至 10 次"
        );
        ensure!(
            (100..=30_000).contains(&net.retry_delay_ms),
            "首次重试间隔应为 100 至 30000 毫秒"
        );
        ensure!(
            (1..=8).contains(&net.hls_parallel),
            "HLS / DASH 分片并发应为 1 至 8"
        );
        ensure!(
            (15..=900).contains(&net.magnet_timeout_s),
            "磁力解析超时应为 15 至 900 秒"
        );
        let s = &self.schedule;
        ensure!(
            s.start_minute < 1440 && s.end_minute < 1440 && s.start_minute != s.end_minute,
            "限速的起止时间不能相同"
        );
        ensure!(
            s.download_limit <= 1_000_000 * 1024,
            "分时下载上限应为 0 至 1000000 KiB/s"
        );
        #[cfg(windows)]
        if !self.updates.full_url.is_empty() {
            crate::update::validate_mirror(&self.updates.full_url)?;
        }
        #[cfg(windows)]
        if self.updates.automatic || !self.updates.source.is_empty() {
            ensure!(!self.updates.source().is_empty(), "请先填写更新源地址");
            feed(self.updates.source()).context("更新源无效")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_background_checks_downloads_or_installation_without_opt_in() -> Result<()> {
        for json in [
            r#"{}"#,
            r#"{"source":"https://example.org/manifest.json"}"#,
            r#"{"source":"https://example.org/file","automatic":false,"action":"install"}"#,
        ] {
            let prefs: Updates = serde_json::from_str(json)?;
            assert!(prefs.policy().is_none());
        }
        let old: Updates = serde_json::from_str(
            r#"{"automatic":true,"source":"https://example.org/manifest.json"}"#,
        )?;
        assert_eq!(old.policy(), Some(UpdateAction::Check));
        Ok(())
    }

    #[test]
    fn older_profiles_get_safe_defaults() -> Result<()> {
        let s: crate::model::Settings = serde_json::from_str(r#"{"concurrent":3}"#)?;
        assert_eq!(s.concurrent, 3);
        assert!(s.extra.is_default());
        s.extra.validate()?;
        assert!(serde_json::to_value(s)?.get("extra").is_none());
        let p: Extra =
            serde_json::from_str(r#"{"network":{"retries":0},"system":{"keep_awake":true}}"#)?;
        assert_eq!(p.network.connect_timeout_s, 15);
        assert!(p.system.keep_awake && !p.updates.automatic);
        assert_eq!(p.system.clipboard_links, cfg!(windows));
        let disabled: Extra = serde_json::from_str(r#"{"system":{"clipboard_links":false}}"#)?;
        assert!(!disabled.system.clipboard_links);
        let saved: Extra = serde_json::from_str(&serde_json::to_string(&disabled)?)?;
        assert_eq!(disabled, saved);
        assert_eq!(p.network.retries, 0);
        Ok(())
    }

    #[test]
    fn clock_format_and_midnight() -> Result<()> {
        for i in 0..1440 {
            assert_eq!(parse_time(&time_text(i))?, i);
        }
        for invalid in ["24:00", "06:60", "12:5", "23:45:59", "+3:20", ""] {
            assert!(parse_time(invalid).is_err());
        }
        assert_eq!(parse_time(" 9：05 ")?, 545);
        let mut s = Schedule {
            enabled: true,
            download_limit: 1024,
            ..Default::default()
        };
        for (m, n) in [(539, 0), (540, 1024), (1079, 1024), (1080, 0)] {
            assert_eq!(s.at(m, 0), n);
        }
        s.start_minute = 1380;
        s.end_minute = 90;
        s.download_limit = 0;
        for (m, n) in [
            (1379, 512),
            (1380, 0),
            (1439, 0),
            (0, 0),
            (89, 0),
            (90, 512),
        ] {
            assert_eq!(s.at(m, 512), n);
        }
        s.enabled = false;
        assert_eq!(s.limit_now(123), 123);
        Ok(())
    }

    #[test]
    fn rejects_credentials_unbounded_values_and_unsafe_feeds() {
        let mut p = Extra::default();
        for proxy in ["http://127.0.0.1:8080", "direct", "", "https://[::1]:8888"] {
            p.network.proxy = proxy.to_string();
            assert!(p.validate().is_ok());
        }
        for proxy in [
            "http://user:secret@host/",
            "socks://invalid",
            "http://host:0",
            "https://host/path",
            "http://host/#secret",
        ] {
            p.network.proxy = proxy.to_string();
            assert!(p.validate().is_err());
        }
        p.network = Network::default();
        p.network.hls_parallel = 9;
        assert!(p.validate().is_err());
        p.network = Network::default();
        p.schedule.start_minute = p.schedule.end_minute;
        assert!(p.validate().is_err());
        for url in [
            "file:///C:/x",
            "http://host/manifest.json",
            "https://host/",
            "https://host/file?token=value",
            "https://foo:bar@server/path",
        ] {
            assert!(feed(url).is_err());
        }
        assert!(
            feed("https://github.com/owner/repo/releases/latest/download/manifest.json").is_ok()
        );
    }
}
