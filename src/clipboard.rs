//! Classify a complete text snapshot locally. Never extract URLs from a larger
//! message or retain a clipboard history. Only a reviewed draft can be submitted.
use crate::model::{decode_thunder, normalize_source};
use percent_encoding::percent_decode_str;
use std::{
    collections::{HashSet, VecDeque},
    hash::{BuildHasher, RandomState},
    time::{Duration, Instant},
};
use url::Url;

const MAX_TEXT: usize = 64 * 1024;
const MAX_LINE: usize = 8192;
const MAX_LINKS: usize = 100;

fn candidates(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(|s| s.trim_matches(' '))
        .filter(|s| !s.is_empty())
}

fn sensitive(key: &str) -> bool {
    let key = key
        .to_ascii_lowercase()
        .replace(['-', '_', '+', ' ', '[', ']'], "");
    matches!(
        key.as_str(),
        "auth"
            | "authorization"
            | "authkey"
            | "cookie"
            | "username"
            | "session"
            | "sid"
            | "passwd"
            | "pwd"
            | "pass"
            | "passkey"
            | "passcode"
            | "密码"
            | "提取码"
            | "口令"
            | "key"
            | "sig"
            | "sign"
            | "code"
            | "otp"
            | "jwt"
    ) || [
        "token",
        "password",
        "apikey",
        "accesskey",
        "accesskeyid",
        "signature",
        "secret",
        "secretkey",
        "sessionid",
        "sessid",
        "credential",
    ]
    .iter()
    .any(|suffix| key.ends_with(suffix))
}

// Inspect decoded text, including nested tracker queries and fragments, before
// URL normalization drops empty userinfo and HTTP fragments. Never rebuild a
// query from the decoded version, as doing so can change its meaning.
fn private_or_ambiguous(raw: &str) -> bool {
    // A tracker or redirect can contain its own percent-encoded key names.
    let decoded = percent_decode_str(raw).decode_utf8_lossy();
    let decoded = percent_decode_str(&decoded).decode_utf8_lossy();
    let path = decoded.split(['?', '#']).next().unwrap_or_default();
    decoded.chars().any(|c| {
        c.is_control()
            || matches!(c,
                '\\' | '\u{200b}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'
            )
    }) || path.matches("://").count() > 1
        || path.split('/').skip(3).any(|part| {
            matches!(
                part.to_ascii_lowercase().as_str(),
                "token" | "password" | "session" | "passkey" | "authorization"
            )
        })
        || decoded.split("://").skip(1).any(|rest| {
            rest.split(['/', '?', '#'])
                .next()
                .is_some_and(|authority| !authority.starts_with('|') && authority.contains('@'))
        })
        || decoded.split(['?', '&', ';', '#']).skip(1).any(|pair| {
            let (key, _) = pair.split_once('=').unwrap_or((pair, ""));
            sensitive(key)
        })
}

fn file_name(name: &str) -> bool {
    const EXTENSIONS: &str = "zip rar 7z tar gz tgz bz2 xz zst cab iso img dmg bin torrent
        exe msi msix msixbundle appx appxbundle deb rpm appimage pkg apk xapk aab snap jar
        mp4 mkv avi mov wmv flv webm ts m4v rmvb m3u8 mpd mpg mpeg 3gp ogv
        mp3 flac aac ogg wav wma m4a m4b opus ape aiff srt vtt ass ssa ttml dfxp
        pdf doc docx xls xlsx ppt pptx txt csv epub md rtf mobi azw3 odt ods odp
        jpg jpeg png gif bmp webp tif tiff svg avif heic heif ico jxl psd ttf otf woff woff2";
    !name.contains(['/', '\\', '?', '#'])
        && name.rsplit_once('.').is_some_and(|(stem, ext)| {
            !stem.is_empty()
                && (crate::model::archive_volume(name)
                    || EXTENSIONS
                        .split_ascii_whitespace()
                        .any(|s| s.eq_ignore_ascii_case(ext)))
        })
}

fn download_url(url: &Url) -> bool {
    let path = percent_decode_str(url.path()).decode_utf8_lossy();
    let mut segments = path.trim_end_matches('/').rsplit('/');
    let last = segments.next().unwrap_or_default();
    (!path.ends_with('/') && file_name(last))
        || matches!(
            last.to_ascii_lowercase().as_str(),
            "download" | "download.php" | "download.aspx" | "download.jsp" | "download.do" | "dl"
        )
        || segments
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("download") && !last.contains('.'))
        || url
            .query_pairs()
            .any(|(key, value)| match key.to_ascii_lowercase().as_str() {
                "filename" | "file" | "name" => file_name(&value),
                "dl" | "download" => {
                    value == "1" || value.eq_ignore_ascii_case("true") || file_name(&value)
                }
                _ => false,
            })
}

