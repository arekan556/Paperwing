//! HTTP, HLS and DASH share a proxy configuration and the same definition of
//! temporary failures. Never retry application errors or invalid payloads.
use super::{Network, transfer};
use anyhow::{Context, Result, anyhow};
use reqwest::{Client, Proxy, Response, Url, header::RETRY_AFTER};
use std::{
    error::Error,
    io::ErrorKind,
    time::{Duration, SystemTime},
};

pub(super) fn clients(network: &Network) -> Result<(Client, Client)> {
    clients_from(network, transfer::client_builder)
}

pub(super) fn clients_from(
    network: &Network,
    base: impl Fn() -> reqwest::ClientBuilder,
) -> Result<(Client, Client)> {
    let builder = || {
        base()
            .user_agent(concat!(
                env!("CARGO_PKG_NAME"),
                "/",
                env!("CARGO_PKG_VERSION")
            ))
            .connect_timeout(Duration::from_secs(network.connect_timeout_s))
            // Manual retries use durable checkpoints and honor pause immediately.
            .retry(reqwest::retry::never())
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
    };
    let client = match network.proxy.as_str() {
        "" => return Ok((builder().build()?, builder().no_proxy().build()?)),
        "direct" => builder().no_proxy().build()?,
        address => {
            // Make the proxy decision for each hop, including redirects from
            // local helpers to a public CDN and individual HLS segment URLs.
            let target = Url::parse(address).context("HTTP 代理地址无效")?;
            let proxy = Proxy::custom(move |url| (!loopback(url)).then(|| target.clone()));
            builder()
                .proxy(proxy)
                .build()
                .context("无法初始化 HTTP 代理")?
        }
    };
    Ok((client.clone(), client))
}

fn loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            name == "localhost" || name.ends_with(".localhost")
        }
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v| v.is_loopback())
        }
        None => false,
    }
}

/// System proxy settings do not invariably include loopback in their
/// exclusion list. Keep local download URLs out of that external proxy.
pub(super) fn for_source<'a>(source: &str, remote: &'a Client, local: &'a Client) -> &'a Client {
    if Url::parse(source).is_ok_and(|url| loopback(&url)) {
        local
    } else {
        remote
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
struct Temporary {
    message: String,
    retry_after: Duration,
    reason: Reason,
}

#[derive(Clone, Copy, Debug)]
enum Reason {
    Interrupted,
    Timeout,
    Busy(u16),
}

pub(super) fn timed_out(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<Temporary>()
        .is_some_and(|t| matches!(t.reason, Reason::Timeout))
}

pub(super) fn transient(error: &anyhow::Error) -> bool {
    error.is::<Temporary>()
}

pub(super) fn congestion(error: &anyhow::Error) -> Option<(u16, Duration)> {
    let transient = error.downcast_ref::<Temporary>()?;
    match transient.reason {
        Reason::Busy(status) => Some((status, transient.retry_after)),
        _ => None,
    }
}

pub(super) fn interrupted(message: impl Into<String>) -> anyhow::Error {
    Temporary {
        message: message.into(),
        retry_after: Duration::ZERO,
        reason: Reason::Interrupted,
    }
    .into()
}

pub(super) fn timeout(message: impl Into<String>) -> anyhow::Error {
    Temporary {
        message: message.into(),
        retry_after: Duration::ZERO,
        reason: Reason::Timeout,
    }
    .into()
}

pub(super) fn request_error(error: reqwest::Error) -> anyhow::Error {
    // Requests often contain expiring access credentials. Never retain the
    // reqwest error (or its URL) in a queue entry, including on redirects.
    if error.is_redirect() {
        return anyhow!("重定向不安全或重定向次数过多");
    }
    if error.is_builder() || error.is_status() {
        return anyhow!("无法发送 HTTP 请求");
    }
    if error.is_timeout() {
        return timeout("连接或读取数据超时");
    }
    let mut source = error.source();
    while let Some(reason) = source {
        if let Some(io) = reason.downcast_ref::<std::io::Error>()
            && matches!(
                io.kind(),
                ErrorKind::InvalidData
                    | ErrorKind::InvalidInput
                    | ErrorKind::PermissionDenied
                    | ErrorKind::Unsupported
            )
        {
            return anyhow!("连接遭拒或服务器响应无效，请检查证书和网络设置");
        }
        source = reason.source();
    }
    // reqwest also labels a truncated streamed body as a decode error.
    if error.is_connect() || error.is_request() || error.is_body() || error.is_decode() {
        return interrupted(format!("网络传输失败：{}", error.without_url()));
    }
    anyhow!("无法读取服务器响应")
}

pub(super) const MAX_DELAY: Duration = Duration::from_secs(60);

fn retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    value
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
        .or_else(|| {
            let deadline = httpdate::parse_http_date(value).ok()?;
            Some(deadline.duration_since(now).unwrap_or_default())
        })
}

/// Callers still enforce the status codes allowed for a particular
/// representation. For example, 501 on a range probe can fall back to GET.
pub(super) fn check_transient(response: &Response) -> Result<()> {
    let status = response.status();
    if !matches!(
        status.as_u16(),
        408 | 425 | 429 | 500 | 502 | 503 | 504 | 520..=524
    ) {
        return Ok(());
    }
    let retry_after = response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|header| header.to_str().ok())
        .and_then(|value| retry_after(value, SystemTime::now()))
        .unwrap_or_default();
    // A long server embargo should not silently occupy a download slot or be
    // overridden by a shorter local retry timer.
    let message = if retry_after > MAX_DELAY {
        format!(
            "HTTP {status}，服务器要求等待 {} 秒后重试",
            retry_after.as_secs()
        )
    } else {
        format!("HTTP {status}")
    };
    Err(Temporary {
        message,
        retry_after,
        reason: match status.as_u16() {
            code @ (429 | 503) => Reason::Busy(code),
            _ => Reason::Interrupted,
        },
    }
    .into())
}

