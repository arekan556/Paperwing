//! The outer JSON only transports bytes. Verify the exact signed payload before
//! deserializing it, with the app's pinned public key, never a key from the feed.

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::Utc;
use percent_encoding::percent_decode_str;
use ring::signature;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

pub const MAX_MANIFEST: usize = 128 * 1024;
pub const MAX_IMAGE: usize = 192 * 1024 * 1024;
pub const MAX_ARTIFACT: usize = 196 * 1024 * 1024;
// The old product shared this signing key but shipped a different executable.
// A signature is valid for this client only when the application ID also matches.
pub const APPLICATION: &str = "paperwing";
pub const PLATFORM: &str = "windows-x64";
pub const SCHEMA: u8 = 1;
pub const MAX_DAYS: i64 = 180;
const CLOCK_SKEW: i64 = 5 * 60;
const MAX_NOTES: usize = 8 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: u8,
    pub application: String,
    pub platform: String,
    pub version: Version,
    /// Unix timestamps, in seconds.
    pub issued_at: i64,
    pub expires_at: i64,
    pub notes: String,
    pub image_sha256: String,
    pub image_size: usize,
    pub full: Artifact,
    /// When present, a concrete signed HTTPS mirror for the same full artifact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_url: Option<String>,
    pub delta: Option<Delta>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub name: String,
    pub size: usize,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Delta {
    pub base_sha256: String,
    pub artifact: Artifact,
}

pub fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// A public update endpoint. Reject control characters before URL parsing
/// because the URL parser silently removes some of them.
pub fn file_url(text: &str) -> Result<Url> {
    ensure!(
        text.len() <= 2048
            && text.starts_with("https://")
            && !text.starts_with("https:///")
            && !text.contains(['\\', '@', '?', '#', '{', '}'])
            && !text.chars().any(|c| c.is_control() || c.is_whitespace()),
        "请使用不含登录信息、参数或片段的 HTTPS 更新地址"
    );
    for (i, _) in text.match_indices('%') {
        ensure!(
            text.as_bytes()
                .get(i + 1..i + 3)
                .is_some_and(|s| s.iter().all(u8::is_ascii_hexdigit)),
            "更新地址的百分号编码无效"
        );
    }
    let decoded = percent_decode_str(text).decode_utf8_lossy();
    ensure!(
        !decoded.chars().any(char::is_control) && !decoded.contains(['\\', '{', '}']),
        "更新地址含非法字符"
    );
    let url = Url::parse(text).context("更新地址格式无效")?;
    ensure!(
        url.scheme() == "https"
            && url.has_host()
            && url.port() != Some(0)
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && !url.path().ends_with('/'),
        "更新地址需指向 HTTPS 文件"
    );
    Ok(url)
}

pub fn full_url(text: &str) -> Result<Url> {
    let url = file_url(text)?;
    ensure!(
        url.path()
            .rsplit('/')
            .next()
            .is_some_and(|s| s.len() > 4 && s.to_ascii_lowercase().ends_with(".pff")),
        "完整更新地址需指向 .pff 文件"
    );
    Ok(url)
}

/// Only paths may contain the optional placeholder. An artifact name cannot
/// change the scheme, credentials, host, port, query or fragment.
pub fn expand_full_url(template: &str, name: &str) -> Result<Url> {
    ensure!(safe_basename(name), "完整更新包文件名无效");
    if let Some((before, _)) = template.split_once("{file}") {
        ensure!(
            before
                .strip_prefix("https://")
                .is_some_and(|s| s.contains('/')),
            "完整包占位符只能用于 HTTPS 路径"
        );
        full_url(&template.replacen("{file}", name, 1))
    } else {
        full_url(template)
    }
}

pub fn verify(bytes: &[u8], public: &[u8]) -> Result<Manifest> {
    verify_at(bytes, public, Utc::now().timestamp())
}

