//! Per-job public tracker additions. Only the transient engine input is changed.
//! A bare BTIH cannot convey a torrent's private flag. The caller checks that
//! flag whenever metainfo is available and owns the public tracker preference.
use url::form_urlencoded;

// Selected from ngosang/trackerslist (trackers_best and trackers_all_https).
// Keep the pool bounded and useful even when UDP/DHT is unavailable.
const PUBLIC: &[&str] = &[
    "udp://open.stealth.si:80/announce",
    "udp://tracker.opentrackr.org:1337/announce",
    "udp://tracker.torrent.eu.org:451/announce",
    "udp://open.demonii.com:1337/announce",
    "https://t1.hloli.org/announce",
    "https://tracker.pmman.tech/announce",
    "https://tracker.nekomi.cn/announce",
    "https://open.ftorrent.com/announce",
    "https://tracker.aburaya.live/announce",
    "https://track3r.site/announce",
];

// Recognize other common public announces on incoming links without ever
// adding these to a job. An arbitrary public-looking domain may be a private
// tracker even when no account key is visible. Never resolve it to find out.
const OTHER_PUBLIC: &[&str] = &[
    "udp://open.tracker.cl:1337/announce",
    "udp://tracker.qu.ax:6969/announce",
    "udp://tracker-udp.gbitt.info:80/announce",
    "http://tracker.opentrackr.org:1337/announce",
    "udp://exodus.desync.com:6969/announce",
    "udp://tracker.theoks.net:6969/announce",
    "udp://tracker.startwork.cv:1337/announce",
    "udp://tracker.bittor.pw:1337/announce",
    "udp://tracker.corpscorp.online:80/announce",
    "udp://tracker2.dler.org:80/announce",
    "udp://tracker.dler.org:6969/announce",
    "http://tracker.dler.com:6969/announce",
    "udp://explodie.org:6969/announce",
    "udp://tracker.t-rb.org:6969/announce",
    "udp://tracker.ixuexi.click:6969/announce",
    "udp://tracker.edkj.club:6969/announce",
    "http://torrent.ubuntu.com:6969/announce",
    "http://ipv6.torrent.ubuntu.com:6969/announce",
];

// Compare the decoded original spelling. A general URL parser can silently
// discard empty userinfo, controls or a private path followed by /../announce.
// Only the scheme/authority are case insensitive. UDP has no announce path on
// the wire, so an omitted path refers to the same endpoint.
fn same_tracker(raw: &str, public: &str) -> bool {
    let raw = raw.strip_suffix('/').unwrap_or(raw);
    let Some(authority) = public.strip_suffix("/announce") else {
        return false;
    };
    let host = match raw.strip_suffix("/announce") {
        Some(host) => host,
        None if public.starts_with("udp://") => raw,
        None => return false,
    };
    host.eq_ignore_ascii_case(authority)
        || (public.starts_with("https://")
            && host
                .strip_suffix(":443")
                .is_some_and(|h| h.eq_ignore_ascii_case(authority)))
}

pub(super) fn sensitive_tracker(raw: &str) -> bool {
    !PUBLIC
        .iter()
        .chain(OTHER_PUBLIC)
        .any(|public| same_tracker(raw, public))
}

pub(super) fn extra_trackers(source: &str) -> Vec<String> {
    let Some(query) = source.strip_prefix("magnet:?") else {
        return Vec::new();
    };
    // Reuse the app's v1/hybrid and file selection checks. Reject malformed
    // escapes and ambiguous sources before the forgiving form decoder runs.
    if query.contains('#')
        || query.split('%').skip(1).any(|part| {
            !part
                .as_bytes()
                .get(..2)
                .is_some_and(|bytes| bytes.iter().all(u8::is_ascii_hexdigit))
        })
        || crate::model::normalize_source(source).is_err()
    {
        return Vec::new();
    }
    let mut missing = PUBLIC.to_vec();
    let mut has_v1 = false;
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        if value.contains(char::is_control) || value.contains(char::REPLACEMENT_CHARACTER) {
            return Vec::new();
        }
        match key.as_ref() {
            "xt" if value.starts_with("urn:btih:") && !has_v1 => has_v1 = true,
            "xt" if value.starts_with("urn:btmh:") => {}
            "dn" | "so" | "kt" => {}
            "xl" if value.parse::<u64>().is_ok() => {}
            "tr" if !sensitive_tracker(&value) => {
                missing.retain(|public| !same_tracker(&value, public));
            }
            // A single untrusted tracker, explicit peer, private web seed,
            // access token or unsupported extension vetoes all additions.
            _ => return Vec::new(),
        }
    }
    if !has_v1 {
        return Vec::new();
    }
    missing.into_iter().map(str::to_owned).collect()
}

