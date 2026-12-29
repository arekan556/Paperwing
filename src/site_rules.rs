//! A site rule stores only a canonical host. It applies to the original job
//! URL regardless of later HTTP redirects, mirrors, or media manifest URLs.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
};
use url::{Host, Url};

pub const MAX_RULES: usize = 128;

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct Rule {
    pub host: String,
    pub concurrent: u32,
    pub connections: u32,
    /// Aggregate bytes per second for every task and subdomain sharing this rule.
    /// Zero leaves just the global budget in force.
    pub limit: u64,
}

fn ip_text(ip: IpAddr) -> String {
    ip.to_canonical().to_string()
}

pub fn normalize(input: &str) -> Result<String> {
    let text = input.trim();
    ensure!(
        !text.is_empty()
            && !text.contains('\\')
            && !text.chars().any(|c| c.is_control() || c.is_whitespace()),
        "请填写有效的域名、IP 或 HTTP(S) 地址"
    );
    if let Ok(ip) = text.parse::<IpAddr>() {
        return Ok(ip_text(ip));
    }
    let url = if let Some((scheme, rest)) = text.split_once("://") {
        ensure!(
            scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"),
            "站点规则只支持 HTTP 和 HTTPS"
        );
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        ensure!(
            !authority.is_empty() && !authority.ends_with(':'),
            "站点地址缺少主机或端口"
        );
        ensure!(!authority.contains('@'), "请移除站点地址中的用户名和密码");
        Url::parse(text)
    } else {
        ensure!(
            !text.contains(['/', '?', '#', '@']) && !text.ends_with(':'),
            "请填写域名、IP 或完整的 HTTP(S) 地址"
        );
        Url::parse(&format!("http://{text}"))
    }
    .context("站点地址无效")?;
    ensure!(
        url.username().is_empty() && url.password().is_none() && url.port() != Some(0),
        "无效的站点地址或登录信息"
    );
    Ok(match url.host().context("站点地址缺少主机")? {
        Host::Domain(domain) => {
            let name = domain.strip_suffix('.').unwrap_or(domain);
            ensure!(
                name.len() <= 253
                    && name.split('.').all(|label| {
                        (1..=63).contains(&label.len())
                            && !label.starts_with('-')
                            && !label.ends_with('-')
                            && label
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    }),
                "站点域名无效，子域名会自动匹配，无需通配符"
            );
            name.to_owned()
        }
        Host::Ipv4(ip) => ip.to_string(),
        Host::Ipv6(ip) => ip_text(ip.into()),
    })
}

pub fn validate(rules: &[Rule]) -> Result<()> {
    ensure!(rules.len() <= MAX_RULES, "最多添加 {MAX_RULES} 条站点规则");
    let mut seen = HashSet::with_capacity(rules.len());
    for rule in rules {
        ensure!(
            normalize(&rule.host)? == rule.host,
            "站点规则必须保存为标准域名或 IP"
        );
        ensure!(seen.insert(&rule.host), "此站点已添加，请编辑现有规则");
        ensure!(
            (1..=32).contains(&rule.concurrent),
            "同一站点同时下载的任务应为 1 至 32 个"
        );
        ensure!(
            (1..=16).contains(&rule.connections),
            "站点每个任务的连接数应为 1 至 16"
        );
        ensure!(
            rule.limit <= 1_000_000 * 1024,
            "站点下载上限应为 0 至 1000000 KiB/s"
        );
    }
    Ok(())
}

