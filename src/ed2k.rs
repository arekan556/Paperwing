//! Plain eD2k file links and legacy transfer checksums. No path or endpoint
//! supplied by a link is opened here.
use crate::model::validate_filename;
use anyhow::{Context, Result, bail, ensure};
use md4::{Digest, Md4};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};

pub const PART_SIZE: u64 = 9_728_000;
// aMule's protocol/ed2k/Constants.h limits files to 256 GiB.
const MAX_FILE_SIZE: u64 = 1 << 38;
const NAME_ESCAPE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileLink {
    pub name: String,
    pub size: u64,
    pub hash: [u8; 16],
}

impl FileLink {
    pub fn parse(raw: &str) -> Result<Self> {
        const FORMAT: &str = "仅支持标准 ed2k://|file|文件名|字节数|哈希值|/ 链接";
        const SIZE: &str = "电驴文件大小应为正整数字节数，最大为 256 GiB";
        const HASH: &str = "电驴文件哈希应为 32 位十六进制值";

        // Parse delimiters before decoding. A seventh field always means an
        // extension or another link, neither of which is a download target.
        let fields: Vec<_> = raw.splitn(7, '|').collect();
        let [scheme, kind, name, size, hash, "/"] = fields.as_slice() else {
            bail!(FORMAT);
        };
        ensure!(
            scheme.eq_ignore_ascii_case("ed2k://") && kind.eq_ignore_ascii_case("file"),
            FORMAT
        );
        ensure!(
            !size.starts_with('0') && size.bytes().all(|b| b.is_ascii_digit()),
            SIZE
        );
        let size = size.parse::<u64>().context(SIZE)?;
        ensure!((1..=MAX_FILE_SIZE).contains(&size), SIZE);
        ensure!(
            hash.len() == 32 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
            HASH
        );
        let hash = u128::from_str_radix(hash, 16).context(HASH)?.to_be_bytes();
        Ok(Self {
            name: decode_name(name)?,
            size,
            hash,
        })
    }

    pub fn canonical(&self) -> String {
        format!(
            "ed2k://|file|{}|{}|{:032X}|/",
            utf8_percent_encode(&self.name, NAME_ESCAPE),
            self.size,
            u128::from_be_bytes(self.hash)
        )
    }
}

fn starts_with_hex_pair(s: &str) -> bool {
    s.as_bytes()
        .get(..2)
        .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
}

