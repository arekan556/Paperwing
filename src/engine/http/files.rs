//! File names from a server are advisory. Only the user chooses the directory.
use crate::{
    ed2k::FileLink,
    model::{Submission, has_ed2k_scheme, validate_filename},
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use encoding_rs::Encoding;
use percent_encoding::percent_decode_str;
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use tempfile::TempPath;
use unicode_segmentation::UnicodeSegmentation;
use url::Url;

pub(super) fn part(directory: &Path, gid: &str) -> PathBuf {
    directory.join(format!(".peregrine-falcon-{}.part", safe_id(gid)))
}

fn safe_id(gid: &str) -> String {
    gid.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "_")
}

pub(super) fn destination(
    request: &Submission,
    gid: &str,
    disposition: Option<&str>,
    reserved: &[PathBuf],
) -> PathBuf {
    let fallback = || format!("download-{}", safe_id(gid));
    let name = planned_name(request, disposition).unwrap_or_else(fallback);
    candidates(&request.directory, &name, reserved)
        .next()
        .unwrap_or_else(|| request.directory.join(fallback()))
}

/// The name before collision numbering. UI preflight and the queue must agree
/// on path decoding, truncation, and device-name escaping. A missing name is
/// generated from a random task ID at admission time.
pub(crate) fn planned_name(request: &Submission, disposition: Option<&str>) -> Option<String> {
    if has_ed2k_scheme(&request.source) {
        // The link supplies a validated UTF-8 name, never an HTTP header or
        // a URL path. Use the same device escapes and name limit as HTTP.
        let link = FileLink::parse(&request.source).ok()?;
        return safe_name(request.filename.as_deref().unwrap_or(&link.name));
    }
    request
        .filename
        .as_deref()
        .and_then(safe_name)
        .or_else(|| disposition.and_then(disposition_name))
        .or_else(|| {
            let url = Url::parse(&request.source).ok()?;
            let last = url.path_segments()?.next_back()?;
            safe_name(&decode_legacy(last))
        })
}

/// Publish only complete files. A competing download or another application
/// may have claimed the name between admission and the last byte.
pub(super) fn finalize(part: &Path, destination: &Path, reserved: &[PathBuf]) -> Result<PathBuf> {
    let directory = part.parent().context("缺少临时文件目录")?;
    ensure!(
        directory.is_absolute() && destination.parent() == Some(directory) && part != destination,
        "下载文件路径无效"
    );
    let name = destination
        .file_name()
        .and_then(|n| n.to_str())
        .context("文件名无效")?;
    validate_filename(name)?;
    ensure!(!reserved_name(name), "下载文件路径无效");
    // tempfile calls MoveFileExW directly. Normalize only the existing parent
    // to a Windows verbatim path so even a long leaf can be published. Keep
    // the original spelling for reservations, the UI and the persisted queue.
    #[cfg(windows)]
    let native_dir = fs::canonicalize(directory).context("无法访问保存目录")?;
    #[cfg(not(windows))]
    let native_dir = directory;
    let staged = native_dir.join(part.file_name().context("无效的临时文件")?);
    ensure!(fs::symlink_metadata(&staged)?.is_file(), "无效的临时文件");

    let mut pending = TempPath::try_from_path(staged)?;
    // Retain the original bytes even if publication fails or runs out of names.
    pending.disable_cleanup(true);
    for path in candidates(directory, name, reserved) {
        let target = native_dir.join(path.file_name().context("文件名无效")?);
        match pending.persist_noclobber(target) {
            Ok(()) => return Ok(path),
            Err(err) if err.error.kind() == ErrorKind::AlreadyExists => pending = err.path,
            Err(err) => return Err(err.error).context("无法保存下载文件"),
        }
    }
    bail!("同名文件过多，请更改文件名")
}

fn candidates<'a>(
    directory: &'a Path,
    name: &'a str,
    reserved: &'a [PathBuf],
) -> impl Iterator<Item = PathBuf> + 'a {
    let (stem, extension) = split_extension(name);
    // Continue numbering when a late collision occurs after reservation.
    let (stem, offset) = stem
        .strip_suffix(')')
        .and_then(|s| s.rsplit_once(" ("))
        .and_then(|(prefix, n)| Some((prefix, n.parse::<u16>().ok()?)))
        .map_or((stem, 0), |(prefix, n)| (prefix, u32::from(n)));
    (0..10_000)
        .map(move |index| {
            if index == 0 {
                directory.join(name)
            } else {
                directory.join(bounded_name(
                    stem,
                    &format!(" ({}){extension}", index + offset),
                ))
            }
        })
        .filter(|path| {
            !reserved.iter().any(|other| {
                other == path
                    || (cfg!(windows) && other.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
            }) && fs::symlink_metadata(path).is_err()
        })
}