/// Search from the most specific label toward its parents. Never treat an IP
/// address as a domain suffix. Ports and schemes share the same site budget.
pub(crate) fn match_source(index: &HashMap<String, usize>, source: &str) -> Option<usize> {
    let url = Url::parse(source).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    match url.host()? {
        Host::Ipv4(ip) => index.get(&ip.to_string()).copied(),
        Host::Ipv6(ip) => index.get(&ip_text(ip.into())).copied(),
        Host::Domain(name) => {
            let mut suffix = name.trim_end_matches('.');
            loop {
                if let Some(&found) = index.get(suffix) {
                    return Some(found);
                }
                (_, suffix) = suffix.split_once('.')?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_canonical_host_survives_a_paste() -> Result<()> {
        for (input, expected) in [
            (
                " HTTPS://DoWnLoads.Example.ORG.:8443/path?token=hidden#x ",
                "downloads.example.org",
            ),
            ("https://example.org/a@b", "example.org"),
            ("Example.ORG:8090", "example.org"),
            ("例子.测试", "xn--fsqu00a.xn--0zwm56d"),
            ("[2001:0db8::1]", "2001:db8::1"),
            ("http://[2001:db8::1]:8000/dir", "2001:db8::1"),
            ("::1", "::1"),
            ("::ffff:127.0.0.1", "127.0.0.1"),
            ("http://127.0.0.1:8888/", "127.0.0.1"),
            ("localhost", "localhost"),
        ] {
            assert_eq!(normalize(input)?, expected, "{input}");
            assert_eq!(normalize(expected)?, expected);
        }
        Ok(())
    }

    #[test]
    fn rejects_credentials_and_invalid_host_forms_without_echoing_sensitive_data() {
        for text in [
            "",
            "file:///tmp/file",
            "ftp://host",
            "https:///host",
            "https://",
            "https://name:secret@host",
            "https://@host",
            "name:secret@host",
            "name%40host",
            "https://localhost:0",
            "example.org:65536",
            "example.org:",
            "example.org/dir",
            "*.example.org",
            ".example.org",
            "example..org",
            "example.org..",
            "a-b-.test",
            "https://x\\@host/",
            "a b",
            "example.org\nsecond.org",
            "../x",
            "[::1",
        ] {
            let error = normalize(text).expect_err("invalid host");
            assert!(!format!("{error:#}").contains("secret"));
        }
    }

    #[test]
    fn matches_by_label_specificity_and_exact_ip_regardless_of_port() {
        let index = HashMap::from([
            ("example.org".into(), 0),
            ("cdn.example.org".into(), 1),
            ("127.0.0.1".into(), 2),
            ("2001:db8::2".into(), 3),
            ("xn--fsqu00a.xn--0zwm56d".into(), 4),
        ]);
        for (source, expected) in [
            ("http://example.org:8032/file", Some(0)),
            ("https://a.b.EXAMPLE.ORG./file", Some(0)),
            ("https://s.cdn.example.org/file", Some(1)),
            ("https://notexample.org/file", None),
            ("https://example.org.test/file", None),
            ("https://fake.test/example.org", None),
            ("http://127.0.0.1:8081", Some(2)),
            ("http://127.0.0.2:8081", None),
            ("http://[::ffff:127.0.0.1]/", Some(2)),
            ("https://[2001:db8::2]:9000/", Some(3)),
            ("https://www.例子.测试/item", Some(4)),
            ("ftp://example.org/other", None),
        ] {
            assert_eq!(match_source(&index, source), expected, "{source}");
        }
    }

    #[test]
    fn validates_limits_duplicates_and_storage_form() -> Result<()> {
        validate(&[])?;
        let rule = Rule {
            host: "example.org".into(),
            concurrent: 32,
            connections: 16,
            limit: 1_000_000 * 1024,
        };
        validate(std::slice::from_ref(&rule))?;
        let all: Vec<_> = (0..=MAX_RULES)
            .map(|i| Rule {
                host: format!("site{i}.example.org"),
                ..rule.clone()
            })
            .collect();
        validate(&all[..MAX_RULES])?;
        assert!(validate(&all).is_err());
        assert!(validate(&[rule.clone(), rule.clone()]).is_err());
        for invalid in [
            Rule {
                host: "https://example.org/secret".into(),
                ..rule.clone()
            },
            Rule {
                host: "EXAMPLE.ORG".into(),
                ..rule.clone()
            },
            Rule {
                concurrent: 0,
                ..rule.clone()
            },
            Rule {
                concurrent: 33,
                ..rule.clone()
            },
            Rule {
                connections: 0,
                ..rule.clone()
            },
            Rule {
                connections: 17,
                ..rule.clone()
            },
            Rule {
                limit: rule.limit + 1,
                ..rule
            },
        ] {
            assert!(validate(&[invalid]).is_err());
        }
        Ok(())
    }
}