fn normalize_link(line: &str, all_urls: bool) -> Option<String> {
    if line.len() > MAX_LINE || line.contains(char::is_control) {
        return None;
    }
    let thunder = match line.split_once("://") {
        Some((scheme, data)) if scheme.eq_ignore_ascii_case("thunder") => {
            Some(decode_thunder(data).ok()?)
        }
        _ => None,
    };
    let raw = thunder.as_deref().unwrap_or(line);
    let scheme = raw.split_once(':')?.0;
    if !(scheme.eq_ignore_ascii_case("http")
        || scheme.eq_ignore_ascii_case("https")
        || scheme.eq_ignore_ascii_case("ed2k")
        || scheme.eq_ignore_ascii_case("magnet"))
        || raw.contains(['<', '>', '"'])
        || private_or_ambiguous(raw)
    {
        return None;
    }
    let source = if scheme.eq_ignore_ascii_case("ed2k") {
        crate::ed2k::FileLink::parse(raw).ok()?.canonical()
    } else {
        normalize_source(raw).ok()?
    };
    if source.len() > MAX_LINE {
        return None;
    }
    if all_urls
        || thunder.is_some()
        || source.starts_with("magnet:?")
        || source.starts_with("ed2k://|file|")
        || download_url(&Url::parse(&source).ok()?)
    {
        Some(source)
    } else {
        None
    }
}

pub fn links(text: &str, all_urls: bool) -> Option<String> {
    if text.len() > MAX_TEXT {
        return None;
    }
    let mut seen = HashSet::new();
    let mut draft = String::new();
    for (index, line) in candidates(text).enumerate() {
        if index >= MAX_LINKS {
            return None;
        }
        let source = normalize_link(line, all_urls)?;
        if !seen.contains(&source) {
            if !draft.is_empty() {
                draft.push('\n');
            }
            draft.push_str(&source);
            if draft.len() > MAX_TEXT {
                return None;
            }
            seen.insert(source);
        }
    }
    (!draft.is_empty()).then_some(draft)
}

/// Keep only process-keyed fingerprints. Repeated notifications never extend
/// the four-second interval measured from the last accepted draft.
#[derive(Default)]
pub struct Dedupe {
    hasher: RandomState,
    recent: VecDeque<(u64, Instant)>,
}