fn split_extension(name: &str) -> (&str, &str) {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return (name, "");
    };
    if stem.is_empty() || units(ext) > 32 {
        return (name, "");
    }
    // Insert duplicate numbers before the whole suffix, so e.g. a second
    // multi-volume download still has matching .part01.rar and .part02.rar.
    if let Some((base, prior)) = stem.rsplit_once(['.', '-', '_'])
        && !base.is_empty()
        && prior.len() <= 16
    {
        let volume = ext.eq_ignore_ascii_case("rar")
            && prior
                .get(..4)
                .is_some_and(|s| s.eq_ignore_ascii_case("part"))
            && prior.len() > 4
            && prior[4..].bytes().all(|b| b.is_ascii_digit());
        let compound = stem.as_bytes()[base.len()] == b'.'
            && (prior.eq_ignore_ascii_case("tar") || crate::model::archive_volume(name));
        if volume || compound {
            return name.split_at(base.len());
        }
    }
    name.split_at(stem.len())
}

const MAX_UNITS: usize = 255;

fn units(s: &str) -> usize {
    if cfg!(windows) {
        s.encode_utf16().count()
    } else {
        s.len()
    }
}

// Re-budget for each collision instead of shortening valid names up front.
// Keep both ends and an explicit separator: simply cutting off a large
// extension could expose a preceding executable suffix.
fn bounded_name(stem: &str, suffix: &str) -> String {
    let budget = MAX_UNITS - units(suffix);
    if units(stem) <= budget {
        return format!("{stem}{suffix}");
    }
    let budget = budget - units("…");
    let mut remaining = budget / 3;
    let mut tail = stem.len();
    for (i, g) in stem.grapheme_indices(true).rev() {
        let Some(rest) = remaining.checked_sub(units(g)) else {
            break;
        };
        remaining = rest;
        tail = i;
    }
    remaining += budget - budget / 3;
    let mut head = 0;
    for g in stem[..tail].graphemes(true) {
        let Some(rest) = remaining.checked_sub(units(g)) else {
            break;
        };
        remaining = rest;
        head += g.len();
    }
    format!("{}…{}{suffix}", &stem[..head], &stem[tail..])
}

fn reserved_name(name: &str) -> bool {
    const PREFIX: &str = ".peregrine-falcon-";
    name.get(..PREFIX.len())
        .is_some_and(|s| s.eq_ignore_ascii_case(PREFIX))
}

fn safe_name(raw: &str) -> Option<String> {
    let leaf = raw.rsplit(['/', '\\']).next()?;
    let mut name = leaf.trim().trim_end_matches(['.', ' ']).replace(
        |c: char| {
            c.is_control()
                || r#":<>"|?*"#.contains(c)
                || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        },
        "_",
    );
    if name.is_empty() {
        return None;
    }
    if validate_filename(&name).is_err() || reserved_name(&name) {
        name.insert(0, '_');
    }
    if units(&name) > MAX_UNITS {
        let (stem, ext) = split_extension(&name);
        name = bounded_name(stem, ext);
    }
    validate_filename(&name).ok().map(|_| name)
}

/// Split parameters on unquoted semicolons. Prefer a valid RFC 5987 filename*
/// irrespective of parameter order. Ignore a malformed extension if a plain
/// filename was also supplied.
fn disposition_name(header: &str) -> Option<String> {
    let (mut quoted, mut escaped) = (false, false);
    let fields = header.split(|c| {
        if escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        }
        !quoted && c == ';'
    });
    let mut plain = None;
    for field in fields {
        let Some((key, value)) = field.trim().split_once('=') else {
            continue;
        };
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(value);
        if key.trim().eq_ignore_ascii_case("filename*") {
            if let Some((charset, rest)) = value.split_once('\'')
                && let Some((_, encoded)) = rest.split_once('\'')
                && encoded.split('%').skip(1).all(|s| {
                    s.as_bytes()
                        .first_chunk::<2>()
                        .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
                })
                && let Some(name) =
                    decode_as(charset, &percent_decode_str(encoded).collect::<Vec<_>>())
                && let Some(name) = safe_name(&name)
            {
                return Some(name);
            }
        } else if key.trim().eq_ignore_ascii_case("filename") && plain.is_none() {
            let value = value.replace("\\\"", "\"");
            let name = encoded_word(&value).unwrap_or_else(|| decode_legacy(&value));
            plain = safe_name(&name);
        }
    }
    plain
}