fn verify_at(bytes: &[u8], public: &[u8], now: i64) -> Result<Manifest> {
    ensure!(
        (1..=MAX_MANIFEST).contains(&bytes.len()),
        "更新清单大小无效"
    );
    ensure!(public.len() == 32, "更新公钥格式无效");
    // serde also accepts positional arrays for structs. The wire format uses
    // named fields so both the envelope and the signed payload must be objects.
    ensure!(
        bytes.trim_ascii_start().starts_with(b"{"),
        "更新清单封装无效"
    );
    let envelope: Envelope = serde_json::from_slice(bytes).context("更新清单封装无效")?;
    let payload = STANDARD
        .decode(envelope.payload)
        .context("更新清单编码无效")?;
    let sig = STANDARD
        .decode(envelope.signature)
        .context("更新签名编码无效")?;
    signature::UnparsedPublicKey::new(&signature::ED25519, public)
        .verify(&payload, &sig)
        .map_err(|_| anyhow::anyhow!("更新清单签名验证失败"))?;
    ensure!(
        payload.trim_ascii_start().starts_with(b"{"),
        "更新清单内容无效"
    );
    let manifest: Manifest = serde_json::from_slice(&payload).context("更新清单内容无效")?;
    manifest.validate(now)?;
    Ok(manifest)
}

#[cfg(any(test, feature = "release-tools"))]
#[allow(dead_code)] // Both the desktop app and the standalone publisher include this module.
pub fn sign(manifest: &Manifest, key: &signature::Ed25519KeyPair) -> Result<Vec<u8>> {
    use ring::signature::KeyPair;

    let payload = serde_json::to_vec(manifest)?;
    let bytes = serde_json::to_vec(&Envelope {
        signature: STANDARD.encode(key.sign(&payload).as_ref()),
        payload: STANDARD.encode(payload),
    })?;
    // Run the same validation as an installed client before emitting the release.
    ensure!(
        verify(&bytes, key.public_key().as_ref())? == *manifest,
        "签名自检失败"
    );
    Ok(bytes)
}

impl Manifest {
    fn validate(&self, now: i64) -> Result<()> {
        ensure!(
            self.schema == SCHEMA && self.application == APPLICATION && self.platform == PLATFORM,
            "更新清单版本、应用或平台不匹配"
        );
        ensure!(
            self.issued_at > 0 && self.issued_at <= now.saturating_add(CLOCK_SKEW),
            "更新清单尚未生效，请检查系统时间"
        );
        ensure!(
            self.expires_at > self.issued_at
                && self.expires_at <= self.issued_at.saturating_add(MAX_DAYS * 86_400),
            "更新清单有效期无效"
        );
        ensure!(
            self.expires_at > now,
            "更新清单已过期，请检查更新源或系统时间"
        );
        ensure!(self.version.to_string().len() <= 128, "更新版本号过长");
        ensure!(
            self.notes.len() <= MAX_NOTES
                && self.notes.chars().all(|ch| {
                    (!ch.is_control() || matches!(ch, '\n' | '\r' | '\t'))
                        && !matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                }),
            "更新说明过长或含有非法控制字符"
        );
        ensure!(
            (1..=MAX_IMAGE).contains(&self.image_size) && valid_hash(&self.image_sha256),
            "更新镜像大小或摘要无效"
        );
        self.full.validate()?;
        if let Some(text) = &self.full_url {
            full_url(text)?;
        }
        if let Some(delta) = &self.delta {
            delta.artifact.validate()?;
            ensure!(
                valid_hash(&delta.base_sha256) && delta.base_sha256 != self.image_sha256,
                "增量更新基准摘要无效"
            );
            ensure!(
                !delta.artifact.name.eq_ignore_ascii_case(&self.full.name)
                    && delta.artifact.sha256 != self.full.sha256
                    && delta.artifact.size < self.full.size,
                "增量更新包与完整包冲突或没有节省流量"
            );
        }
        Ok(())
    }
}

impl Artifact {
    fn validate(&self) -> Result<()> {
        ensure!(safe_basename(&self.name), "更新包文件名无效");
        ensure!(
            (1..=MAX_ARTIFACT).contains(&self.size) && valid_hash(&self.sha256),
            "更新包大小或摘要无效"
        );
        Ok(())
    }
}