impl Dedupe {
    pub fn admit(&mut self, links: &str, now: Instant) -> bool {
        let hash = self.hasher.hash_one(links);
        self.recent
            .retain(|(_, at)| now.saturating_duration_since(*at) < Duration::from_secs(4));
        if self.recent.iter().any(|(h, _)| *h == hash) {
            return false;
        }
        if self.recent.len() == 64 {
            self.recent.pop_front();
        }
        self.recent.push_back((hash, now));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{Dedupe, links};
    use base64::{Engine as _, engine::general_purpose};
    use std::time::{Duration, Instant};

    const FILE: &str = "https://example.org/one.zip";
    const MAGNET: &str = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";

    fn thunder(link: &str) -> String {
        let payload = general_purpose::STANDARD.encode(format!("AA{link}ZZ"));
        format!("thunder://{payload}")
    }

    #[test]
    fn recognizes_downloads_and_preserves_query_order_and_escapes() {
        for url in [
            "http://example.org/setup.EXE",
            "https://example.org/archive.tar.gz?mirror=2&v=a%2Fb+%23&v=3",
            "https://example.org/movie.M3U8?quality=1080",
            "https://example.org/dir/%E8%A7%86%E9%A2%91%2Emp4",
            "https://example.org/remote.torrent",
            "https://example.org/download?id=1",
            "https://example.org/download/",
            "https://example.org/download/42",
            "https://example.org/api/download.php?id=2",
            "https://example.org/export?fileName=guide%20book.pdf",
            "https://example.org/share/2?dl=1",
            "https://example.org/export?id=123&download=true",
            "https://example.org/readme.pdf?v=100%25&part=1&part=2",
            MAGNET,
        ] {
            assert_eq!(links(url, false).as_deref(), Some(url));
        }
        let wrapped = thunder("https://example.org/123");
        assert_eq!(
            links(&wrapped, false).as_deref(),
            Some("https://example.org/123")
        );
    }

    #[test]
    fn dash_downloads_preserve_media_choices_and_reject_private_batches() {
        let manifest = "https://example.org/movie.MPD?quality=1080";
        let choice = format!("{manifest}#pf-v1=1-{}", "ab".repeat(32));
        let draft = format!("{manifest}\n{choice}");
        assert_eq!(links(&draft, false).as_deref(), Some(draft.as_str()));
        for suffix in ["&%74oken=private", "#signature=private", "#pf-v1=1-bad"] {
            let batch = format!("{choice}\n{manifest}{suffix}");
            assert_eq!(links(&batch, false), None);
            assert_eq!(links(&batch, true), None);
        }
    }

    #[test]
    fn selected_file_types_and_numbered_archive_volumes_are_explicit_downloads() {
        for leaf in [
            "icon.ico",
            "photo.heif",
            "photo.jxl",
            "caption.ttml",
            "caption.dfxp",
            "file.7z.001",
            "file.ZIP.023",
            "doc.part02.rar",
        ] {
            let url = format!("https://example.org/{leaf}");
            assert_eq!(links(&url, false).as_deref(), Some(url.as_str()), "{leaf}");
        }
        for leaf in [
            "page.001",
            "file.7z.000",
            "file.7z.01",
            "file.zip.0012",
            "file.7z.00x",
            "movie.mp4.001",
            ".7z.001",
            "file.zip.002?token=hidden",
        ] {
            assert!(
                links(&format!("https://example.org/{leaf}"), false).is_none(),
                "{leaf}"
            );
        }
    }

    #[test]
    fn iso_magnet_preserves_display_name_and_64_bit_file_size() {
        let iso = format!("{MAGNET}&dn=zh-cn_demo_24h2_x64.iso&xl=6557558784");
        assert_eq!(links(&iso, false).as_deref(), Some(iso.as_str()));
    }

    #[test]
    fn accepts_windows_iso_ed2k_directly_and_inside_thunder_in_mixed_batches() {
        let iso = "ed2k://|file|zh-cn_falcon_demo_archive_set_4_x64.iso|5829044224|EF68EB4F1F5DC60EC76354786BC05C01|/";
        assert_eq!(links(iso, false).as_deref(), Some(iso));
        assert_eq!(links(&thunder(iso), false).as_deref(), Some(iso));
        let batch = format!("{FILE}\r\n{iso}\r\n{MAGNET}\r\n{}", thunder(iso));
        assert_eq!(
            links(&batch, false),
            Some(format!("{FILE}\n{iso}\n{MAGNET}"))
        );
    }

    #[test]
    fn invalid_ed2k_rejects_the_entire_draft_even_inside_thunder() {
        let iso = "ed2k://|file|Windows%2011.iso|6557558784|0123456789ABCDEF0123456789ABCDEF|/";
        for invalid in [
            format!("下载 {iso}"),
            iso.replace("file", "server"),
            iso.replace("6557558784", "-1"),
            iso.replace("Windows%2011.iso", "..%2Fprivate.iso"),
            iso.replace("Windows%2011.iso", "%0A.iso"),
            iso.replace("ABCDEF", "GHIJKL"),
            format!("{iso}?token=1234"),
        ] {
            assert_eq!(links(&invalid, true), None);
            assert_eq!(links(&format!("{FILE}\n{invalid}"), false), None);
            assert_eq!(links(&thunder(&invalid), true), None);
        }
    }

    #[test]
    fn normalizes_and_deduplicates_the_entire_batch_in_first_seen_order() {
        let text = format!(
            "  HTTPS://EXAMPLE.ORG/one.zip#top \r\n\nhttps://example.org/文件.pdf\r\n{FILE}\n{}\n{MAGNET}\n",
            thunder(FILE),
        );
        assert_eq!(
            links(&text, false),
            Some(format!(
                "{FILE}\nhttps://example.org/%E6%96%87%E4%BB%B6.pdf\n{MAGNET}"
            ))
        );
    }

    #[test]
    fn ordinary_web_pages_require_opt_in() {
        for url in [
            "https://example.org/",
            "https://example.org/files.html",
            "https://example.org/redownload?id=42",
            "http://example.org/item.zip/info?q=other.zip",
            "https://example.org/article?filename=index.html",
            "https://example.org/files.zip/",
            "https://example.org/redirect?file=https%3A%2F%2Fexample.org%2Fother.zip",
            "https://example.org/share/2?dl=0",
            "https://www.imsdn.cn/windows-11/win11-24h2",
        ] {
            assert_eq!(links(url, false), None);
            assert_eq!(links(url, true).as_deref(), Some(url));
            assert_eq!(links(&format!("{FILE}\n{url}"), false), None);
        }
    }

    #[test]
    fn never_extracts_from_prose_comments_paths_or_ambiguous_text() {
        for text in [
            "",
            "  \n",
            "123456",
            "0123456789abcdef0123456789abcdef01234567",
            "下载地址：https://example.org/one.zip",
            "https://example.org/one.zip 密码 1234",
            "https://example.org/one.zip\n# password",
            "https://example.org/one.zip\n不是链接",
            "https://example.org/one.zip https://example.org/two.zip",
            "https://example.org/one.zip\t",
            "https://example.org/one.zip\r",
            "https://example.org/one.zip\0",
            "https://example.org/a%0Ab.zip",
            "https://example.org/one.zip?x=%00",
            r"https://example.org\one.zip",
            r"C:\private\meta.torrent",
            r"\\server\private\meta.torrent",
            "file:///private/one.zip",
            "ftp://example.org/a.zip",
            "https:///no-host.zip",
            "magnet:?xt=urn:btih:1234",
            "thunder://invalid",
        ] {
            assert_eq!(links(text, true), None, "{text:?}");
        }
    }

    #[test]
    fn filters_credentials_before_prompting_even_inside_wrappers_or_trackers() {
        for url in [
            "https://user:password@example.org/a.zip",
            "https://user@example.org/a.zip",
            "https://@example.org/a.zip",
            "https://example.org/a.zip?x=1&%74oken=private",
            "https://example.org/a.zip?X-Amz-Signature=private",
            "https://example.org/download?access_token=private",
            "https://example.org/download?PASSWORD=private",
            "https://example.org/download?PHPSESSID=private",
            "https://example.org/download?AWSAccessKeyId=private",
            "https://example.org/download?username=private",
            "https://example.org/download?apiKey=private",
            "https://example.org/download?session_id=private",
            "https://example.org/download?sig=private",
            "https://example.org/download?next=https%3A%2F%2Fb.org%2F%3Ftoken%3Dprivate",
        ] {
            assert_eq!(links(url, true), None, "{url}");
            assert_eq!(links(&format!("{FILE}\n{url}"), false), None);
        }
        assert_eq!(
            links(&thunder("https://example.org/f.zip?token=x"), false),
            None
        );
        let tracker = format!("{MAGNET}&tr=https%3A%2F%2Ft.org%2Fannounce%3Fpasskey%3Dx");
        assert_eq!(links(&tracker, true), None);
    }

    #[test]
    fn rejects_encoded_secrets_and_hidden_controls_in_urls() {
        for url in [
            "https://example.org/a.zip?%2574oken=private",
            "https://example.org/a.zip?passcode=private",
            "https://example.org/a.zip?auth[token]=private",
            "https://example.org/a.zip?密码=private",
            "https://example.org/token/private/a.zip",
            "https://example.org/a.zip?next=https%3A%2F%2Fb.org%2F%3F%2574oken%3Dprivate",
            "https://example.org/a%250Ab.zip",
            "https://example.org/a\u{202a}b.zip",
            "https://example.org/a.zip,https://example.org/b.zip",
        ] {
            assert_eq!(links(url, true), None, "{url}");
        }
        let iso = "ed2k://|file|a&token=private.iso|1|0123456789ABCDEF0123456789ABCDEF|/";
        assert_eq!(links(iso, false), None);
        assert_eq!(links(&thunder(iso), false), None);
    }

    #[test]
    fn limits_apply_before_deduplication_and_after_url_expansion() {
        let line = format!("{FILE}\n");
        assert_eq!(links(&line.repeat(100), false).as_deref(), Some(FILE));
        assert_eq!(links(&line.repeat(101), false), None);
        assert_eq!(
            links(&format!("{}{}", "\n".repeat(65_536), FILE), false),
            None
        );
        assert_eq!(
            links(&format!("{FILE}?x={}", "a".repeat(8192)), false),
            None
        );
        assert_eq!(
            links(
                &format!("https://example.org/{}.zip", "文".repeat(1000)),
                false
            ),
            None
        );
        let long_batch: String = (0..10)
            .map(|i| format!("https://example.org/{i}{}.zip\n", "文".repeat(800)))
            .collect();
        assert_eq!(links(&long_batch, false), None);
    }

    #[test]
    fn suppresses_interleaved_repeats_until_four_seconds_after_admission() {
        let start = Instant::now();
        let mut dedupe = Dedupe::default();
        assert!(dedupe.admit(FILE, start));
        assert!(dedupe.admit(MAGNET, start + Duration::from_secs(1)));
        assert!(!dedupe.admit(FILE, start + Duration::from_millis(3999)));
        assert!(dedupe.admit(FILE, start + Duration::from_secs(4)));
        assert!(!dedupe.admit(MAGNET, start + Duration::from_secs(4)));
    }
}