fn decode_as(charset: &str, bytes: &[u8]) -> Option<String> {
    Encoding::for_label(charset.as_bytes())?
        .decode_without_bom_handling_and_without_replacement(bytes)
        .map(|s| s.into_owned())
}

fn decode_legacy(raw: &str) -> String {
    let bytes = percent_decode_str(raw).collect::<Vec<_>>();
    decode_as("utf-8", &bytes)
        .or_else(|| decode_as("gbk", &bytes))
        .unwrap_or_else(|| String::from_utf8_lossy(&bytes).into_owned())
}

fn encoded_word(raw: &str) -> Option<String> {
    let (charset, rest) = raw
        .strip_prefix("=?")?
        .strip_suffix("?=")?
        .split_once('?')?;
    let (encoding, data) = rest.split_once('?')?;
    let bytes = match encoding {
        "b" | "B" => STANDARD.decode(data).ok()?,
        "q" | "Q" => percent_decode_str(&data.replace('_', " ").replace('=', "%")).collect(),
        _ => return None,
    };
    decode_as(charset, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(directory: &Path) -> Submission {
        Submission {
            directory: directory.to_owned(),
            source: "https://example.org/%E4%B8%AD%20x.zip?q=untrusted.exe".into(),
            filename: None,
            paused: false,
            files: None,
        }
    }

    #[test]
    fn distinct_volume_names_keep_their_tail_and_publish_the_correct_bytes() -> Result<()> {
        let root = tempfile::tempdir()?;
        for number in [1, 2] {
            let leaf = format!("{}-part{number:02}.rar", "旅行".repeat(45));
            let mut job = request(root.path());
            job.source = format!("https://example.org/{leaf}");
            let path = destination(&job, "a", None, &[]);
            let name = path.file_name().unwrap().to_str().unwrap();
            #[cfg(windows)]
            assert_eq!(name, leaf);
            assert!(name.ends_with(&format!("-part{number:02}.rar")));
            let staged = part(root.path(), "a");
            fs::write(&staged, [number])?;
            assert_eq!(finalize(&staged, &path, &[])?, path);
            assert_eq!(fs::read(path)?, [number]);
        }
        assert_eq!(fs::read_dir(root.path())?.count(), 2);
        Ok(())
    }

    #[test]
    fn oversized_mixed_names_preserve_graphemes_and_identifying_extensions() {
        let prefix = "年度影像-";
        let unit = "📸👩‍🚀e\u{301}";
        for suffix in [
            ".part01.rar",
            "-part02.rar",
            ".7z.001",
            ".ZIP.003",
            ".tar.gz",
            ".tar.xz",
        ] {
            let original = format!("{prefix}{}-field-02{suffix}", unit.repeat(80));
            let leaf = safe_name(&original).unwrap();
            assert!(leaf.starts_with(prefix));
            assert!(leaf.ends_with(&format!("-field-02{suffix}")));
            assert!(leaf.encode_utf16().count() <= 255);
            assert!(cfg!(windows) || leaf.len() <= 255);
            let middle = leaf
                .strip_prefix(prefix)
                .unwrap()
                .strip_suffix(&format!("-field-02{suffix}"))
                .unwrap();
            assert_eq!(middle.matches('…').count(), 1);
            assert!(
                middle
                    .graphemes(true)
                    .all(|g| matches!(g, "📸" | "👩‍🚀" | "e\u{301}" | "…"))
            );
            assert_eq!(safe_name(&leaf).as_ref(), Some(&leaf));
        }
    }

    #[test]
    fn duplicate_numbering_fits_a_full_component_and_preserves_compound_extension() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        for ext in [
            ".part01.rar",
            "-part02.rar",
            ".7z.001",
            ".ZIP.003",
            ".tar.gz",
            ".tar.xz",
            ".zip",
        ] {
            let name = format!("{}{ext}", "a".repeat(255 - ext.len()));
            let mut job = request(dir);
            job.filename = Some(name.clone());
            let original = dir.join(name);
            assert_eq!(destination(&job, "x", None, &[]), original);
            fs::write(&original, b"first")?;
            let target = destination(&job, "x", None, &[]);
            let first = target.file_name().unwrap().to_str().unwrap();
            assert!(first.encode_utf16().count() <= 255 && first.ends_with(&format!(" (1){ext}")));
            assert!(cfg!(windows) || first.len() <= 255);
            fs::write(&target, b"late")?;
            let staged = part(dir, "x");
            fs::write(&staged, b"mine")?;
            let path = finalize(&staged, &target, &[])?;
            let second = path.file_name().unwrap().to_str().unwrap();
            assert!(
                second.encode_utf16().count() <= 255 && second.ends_with(&format!(" (2){ext}"))
            );
            assert!(cfg!(windows) || second.len() <= 255);
            assert_eq!(fs::read(&original)?, b"first");
            assert_eq!(fs::read(&target)?, b"late");
            assert_eq!(fs::read(path)?, b"mine");
        }
        Ok(())
    }

    #[test]
    fn limiting_an_advisory_name_never_exposes_a_hidden_executable_or_staging_path() -> Result<()> {
        let deceptive = format!("{}.exe.{}", "x".repeat(226), "z".repeat(96));
        let name = safe_name(&deceptive).unwrap();
        assert!(!name.ends_with(".exe"));
        for raw in [
            format!("CON.{}.txt", "p".repeat(247)),
            format!(".peregrine-falcon-{}.part", "p".repeat(255)),
        ] {
            let name = safe_name(&raw).unwrap();
            validate_filename(&name)?;
            assert!(name.starts_with('_') && name.encode_utf16().count() <= 255);
            assert!(cfg!(windows) || name.len() <= 255);
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_full_length_utf16_leaf_publishes_in_a_deep_directory() -> Result<()> {
        let root = tempfile::tempdir()?;
        // Even a short TEMP path must put the staging file past MAX_PATH.
        let dir = root.path().join("工程资料".repeat(60));
        fs::create_dir_all(&dir)?;
        let leaf = format!("{}中.zip", "🚀".repeat(125));
        assert_eq!(leaf.encode_utf16().count(), 255);
        let staged = part(&dir, "another-file");
        assert!(staged.as_os_str().to_string_lossy().encode_utf16().count() >= 260);
        fs::write(&staged, b"long")?;
        let target = dir.join(&leaf);
        let published = finalize(&staged, &target, &[])?;
        assert_eq!(published, target);
        assert_eq!(fs::read(&published)?, b"long");
        assert_eq!(safe_name(&leaf), Some(leaf));
        Ok(())
    }

    #[test]
    fn ed2k_uses_the_link_name_once_and_protects_staging_paths() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut job = request(dir.path());
        let source = |name: &str| {
            format!("ed2k://|file|{name}|5829044224|EF68EB4F1F5DC60EC76354786BC05C01|/")
        };
        job.source = source("%E4%B8%AD%20A%2BB%25.iso");
        assert_eq!(
            planned_name(&job, Some("filename=wrong.exe")).as_deref(),
            Some("中 A+B%.iso")
        );
        let reserved = [dir.path().join("中 A+B%.iso")];
        assert_eq!(
            destination(&job, "ed2k-a", None, &reserved),
            dir.path().join("中 A+B% (1).iso")
        );
        job.source = source(".Peregrine-Falcon-ed2k-a.part");
        assert_eq!(
            planned_name(&job, None).as_deref(),
            Some("_.Peregrine-Falcon-ed2k-a.part")
        );
        job.source = source(&format!("{}.iso", "文件".repeat(65)));
        let long = planned_name(&job, None).expect("safe long name");
        assert!(units(&long) <= MAX_UNITS && long.ends_with(".iso"));
        #[cfg(windows)]
        assert_eq!(long, format!("{}.iso", "文件".repeat(65)));
        job.source = source("..%2Fx");
        assert_eq!(planned_name(&job, None), None);
        Ok(())
    }

    #[test]
    fn decoded_disposition_has_priority_over_url_unless_user_named_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut job = request(dir.path());
        let header = "attachment; filename=\"x;y.txt\"; FILENAME*=UTF-8'zh-CN'%E5%AD%97%20a.zip";
        assert_eq!(
            destination(&job, "a", None, &[]),
            dir.path().join("中 x.zip")
        );
        assert_eq!(
            destination(&job, "a", Some(header), &[]),
            dir.path().join("字 a.zip")
        );
        job.filename = Some("保留%2F.zip".into());
        assert_eq!(
            destination(&job, "a", Some(header), &[]),
            dir.path().join("保留%2F.zip")
        );
        Ok(())
    }

    #[test]
    fn raw_and_legacy_headers_support_quoted_separators_and_chinese() {
        for (header, name) in [
            (
                "attachment; filename=\"中;x.txt\"; filename*=invalid''%ff",
                "中;x.txt",
            ),
            ("attachment; filename*=iso-8859-1''caf%E9.pdf", "café.pdf"),
            ("filename=good; filename*=utf-8''bad%0", "good"),
            ("filename=\"=?utf-8?B?5Lit?=\"", "中"),
            ("filename=\"=?utf-8?Q?=E4=B8=AD_a.pdf?=\"", "中 a.pdf"),
            ("attachment; filename=%D6%D0.zip", "中.zip"),
            ("attachment; filename=\"a\\\"b;c.txt\"", "a_b;c.txt"),
        ] {
            assert_eq!(disposition_name(header).as_deref(), Some(name));
        }
    }

    #[test]
    fn server_cannot_escape_directory_or_target_devices_or_alternate_streams() -> Result<()> {
        let root = tempfile::tempdir()?;
        let job = request(root.path());
        for malicious in [
            "filename=../../outside.zip",
            "filename*=UTF-8''..%2F..%5CNUL%2Etxt",
            r#"filename="C:\Downloads\LPT¹.bin""#,
            "filename=..",
            "filename=/",
            "filename=file.txt:stream",
            "filename=%00a%0D%0A.zip",
            "filename=.peregrine-falcon-job.part",
            "filename=CON .zip",
        ] {
            let out = destination(&job, "job", Some(malicious), &[]);
            assert_eq!(out.parent(), Some(root.path()));
            assert_ne!(out, part(root.path(), "job"));
            validate_filename(out.file_name().and_then(|s| s.to_str()).expect("Unicode"))?;
        }
        assert_eq!(part(root.path(), "../bad").parent(), Some(root.path()));
        let long = safe_name(&format!("{}.pdf", "计划".repeat(80))).expect("long name");
        assert!(units(&long) <= MAX_UNITS && long.ends_with(".pdf"));
        #[cfg(windows)]
        assert_eq!(long, format!("{}.pdf", "计划".repeat(80)));
        Ok(())
    }

    #[test]
    fn reserved_existing_and_late_collision_files_are_never_overwritten() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let job = request(dir);
        let reserved = [dir.join("中 x.zip")];
        let planned = destination(&job, "a", None, &reserved);
        assert_eq!(planned, dir.join("中 x (1).zip"));
        fs::write(&planned, b"late")?;
        let partial = part(dir, "a");
        fs::write(&partial, b"ours")?;
        let published = finalize(&partial, &planned, &reserved)?;
        assert_eq!(published, dir.join("中 x (2).zip"));
        assert!(!partial.exists() && !reserved[0].exists());
        assert_eq!(fs::read(planned)?, b"late");
        assert_eq!(fs::read(published)?, b"ours");
        Ok(())
    }

    #[test]
    fn concurrent_publications_are_distinct_and_failed_publication_retains_bytes() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let first = part(dir, "one");
        let second = part(dir, "two");
        fs::write(&first, b"one")?;
        fs::write(&second, b"two")?;
        assert!(finalize(&first, &dir.join("sub/file"), &[]).is_err());
        // A component beyond the filesystem limit fails during publication,
        // after TempPath has taken ownership of the staged file.
        assert!(finalize(&first, &dir.join("x".repeat(300)), &[]).is_err());
        assert_eq!(fs::read(&first)?, b"one");
        let same = dir.join("file");
        let (a, b) = std::thread::scope(|s| {
            let other = s.spawn(|| finalize(&first, &same, &[]));
            let b = finalize(&second, &same, &[]);
            (other.join().expect("publisher"), b)
        });
        let (a, b) = (a?, b?);
        assert_ne!(a, b);
        assert_eq!(fs::read(a)?, b"one");
        assert_eq!(fs::read(b)?, b"two");
        Ok(())
    }
}