fn valid_hash(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn safe_basename(name: &str) -> bool {
    // A single URL path segment that is also an unambiguous Windows filename.
    let bytes = name.as_bytes();
    if !(1..=128).contains(&bytes.len())
        || !bytes[0].is_ascii_alphanumeric()
        || !bytes[bytes.len() - 1].is_ascii_alphanumeric()
        || !bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        || name.contains("..")
        || name.eq_ignore_ascii_case("manifest.json")
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    !matches!(stem.as_str(), "CON" | "NUL" | "PRN" | "AUX")
        && !matches!(
            stem.as_bytes(),
            [b'C', b'O', b'M', b'0'..=b'9'] | [b'L', b'P', b'T', b'0'..=b'9']
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::{
        rand::SystemRandom,
        signature::{Ed25519KeyPair, KeyPair},
    };

    const NOW: i64 = 1_810_000_000;

    fn ephemeral() -> Ed25519KeyPair {
        let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        Ed25519KeyPair::from_pkcs8(key.as_ref()).unwrap()
    }

    fn release() -> Manifest {
        Manifest {
            schema: SCHEMA,
            application: APPLICATION.to_owned(),
            platform: PLATFORM.to_owned(),
            version: Version::new(0, 2, 1),
            issued_at: NOW,
            expires_at: NOW + 86_400,
            notes: "改进断点续传\n修复闪退".into(),
            image_sha256: hash(b"target"),
            image_size: 6,
            full: Artifact {
                name: "pf-full.pff".into(),
                size: 4,
                sha256: hash(b"full"),
            },
            full_url: None,
            delta: Some(Delta {
                base_sha256: hash(b"base"),
                artifact: Artifact {
                    name: "pf-delta.pfd".into(),
                    size: 1,
                    sha256: hash(b"d"),
                },
            }),
        }
    }

    fn signed_bytes(payload: &[u8], key: &Ed25519KeyPair) -> Vec<u8> {
        serde_json::to_vec(&Envelope {
            payload: STANDARD.encode(payload),
            signature: STANDARD.encode(key.sign(payload).as_ref()),
        })
        .unwrap()
    }

    #[test]
    fn round_trip_with_or_without_a_delta_and_with_the_pinned_key_only() {
        let key = ephemeral();
        let mut manifest = release();
        manifest.issued_at = Utc::now().timestamp();
        manifest.expires_at = manifest.issued_at + 86_400;
        for delta in [manifest.delta.clone(), None] {
            manifest.delta = delta;
            let bytes = sign(&manifest, &key).unwrap();
            assert_eq!(verify(&bytes, key.public_key().as_ref()).unwrap(), manifest);
            assert!(verify(&bytes, ephemeral().public_key().as_ref()).is_err());
            assert!(verify(&bytes, &[0; 31]).is_err());
        }
    }

    #[test]
    fn legacy_manifests_omit_full_urls_and_explicit_mirrors_are_authenticated() {
        let key = ephemeral();
        let public = key.public_key().as_ref();
        let mut release = release();
        let old = serde_json::to_value(&release).unwrap();
        assert!(old.get("full_url").is_none());
        let signed = signed_bytes(&serde_json::to_vec(&old).unwrap(), &key);
        assert_eq!(verify_at(&signed, public, NOW).unwrap().full_url, None);

        release.full_url = Some("https://cdn.example.org/full.pff".into());
        let signed = signed_bytes(&serde_json::to_vec(&release).unwrap(), &key);
        assert_eq!(verify_at(&signed, public, NOW).unwrap(), release);
        let mut envelope: Envelope = serde_json::from_slice(&signed).unwrap();
        release.full_url = Some("https://other.example.org/full.pff".into());
        envelope.payload = STANDARD.encode(serde_json::to_vec(&release).unwrap());
        assert!(verify_at(&serde_json::to_vec(&envelope).unwrap(), public, NOW).is_err());
    }

    #[test]
    fn reject_invalid_mirrors_even_if_signed() {
        let key = ephemeral();
        for url in [
            "",
            "http://example.org/full.pff",
            "https:///example.org/full.pff",
            "https://user:password@example.org/full.pff",
            "https://@example.org/full.pff",
            "https://example.org:0/full.pff",
            "https://example.org/full.pff?token=x",
            "https://example.org/full.pff#",
            "https://example.org/f\null.pff",
            "https://example.org/a b.pff",
            r"https://example.org\a.pff",
            "https://example.org/%0Afull.pff",
            "https://example.org/%ff%00.pff",
            "https://example.org/%zzfull.pff",
            "https://example.org/{file}",
            "https://example.org/{file}.pff",
            "https://example.org/portable.zip",
            "https://example.org/patch.pfd",
            "https://example.org/dir.pff/",
            &format!("https://example.org/{}.pff", "x".repeat(2048)),
        ] {
            let bad = Manifest {
                full_url: Some(url.into()),
                ..release()
            };
            let bytes = signed_bytes(&serde_json::to_vec(&bad).unwrap(), &key);
            assert!(
                verify_at(&bytes, key.public_key().as_ref(), NOW).is_err(),
                "{url:?}"
            );
        }
    }

    #[test]
    fn complete_mirror_or_single_path_placeholder_only() {
        let expected = "https://cdn.example.org/d/whole.pff";
        for text in [expected, "https://cdn.example.org/d/{file}"] {
            assert_eq!(
                expand_full_url(text, "whole.pff").unwrap().as_str(),
                expected
            );
        }
        for text in [
            "https://{file}/whole.pff",
            "https://cdn.example.org/{file}/{file}",
            "https://cdn.example.org/{other}.pff",
            "https://cdn.example.org/%7Bfile%7D.pff",
            "https://cdn.example.org/{file}?q",
        ] {
            assert!(expand_full_url(text, "whole.pff").is_err());
        }
        assert!(expand_full_url("https://cdn.example.org/{file}", "../other.pff").is_err());
    }

    #[test]
    fn verify_exact_bytes_including_whitespace_before_deserialization() {
        let key = ephemeral();
        let public = key.public_key().as_ref();
        let payload = serde_json::to_vec_pretty(&release()).unwrap();
        let signed = signed_bytes(&payload, &key);
        assert_eq!(verify_at(&signed, public, NOW).unwrap(), release());
        let mut changed: Envelope = serde_json::from_slice(&signed).unwrap();
        changed.payload = STANDARD.encode(serde_json::to_vec(&release()).unwrap());
        assert!(verify_at(&serde_json::to_vec(&changed).unwrap(), public, NOW).is_err());
        changed.payload = STANDARD.encode(b"not json");
        assert!(
            verify_at(&serde_json::to_vec(&changed).unwrap(), public, NOW)
                .unwrap_err()
                .to_string()
                .contains("签名验证失败")
        );
    }

    #[test]
    fn signature_covers_all_release_decisions() {
        let key = ephemeral();
        let public = key.public_key().as_ref();
        let valid = signed_bytes(&serde_json::to_vec(&release()).unwrap(), &key);
        let mut envelope: Envelope = serde_json::from_slice(&valid).unwrap();
        for change in [
            (|m: &mut Manifest| m.version.patch += 1) as fn(&mut Manifest),
            |m| m.notes.push('!'),
            |m| m.expires_at += 1,
            |m| m.image_sha256 = hash(b"other"),
            |m| m.image_size += 1,
            |m| m.full.sha256 = hash(b"other"),
            |m| m.full.name = "other.pff".into(),
            |m| m.full_url = Some("https://cdn.example.org/full.pff".into()),
            |m| m.delta.as_mut().unwrap().base_sha256 = hash(b"other"),
            |m| m.delta.as_mut().unwrap().artifact.sha256 = hash(b"other"),
            |m| m.delta = None,
        ] {
            let mut altered = release();
            change(&mut altered);
            altered.validate(NOW).unwrap();
            envelope.payload = STANDARD.encode(serde_json::to_vec(&altered).unwrap());
            assert!(verify_at(&serde_json::to_vec(&envelope).unwrap(), public, NOW).is_err());
        }
    }

    #[test]
    fn reject_malformed_envelopes_and_unrecognized_signed_fields() {
        let key = ephemeral();
        let public = key.public_key().as_ref();
        let mut json = serde_json::to_value(release()).unwrap();
        json["full"]["url"] = "https://example.invalid".into();
        let unknown = signed_bytes(&serde_json::to_vec(&json).unwrap(), &key);
        let valid = signed_bytes(&serde_json::to_vec(&release()).unwrap(), &key);
        let mut added: serde_json::Value = serde_json::from_slice(&valid).unwrap();
        added["public"] = STANDARD.encode(public).into();
        let array = serde_json::json!([added["payload"], added["signature"]]);
        for bytes in [
            vec![],
            vec![b' '; MAX_MANIFEST + 1],
            unknown,
            serde_json::to_vec(&array).unwrap(),
            serde_json::to_vec(&added).unwrap(),
            br#"{"payload":"!", "signature":""}"#.to_vec(),
            br#"{"payload":"", "signature":"!"}"#.to_vec(),
            br#"{"payload":"", "signature":""}"#.to_vec(),
        ] {
            assert!(verify_at(&bytes, public, NOW).is_err());
        }
    }

    #[test]
    fn validate_time_bounds_even_with_a_valid_signature() {
        let key = ephemeral();
        let signed = signed_bytes(&serde_json::to_vec(&release()).unwrap(), &key);
        let public = key.public_key().as_ref();
        assert!(verify_at(&signed, public, NOW - CLOCK_SKEW).is_ok());
        assert!(verify_at(&signed, public, NOW - CLOCK_SKEW - 1).is_err());
        assert!(verify_at(&signed, public, release().expires_at).is_err());
        for (issued_at, expires_at) in [
            (0, NOW + 1),
            (NOW, NOW),
            (NOW, NOW + MAX_DAYS * 86_400 + 1),
            (i64::MIN, i64::MAX),
            (i64::MAX, i64::MAX),
        ] {
            let bad = Manifest {
                issued_at,
                expires_at,
                ..release()
            };
            let bytes = signed_bytes(&serde_json::to_vec(&bad).unwrap(), &key);
            assert!(verify_at(&bytes, public, NOW).is_err());
        }
    }

    #[test]
    fn only_safe_local_artifact_names_are_permitted() {
        assert!(safe_basename("pf_0.2.1-update.pff"));
        for name in [
            "",
            ".",
            "..",
            "../evil",
            "./ok",
            "a/.b",
            r"a\b",
            "file:exe",
            r"C:\dir",
            "//host",
            "https://example.org",
            "a?b",
            "a#b",
            "a%2fb",
            "%2E%2E",
            "foo..exe",
            "foo.",
            "NUL",
            "coM1.bin",
            "lpt9.a.b",
            "con.bin",
            "aux",
            "PRN ",
            "x\n",
            "manifest.JSON",
            "鸟.pff",
            &"x".repeat(129),
        ] {
            assert!(!safe_basename(name), "{name:?}");
        }
    }

    #[test]
    fn reject_wrong_identity_invalid_digest_lengths_and_conflicting_artifacts() {
        let key = ephemeral();
        let public = key.public_key().as_ref();
        let mut invalid = vec![
            Manifest {
                application: "peregrine-falcon".into(),
                ..release()
            },
            Manifest {
                application: "other".into(),
                ..release()
            },
            Manifest {
                platform: "other".into(),
                ..release()
            },
            Manifest {
                schema: 2,
                ..release()
            },
            Manifest {
                notes: "abc\u{202e}".into(),
                ..release()
            },
            Manifest {
                notes: "x".repeat(MAX_NOTES + 1),
                ..release()
            },
            Manifest {
                image_size: 0,
                ..release()
            },
            Manifest {
                image_size: MAX_IMAGE + 1,
                ..release()
            },
            Manifest {
                image_sha256: "A".repeat(64),
                ..release()
            },
        ];
        for change in [
            (|m: &mut Manifest| m.full.size = MAX_ARTIFACT + 1) as fn(&mut Manifest),
            |m| m.full.sha256.truncate(63),
            |m| m.full.name = "../full".into(),
            |m| m.delta.as_mut().unwrap().artifact.name = "PF-FULL.pff".into(),
            |m| m.delta.as_mut().unwrap().artifact.name = "a?b".into(),
            |m| m.delta.as_mut().unwrap().artifact.size = m.full.size,
            |m| m.delta.as_mut().unwrap().base_sha256 = m.image_sha256.clone(),
            |m| m.delta.as_mut().unwrap().base_sha256 = "z".repeat(64),
        ] {
            let mut m = release();
            change(&mut m);
            invalid.push(m);
        }
        for m in invalid {
            let signed = signed_bytes(&serde_json::to_vec(&m).unwrap(), &key);
            assert!(verify_at(&signed, public, NOW).is_err(), "{m:?}");
        }
    }
}