pub(super) fn retry_delay(
    error: &anyhow::Error,
    pass: u32,
    retries: u32,
    base_ms: u64,
) -> Option<Duration> {
    if pass >= retries {
        return None;
    }
    let temporary = error.downcast_ref::<Temporary>()?;
    if temporary.retry_after > MAX_DELAY {
        return None;
    }
    let factor = 1_u32 << pass.min(31);
    let local = Duration::from_millis(base_ms)
        .saturating_mul(factor)
        .min(MAX_DELAY);
    Some(local.max(temporary.retry_after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_has_an_attempt_budget_a_delay_cap_and_a_server_floor() -> Result<()> {
        let error = interrupted("连接中断");
        assert_eq!(retry_delay(&error, 0, 0, 1000), None);
        assert_eq!(
            retry_delay(&error, 0, 2, 1000),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            retry_delay(&error, 1, 2, 1000),
            Some(Duration::from_secs(2))
        );
        assert_eq!(retry_delay(&error, 2, 2, 1000), None);
        assert_eq!(retry_delay(&error, 9, 10, 30000), Some(MAX_DELAY));
        assert_eq!(retry_delay(&anyhow!("无效分片"), 0, 10, 300), None);

        let now = httpdate::parse_http_date("Mon, 10 Dec 2018 12:00:00 GMT")?;
        let wait = Some(Duration::from_secs(8));
        assert_eq!(retry_after("8", now), wait);
        assert_eq!(retry_after("Mon, 10 Dec 2018 12:00:08 GMT", now), wait);
        assert_eq!(retry_after("invalid", now), None);
        let busy = Temporary {
            message: "HTTP 429".into(),
            retry_after: Duration::from_secs(8),
            reason: Reason::Busy(429),
        }
        .into();
        assert_eq!(retry_delay(&busy, 0, 2, 300), wait);
        Ok(())
    }

    #[test]
    fn loopback_urls_are_always_assigned_to_the_direct_client() -> Result<()> {
        let (remote, local) = clients(&Network {
            proxy: "http://127.0.0.1:9000".into(),
            ..Network::default()
        })?;
        for source in [
            "http://localhost:8080",
            "http://LOCALHOST./x",
            "http://127.0.0.2",
            "http://[::1]:1222",
            "https://[::ffff:127.0.0.1]/",
        ] {
            assert!(
                std::ptr::eq(for_source(source, &remote, &local), &local),
                "{source}"
            );
        }
        assert!(std::ptr::eq(
            for_source("http://localhost.example.org", &remote, &local),
            &remote
        ));
        Ok(())
    }
}