fn decode_name(raw: &str) -> Result<String> {
    const BAD_NAME: &str = "电驴文件名或编码无效，请用 UTF-8 编码，空格写成 %20";
    // At most 255 UTF-16 code units, up to three percent-encoded bytes each.
    ensure!(
        raw.len() <= 255 * 9
            && !raw.contains('#')
            && !raw.contains(char::is_whitespace)
            && raw.split('%').skip(1).all(starts_with_hex_pair),
        BAD_NAME
    );
    let name = percent_decode_str(raw).decode_utf8().context(BAD_NAME)?;
    // Do not pass an ambiguous second layer of escapes or directional
    // overrides to subsequent consumers of this filename.
    ensure!(
        name.trim() == name
            && name.encode_utf16().count() <= 255
            && !name.split('%').skip(1).any(starts_with_hex_pair)
            && !name.contains(|ch| matches!(
                ch,
                '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )),
        BAD_NAME
    );
    validate_filename(&name)?;
    Ok(name.into_owned())
}

pub fn part_hash(bytes: &[u8]) -> [u8; 16] {
    Md4::digest(bytes).into()
}

/// Check ordered hashes of real data parts. At exact boundaries eMule adds
/// the digest of an empty part, while eDonkey omits it. A peer may already
/// have included this extra entry in its hashset.
pub fn root_matches(link: &FileLink, parts: &[[u8; 16]]) -> bool {
    if !(1..=MAX_FILE_SIZE).contains(&link.size) {
        return false;
    }
    let count = link.size.div_ceil(PART_SIZE) as usize;
    let exact = link.size.is_multiple_of(PART_SIZE);
    let Some((data, tail)) = parts.split_at_checked(count) else {
        return false;
    };
    if !tail.is_empty() && !(exact && tail == [part_hash(&[])]) {
        return false;
    }
    let mut root = Md4::new();
    root.update(data.as_flattened());
    let plain = if count == 1 {
        data[0]
    } else {
        root.clone().finalize().into()
    };
    if plain == link.hash || !exact {
        return plain == link.hash;
    }
    root.update(part_hash(&[]));
    <[u8; 16]>::from(root.finalize()) == link.hash
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "EF68EB4F1F5DC60EC76354786BC05C01";

    #[test]
    fn windows_iso_keeps_64_bit_length_and_hash_order() -> Result<()> {
        let raw = "ed2k://|file|zh-cn_falcon_demo_archive_set_4_x64.iso|5829044224|EF68EB4F1F5DC60EC76354786BC05C01|/";
        let file = FileLink::parse(raw)?;
        assert_eq!(file.size, 5_829_044_224);
        assert_eq!(file.size.div_ceil(PART_SIZE), 600);
        assert_eq!(file.size % PART_SIZE, 1_972_224);
        assert_eq!(
            file.hash,
            0xEF68EB4F1F5DC60EC76354786BC05C01_u128.to_be_bytes()
        );
        assert_eq!(file.canonical(), raw);
        Ok(())
    }

    #[test]
    fn filename_and_hash_round_trip_to_a_single_spelling() -> Result<()> {
        let raw = format!(
            "ED2K://|FILE|中%e6%96%87%20A+B%25.txt|1|{}|/",
            HASH.to_lowercase()
        );
        let file = FileLink::parse(&raw)?;
        assert_eq!(file.name, "中文 A+B%.txt");
        let expected = format!("ed2k://|file|%E4%B8%AD%E6%96%87%20A%2BB%25.txt|1|{HASH}|/");
        assert_eq!(file.canonical(), expected);
        assert_eq!(FileLink::parse(&expected)?, file);
        Ok(())
    }

    #[test]
    fn encoded_name_and_size_limits_preserve_utf16_and_leading_hash_zeros() -> Result<()> {
        let hash = "00000000000000000000000000000001";
        for name in ["文".repeat(255), format!("{}%23", "🦅".repeat(127))] {
            let raw = format!("ed2k://|file|{name}|274877906944|{hash}|/");
            let file = FileLink::parse(&raw)?;
            assert_eq!(file.name.encode_utf16().count(), 255);
            assert_eq!(file.hash, 1_u128.to_be_bytes());
            assert!(file.canonical().ends_with(&format!("|{hash}|/")));
            assert_eq!(FileLink::parse(&file.canonical())?, file);
        }
        Ok(())
    }

    #[test]
    fn unsafe_or_ambiguous_names_fail_after_decoding() {
        for name in [
            "",
            ".",
            "..",
            "../x",
            r"..\x",
            "%2e%2e%2fx",
            "%252E%252E%255Cx",
            "%5C%5Cserver%5Cshare",
            "C%3Aboot.ini",
            "a%3Astream",
            "nul.txt",
            "COM1",
            "LPT%C2%B2.txt",
            "CONIN%24",
            "bad%7Cname",
            "a%00",
            "a%0Db",
            "a%7f",
            "a%E2%80%AEexe",
            "bad%",
            "a%a",
            "a%x0",
            "%ff",
            "a b",
            "a%20",
            "a.",
            "http%3A%2F%2Fhost",
            "ed2k%253A%252F%252F%257Cserver",
            "a#fragment",
        ] {
            let raw = format!("ed2k://|file|{name}|1|{HASH}|/");
            assert!(FileLink::parse(&raw).is_err(), "{name:?}");
        }
        let too_long = "文".repeat(256);
        assert!(FileLink::parse(&format!("ed2k://|file|{too_long}|1|{HASH}|/")).is_err());
    }

    #[test]
    fn only_a_complete_plain_file_link_is_accepted() {
        let prefix = format!("ed2k://|file|x|1|{HASH}");
        for suffix in [
            "",
            "|",
            "|//",
            "|/x",
            "|/\n",
            "|/|sources,127.0.0.1:80|/",
            "|s=http://localhost/|/",
            "|/ed2k://|server|host|80|/",
        ] {
            assert!(
                FileLink::parse(&format!("{prefix}{suffix}")).is_err(),
                "{suffix:?}"
            );
        }
        for raw in [
            "ed2k://|server|host|80|/",
            "ed2k://|serverlist|https://host|/",
            "ed2k://|file|x|1|deadbeef|/",
            "ed2k://|file|x|1|+123456789abcdef123456789abcdef0|/",
        ] {
            assert!(FileLink::parse(raw).is_err(), "{raw}");
        }
        for size in [
            "",
            "0",
            "+1",
            "-1",
            "01",
            "1.0",
            "18446744073709551616",
            "274877906945",
        ] {
            let raw = format!("ed2k://|file|x|{size}|{HASH}|/");
            assert!(FileLink::parse(&raw).is_err(), "{size:?}");
        }
    }

    #[test]
    fn emule_link_creator_zero_byte_vectors_cross_the_part_boundary() -> Result<()> {
        // RHash librhash/test_lib.c, checked against eMule LinkCreator.
        let zeros = vec![0; PART_SIZE as usize];
        let full = part_hash(&zeros);
        let short = part_hash(&zeros[..zeros.len() - 1]);
        let rem = part_hash(&[0]);
        let empty = part_hash(&[]);
        let link = |size, hash| FileLink::parse(&format!("ed2k://|file|x|{size}|{hash}|/"));
        let below = link(PART_SIZE - 1, "AC44B93FC9AFF773AB0005C911F8396F")?;
        let exact = link(PART_SIZE, "FC21D9AF828F92A8DF64BEAC3357425D")?;
        let above = link(PART_SIZE + 1, "06329E9DBA1373512C06386FE29E3C65")?;
        assert!(root_matches(&below, &[short]));
        assert!(root_matches(&exact, &[full]));
        assert!(root_matches(&exact, &[full, empty]));
        assert!(root_matches(&above, &[full, rem]));
        assert!(!root_matches(&below, &[]));
        assert!(!root_matches(&below, &[short, empty]));
        assert!(!root_matches(&exact, &[full, rem]));
        assert!(!root_matches(&above, &[full]));
        assert!(!root_matches(&above, &[rem, full]));
        assert!(!root_matches(&above, &[full, rem, empty]));
        Ok(())
    }

    #[test]
    fn exact_multiples_support_both_edonkey_and_emule_roots() {
        let a = [1; 16];
        let b = [2; 16];
        let empty = part_hash(&[]);
        let mut link = FileLink {
            name: "a".into(),
            size: PART_SIZE,
            hash: a,
        };
        assert!(root_matches(&link, &[a]));
        assert!(!root_matches(&link, &[b]));
        link.size = PART_SIZE * 2;
        assert!(!root_matches(&link, &[a]));
        for root in [
            part_hash(&[a, b].concat()),
            part_hash(&[a, b, empty].concat()),
        ] {
            link.hash = root;
            assert!(root_matches(&link, &[a, b]));
            assert!(!root_matches(&link, &[b, a]));
            assert!(!root_matches(&link, &[a, b, b]));
        }
    }
}