pub(super) fn supplement(source: &str) -> String {
    // Append to the byte-for-byte input, preserving existing tr, so, display
    // names, parameter order, '+' and the original percent-escape spelling.
    let mut result = form_urlencoded::Serializer::for_suffix(source.to_owned(), "magnet:?".len());
    for tracker in extra_trackers(source) {
        result.append_pair("tr", &tracker);
    }
    result.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    const BARE: &str = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";

    fn unchanged(source: &str) {
        assert!(extra_trackers(source).is_empty());
        assert_eq!(supplement(source), source);
    }

    #[test]
    fn the_public_pool_remains_useful_without_udp_and_respects_user_trackers() {
        let added = extra_trackers(BARE);
        assert!(added.iter().filter(|s| s.starts_with("https://")).count() >= 5);
        assert!(added.iter().any(|s| s.starts_with("udp://")));
        assert!(added.len() <= 10);
        for tracker in [
            "udp://tracker.opentrackr.org:1337/announce",
            "https://t1.hloli.org/announce",
            "https://tracker.nekomi.cn/announce",
            "https://tracker.pmman.tech/announce",
            "https://open.ftorrent.com/announce",
        ] {
            assert!(added.iter().any(|s| s == tracker), "{tracker}");
            let source = format!("{BARE}&tr={tracker}");
            assert_eq!(extra_trackers(&source).len(), PUBLIC.len() - 1);
            assert_eq!(supplement(&source).matches(tracker).count(), 1);
            unchanged(&format!("{source}?passkey=private"));
        }
    }

    #[test]
    fn public_magnets_receive_a_bounded_unique_list_once() {
        assert!((6..=10).contains(&PUBLIC.len()));
        assert_eq!(PUBLIC.iter().collect::<HashSet<_>>().len(), PUBLIC.len());
        for tracker in PUBLIC {
            let parsed = url::Url::parse(tracker).unwrap();
            assert!(matches!(parsed.scheme(), "udp" | "https"));
            assert!(!sensitive_tracker(tracker));
        }
        for source in [
            BARE.to_owned(),
            "magnet:?xt=urn:btih:ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".to_owned(),
            format!("{BARE}&xt=urn:btmh:1220{}&xl=42", "ab".repeat(32)),
            format!("{BARE}&tr=udp://tracker.qu.ax:6969/announce"),
            format!("{BARE}&tr=http://torrent.ubuntu.com:6969/announce"),
        ] {
            assert_eq!(extra_trackers(&source), PUBLIC);
            let supplemented = supplement(&source);
            assert!(supplemented.starts_with(&source));
            let added: Vec<_> = form_urlencoded::parse(&supplemented.as_bytes()[source.len()..])
                .map(|(key, value)| {
                    assert_eq!(key, "tr");
                    value.into_owned()
                })
                .collect();
            assert_eq!(added, PUBLIC);
            unchanged(&supplemented);
        }
    }

    #[test]
    fn keeps_original_encoding_order_and_explicit_trackers() {
        let source = format!(
            "{BARE}&dn=%e4%b8%ad+A%2BB%20C&so=0%2c2-4&tr=udp%3a%2f%2fOPEN.STEALTH.SI%3A80%2fannounce&tr=https://track3r.site:443/announce&tr=udp://open.stealth.si:80/"
        );
        let supplemented = supplement(&source);
        assert!(supplemented.starts_with(&format!("{source}&tr=")));
        assert_eq!(extra_trackers(&source), &PUBLIC[1..PUBLIC.len() - 1]);
        unchanged(&supplemented);
    }

    #[test]
    fn any_private_or_ambiguous_announce_vetoes_the_whole_job() {
        for raw in [
            "http://127.0.0.1:8080/announce",
            "udp://192.168.0.3:6969/announce",
            "udp://[::1]:8080/announce",
            "udp://[fc00::1]:8080/announce",
            "http://tracker.local/announce",
            "https://private.example.org/announce",
            "https://unknown.example.org/announce",
            "https://track3r.site.example.org/announce",
            "https://name:pass@track3r.site/announce",
            "https://@track3r.site/announce",
            "https://track3r.site/passkey/announce",
            "https://track3r.site/a8c9e747a413e6384cf0b2368abae7ff/announce",
            "https://track3r.site/announce/abc",
            "https://track3r.site/secret/../announce",
            "https://track3r.site/announce?passkey=hidden",
            "https://track3r.site/announce?uid=5",
            "https://track3r.site/announce?X-Amz-Signature=fake",
            "https://track3r.site/announce%3Ftoken%3Dhidden",
            "https://track3r.site/announce#fragment",
            "udp://open.stealth.si:80/announce?auth=hidden",
            "udp://open.stealth.si:80/announce/hidden",
            "not a tracker",
            "",
        ] {
            assert!(sensitive_tracker(raw));
            let mut source = form_urlencoded::Serializer::new(BARE.to_owned());
            source.append_pair("tr", PUBLIC[0]).append_pair("tr", raw);
            unchanged(&source.finish());
        }
    }

    #[test]
    fn malformed_or_nonpublic_sources_are_unchanged() {
        for source in [
            "".to_owned(),
            "download.torrent".to_owned(),
            "https://example.org/download".to_owned(),
            "magnet:?xt=urn:btih:123".to_owned(),
            format!("magnet:?xt=urn:btmh:1220{}", "ab".repeat(32)),
            format!("{BARE}&xt=urn:btih:{}", "cd".repeat(20)),
            format!("{BARE}&so=3-1"),
            format!("{BARE}&dn=incomplete%2"),
            format!("{BARE}&dn=bad%FF"),
            format!("{BARE}&tr=%00"),
            format!("{BARE}&tr.1=udp://tracker.lan:80/announce"),
            format!("{BARE}&private=1"),
            format!("{BARE}&%70asskey=hidden"),
            format!("{BARE}&x.pe=192.168.1.1:1234"),
            format!("{BARE}&ws=https%3A%2F%2Flocalhost%2F"),
            format!("{BARE}#private"),
        ] {
            unchanged(&source);
        }
    }
}
