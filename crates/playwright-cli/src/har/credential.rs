use serde_json::{json, Value};
use std::cell::RefCell;
use std::sync::OnceLock;
use url::{Host, Url};

const FIELD_BYTES: usize = 256 * 1024;
const QUERY_PAIRS: usize = 512;
const LAYERS: usize = 8;
const CACHE_SLOTS: usize = 4096;

thread_local! {
    static SCALARS: RefCell<Vec<Option<(char, String)>>> =
        RefCell::new(vec![None; CACHE_SLOTS]);
}

fn domains(origins: &[String]) -> Vec<String> {
    origins
        .iter()
        .filter_map(|origin| {
            let url = Url::parse(origin).ok()?;
            Some(url.host_str()?.trim_end_matches('.').to_ascii_lowercase())
        })
        .collect()
}

fn catalog_hosts() -> &'static [String] {
    static HOSTS: OnceLock<Vec<String>> = OnceLock::new();
    HOSTS.get_or_init(|| domains(&slicc_browsers::catalog().credential_origins.origins))
}

fn needles_from_hosts(hosts: &[String]) -> Vec<String> {
    let mut needles: Vec<_> = hosts
        .iter()
        .map(|host| {
            let registrable = host
                .rsplitn(3, '.')
                .nth(2)
                .map_or(host.as_str(), |earlier| &host[earlier.len() + 1..]);
            let needle = ascii_alphanumerics(registrable);
            if needle.len() < 8 {
                ascii_alphanumerics(host)
            } else {
                needle
            }
        })
        .filter(|needle| !needle.is_empty())
        .collect();
    needles.sort_unstable();
    needles.dedup();
    needles
}

fn needles() -> &'static [String] {
    static NEEDLES: OnceLock<Vec<String>> = OnceLock::new();
    NEEDLES.get_or_init(|| needles_from_hosts(catalog_hosts()))
}

fn ascii_alphanumerics(text: &str) -> String {
    text.bytes()
        .filter(u8::is_ascii_alphanumeric)
        .map(|byte| char::from(byte.to_ascii_lowercase()))
        .collect()
}

fn scalar_mapping(c: char) -> String {
    if let Ok(Host::Domain(mapped)) = Host::parse(&format!("a{c}a")) {
        let ascii = mapped
            .strip_prefix("xn--")
            .and_then(|encoded| encoded.rsplit_once('-'))
            .map_or(mapped.as_str(), |(basic, _)| basic);
        if let Some(inner) = ascii
            .strip_prefix('a')
            .and_then(|text| text.strip_suffix('a'))
        {
            return ascii_alphanumerics(inner);
        }
    }
    String::new()
}

fn skeleton(text: &str) -> String {
    if text.is_ascii() {
        return ascii_alphanumerics(text);
    }
    SCALARS.with_borrow_mut(|cache| {
        let mut result = String::with_capacity(text.len());
        for c in text.chars() {
            if c.is_ascii_alphanumeric() {
                result.push(c.to_ascii_lowercase());
            } else if !c.is_ascii() {
                let slot = &mut cache[c as usize % CACHE_SLOTS];
                if slot.as_ref().is_none_or(|(cached, _)| *cached != c) {
                    *slot = Some((c, scalar_mapping(c)));
                }
                result.push_str(&slot.as_ref().unwrap().1);
            }
        }
        result
    })
}

fn ignored(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | b'\r')
}

fn escape(bytes: &[u8]) -> Option<u8> {
    let [b'%', high, low] = *bytes.get(..3)? else {
        return None;
    };
    Some(((high as char).to_digit(16)? * 16 + (low as char).to_digit(16)?) as u8)
}

fn decode(bytes: &mut Vec<u8>) -> bool {
    let (mut read, mut write) = (0, 0);
    let mut changed = false;
    while read < bytes.len() {
        let byte = if let Some(byte) = escape(&bytes[read..]) {
            read += 3;
            changed = true;
            byte
        } else {
            read += 1;
            bytes[read - 1]
        };
        if !ignored(byte) {
            bytes[write] = byte;
            write += 1;
        }
    }
    bytes.truncate(write);
    changed
}

fn matches_needle(text: &str, needles: &[String]) -> bool {
    let skeleton = skeleton(text);
    needles.iter().any(|needle| skeleton.contains(needle))
}

fn should_blank(text: &str, needles: &[String]) -> bool {
    if text.len() > FIELD_BYTES || matches_needle(text, needles) {
        return true;
    }
    if !text.contains('%') {
        return false;
    }
    let mut bytes: Vec<_> = text.bytes().filter(|byte| !ignored(*byte)).collect();
    for _ in 0..LAYERS {
        if !decode(&mut bytes) {
            return false;
        }
        if matches_needle(&String::from_utf8_lossy(&bytes), needles) {
            return true;
        }
    }
    decode(&mut bytes)
}

pub(super) fn blanks(text: &str) -> bool {
    should_blank(text, needles())
}

fn scrub(value: &mut Value) {
    if value.as_str().is_some_and(blanks) {
        *value = json!("");
    }
}

fn known(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    catalog_hosts()
        .iter()
        .any(|name| host.eq_ignore_ascii_case(name))
}

fn authority_headers(message: &Value) -> bool {
    message["headers"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|item| {
            let name = item["name"].as_str().unwrap_or("");
            let value = item["value"].as_str().unwrap_or("").trim();
            (name.eq_ignore_ascii_case("host") || name.eq_ignore_ascii_case(":authority"))
                && value.len() <= FIELD_BYTES
                && Host::parse(value.split_once(':').map_or(value, |(host, _)| host))
                    .is_ok_and(|host| matches!(host, Host::Domain(host) if known(&host)))
        })
}

fn url_hop(value: &Value) -> bool {
    value.as_str().is_some_and(|text| {
        blanks(text)
            || Url::parse(text).is_ok_and(|url| {
                matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(known)
            })
    })
}

pub(super) fn hop(entry: &Value) -> bool {
    url_hop(&entry["request"]["url"])
        || url_hop(&entry["response"]["_url"])
        || authority_headers(&entry["request"])
        || authority_headers(&entry["response"])
}

fn scrub_pairs(pairs: &mut Vec<Value>) {
    pairs.retain_mut(|pair| {
        if pair["name"].as_str().is_some_and(blanks) {
            return false;
        }
        scrub(&mut pair["value"]);
        true
    });
}

fn query_pairs(text: &str) -> Vec<Value> {
    let Ok(url) = Url::parse(text) else {
        return Vec::new();
    };
    let Some(query) = url.query() else {
        return Vec::new();
    };
    if query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .nth(QUERY_PAIRS)
        .is_some()
    {
        return Vec::new();
    }
    let mut pairs = url
        .query_pairs()
        .map(|(name, value)| json!({"name":name,"value":value}))
        .collect();
    scrub_pairs(&mut pairs);
    pairs
}

pub(super) fn metadata(entry: &Value) -> Value {
    let mut entry = entry.clone();
    for pointer in [
        "/comment",
        "/request/url",
        "/request/method",
        "/request/httpVersion",
        "/request/postData/mimeType",
        "/response/_url",
        "/response/httpVersion",
        "/response/statusText",
        "/response/content/mimeType",
        "/response/redirectURL",
    ] {
        if let Some(value) = entry.pointer_mut(pointer) {
            scrub(value);
        }
    }
    entry["request"]["queryString"] =
        Value::Array(query_pairs(entry["request"]["url"].as_str().unwrap_or("")));
    for pointer in ["/request/headers", "/response/headers"] {
        if let Some(pairs) = entry.pointer_mut(pointer).and_then(Value::as_array_mut) {
            scrub_pairs(pairs);
        }
    }
    entry
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const REQUEST: &str = "https://ordinary.test/path";
    const HOST: &str = "ims-na1.adobelogin.com";
    const REGISTRABLE: &str = "adobelogin.com";

    #[test]
    fn catalog_derives_deduplicated_last_two_labels() {
        let injected = [
            "https://example.prefix.Ex-Ample.test:8443".into(),
            "https://other.ex-ample.test./path".into(),
            "https://separate.invalid".into(),
        ];
        assert_eq!(
            needles_from_hosts(&domains(&injected)),
            ["exampletest", "separateinvalid"]
        );
        let current = [
            "ims-na1.adobelogin.com".into(),
            "ims-na1-stg1.adobelogin.com".into(),
        ];
        assert_eq!(needles_from_hosts(&current), ["adobelogincom"]);
        assert_eq!(needles(), ["adobelogincom"]);
    }

    #[test]
    fn catalog_uses_full_host_for_short_needles() {
        let injected = [
            "https://IMS.example.Co.Uk".into(),
            "http://127.0.0.1".into(),
        ];
        assert_eq!(
            needles_from_hosts(&domains(&injected)),
            ["127001", "imsexamplecouk"]
        );
    }

    #[test]
    fn catalog_threshold_is_eight_ascii_alphanumerics() {
        let seven = ["https://x.abcd.com".into()];
        assert_eq!(needles_from_hosts(&domains(&seven)), ["xabcdcom"]);
        let eight = ["https://x.abcde.com".into()];
        assert_eq!(needles_from_hosts(&domains(&eight)), ["abcdecom"]);
    }

    fn encode(text: &str) -> String {
        use std::fmt::Write;
        let mut result = String::with_capacity(text.len() * 3);
        for byte in text.bytes() {
            write!(result, "%{byte:02X}").unwrap();
        }
        result
    }

    fn candidates(insert: &str) -> impl Iterator<Item = String> + '_ {
        (0..=REGISTRABLE.len())
            .map(move |at| {
                format!(
                    "ims-na1.{}{insert}{}",
                    &REGISTRABLE[..at],
                    &REGISTRABLE[at..]
                )
            })
            .chain([
                format!("ims-na1{insert}{REGISTRABLE}"),
                format!("ims-na1.adobelogin{insert}com"),
                format!("{insert}{HOST}"),
                format!("{HOST}{insert}"),
                format!("{insert}{HOST}{insert}"),
                format!("ims-na1{insert}adobelogin{insert}com"),
                format!("{HOST}.{insert}"),
                format!("x.{insert}{HOST}"),
            ])
    }

    fn oracle(host: &str, expected: &[String]) -> bool {
        Host::parse(host).is_ok_and(|mapped| {
            let ascii: String = mapped
                .to_string()
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .map(|c| c.to_ascii_lowercase())
                .collect();
            expected.iter().any(|needle| ascii.contains(needle))
        })
    }

    fn spellings(text: &str) -> [String; 3] {
        let encoded = encode(text);
        let twice = encoded.replace('%', "%25");
        [text.into(), encoded, twice]
    }

    fn sweep_scrub(value: &mut Value) {
        scrub(value);
    }

    fn sweep_url(value: &Value) -> bool {
        url_hop(value)
    }

    fn check_carriers(host: &str) -> (usize, Option<String>) {
        let mut count = 0;
        let mut first = None;
        for spelling in spellings(host) {
            let text = format!("See {spelling}/p?state=SYNTH-STATE");
            let mut value = json!(text);
            sweep_scrub(&mut value);
            count += 3;
            if value != "" && first.is_none() {
                first = Some(format!("header/statusText/comment {text:?} -> {value}"));
            }
            for (field, url) in [
                ("host", format!("https://{spelling}/p")),
                ("query", format!("{REQUEST}?next={spelling}")),
                ("path", format!("{REQUEST}/{spelling}")),
                ("fragment", format!("{REQUEST}#{spelling}")),
            ] {
                count += 2;
                if !sweep_url(&json!(url)) && first.is_none() {
                    first = Some(format!("request.url/response._url {field} {url:?}"));
                }
            }
        }
        (count, first)
    }

    fn sweep(label: &str, insertions: impl Iterator<Item = String>) {
        let started = Instant::now();
        let (mut insert_count, mut candidates_count, mut positive, mut field_count, mut failures) =
            (0, 0, 0, 0, 0);
        for insert in insertions {
            insert_count += 1;
            for host in candidates(&insert) {
                candidates_count += 1;
                if !oracle(&host, &["adobelogincom".into()]) {
                    continue;
                }
                positive += 1;
                let (count, failure) = check_carriers(&host);
                field_count += count;
                if let Some(failure) = failure {
                    failures += 1;
                    if failures <= 12 {
                        eprintln!("{label} insertion {insert:?}, host {host:?}: {failure}");
                    }
                }
            }
        }
        eprintln!("{label}: {insert_count} insertions, {candidates_count} hosts, {positive} parser-positive hosts, {field_count} field cases, {failures} failing hosts, {:?}", started.elapsed());
        assert!(positive > 0);
        assert_eq!(failures, 0, "{label} parser-positive hosts survived");
    }

    #[test]
    fn sweep_parser_oracle_bmp() {
        sweep(
            "BMP",
            (0..=0xffff)
                .filter_map(char::from_u32)
                .map(|c| c.to_string()),
        );
    }

    #[test]
    fn sweep_parser_oracle_supplementary() {
        sweep(
            "supplementary",
            (0x10000..=0x10ffff)
                .filter_map(char::from_u32)
                .map(|c| c.to_string()),
        );
    }

    #[test]
    fn sweep_parser_oracle_substitutions() {
        let expected = ["adobelogincom".into()];
        for width in 1..=3 {
            let started = Instant::now();
            let last_scalar = if width == 1 { 0x10ffff } else { 0xffff };
            let (mut scalars, mut hosts, mut positive, mut fields) = (0, 0, 0, 0);
            for scalar in (0..=last_scalar).filter_map(char::from_u32) {
                scalars += 1;
                for start in 0..=REGISTRABLE.len() - width {
                    let host = format!(
                        "ims-na1.{}{scalar}{}",
                        &REGISTRABLE[..start],
                        &REGISTRABLE[start + width..]
                    );
                    hosts += 1;
                    if !oracle(&host, &expected) {
                        continue;
                    }
                    positive += 1;
                    let (count, failure) = check_carriers(&host);
                    fields += count;
                    assert!(
                        failure.is_none(),
                        "width {width}, host {host:?}: {failure:?}"
                    );
                }
            }
            eprintln!(
                "substitutions width {width}: {scalars} scalars, {hosts} hosts, {positive} parser-positive hosts, {fields} field cases, {:?}",
                started.elapsed()
            );
            assert!(positive > 0);
        }
    }

    #[test]
    fn mixed_unicode_mappings_blank_metadata() {
        for host in [
            "ims-na1.adobelogİncom",
            "ims-na1.aǆobelogincom",
            "ims-na1.adobelogiŉcom",
            "ims-na1.adobelogin℃om",
        ] {
            assert!(oracle(host, &["adobelogincom".into()]), "{host:?}");
            let mut value = json!(format!("See https://{host}/p?state=SYNTH"));
            scrub(&mut value);
            assert_eq!(value, "", "{host:?}");
        }
    }

    #[test]
    fn sweep_injected_catalog_uses_the_registrable_name() {
        let injected = domains(&["https://third.ex-ample.test".into()]);
        let actual = needles_from_hosts(&injected);
        let expected = ["exampletest".into()];
        for host in ["ex-ample.test", "x.ex-ample.test", "Ｅx-ample.test"] {
            assert!(oracle(host, &expected));
            assert!(should_blank(host, &actual), "{host:?}");
        }
    }

    #[test]
    fn sweep_parser_examples_keep_only_mapped_alphanumerics() {
        for host in [
            "ims-na1.adobe\u{034f}login.com",
            "ims-na1.ａｄｏｂｅｌｏｇｉｎ．ｃｏｍ",
            "ims-na1.𝐚𝐝𝐨𝐛𝐞𝐥𝐨𝐠𝐢𝐧。𝐜𝐨𝐦",
            "ims-na1.ⓐⓓⓞⓑⓔⓛⓞⓖⓘⓝ｡ⓒⓞⓜ",
        ] {
            assert!(oracle(host, &["adobelogincom".into()]), "{host:?}");
            let (_, failure) = check_carriers(host);
            assert!(failure.is_none(), "{host:?}: {failure:?}");
        }
    }

    #[test]
    fn combining_marks_that_reject_the_host_still_blank_fields() {
        let marks = [
            "\u{0301}",
            "\u{0903}",
            "\u{094d}",
            "\u{20dd}",
            "\u{3099}",
            "\u{1d165}",
        ];
        for mark in marks {
            for host in [
                format!("{mark}{HOST}"),
                format!("{HOST}.{mark}{mark}"),
                format!("x.{mark}{HOST}"),
                format!("\u{00a0}{mark}{HOST}"),
            ] {
                assert!(Host::parse(&host).is_err(), "{host:?}");
                let (_, failure) = check_carriers(&host);
                assert!(failure.is_none(), "{host:?}: {failure:?}");
            }
        }
    }

    const MARK_RANGES: &[(u32, u32)] = &[
        (0x300, 0x36f),
        (0x483, 0x489),
        (0x591, 0x5bd),
        (0x5bf, 0x5bf),
        (0x5c1, 0x5c2),
        (0x5c4, 0x5c5),
        (0x5c7, 0x5c7),
        (0x610, 0x61a),
        (0x64b, 0x65f),
        (0x670, 0x670),
        (0x6d6, 0x6dc),
        (0x6df, 0x6e4),
        (0x6e7, 0x6e8),
        (0x6ea, 0x6ed),
        (0x711, 0x711),
        (0x730, 0x74a),
        (0x7a6, 0x7b0),
        (0x7eb, 0x7f3),
        (0x7fd, 0x7fd),
        (0x816, 0x819),
        (0x81b, 0x823),
        (0x825, 0x827),
        (0x829, 0x82d),
        (0x859, 0x85b),
        (0x897, 0x89f),
        (0x8ca, 0x8e1),
        (0x8e3, 0x903),
        (0x93a, 0x93c),
        (0x93e, 0x94f),
        (0x951, 0x957),
        (0x962, 0x963),
        (0x981, 0x983),
        (0x9bc, 0x9bc),
        (0x9be, 0x9c4),
        (0x9c7, 0x9c8),
        (0x9cb, 0x9cd),
        (0x9d7, 0x9d7),
        (0x9e2, 0x9e3),
        (0x9fe, 0x9fe),
        (0xa01, 0xa03),
        (0xa3c, 0xa3c),
        (0xa3e, 0xa42),
        (0xa47, 0xa48),
        (0xa4b, 0xa4d),
        (0xa51, 0xa51),
        (0xa70, 0xa71),
        (0xa75, 0xa75),
        (0xa81, 0xa83),
        (0xabc, 0xabc),
        (0xabe, 0xac5),
        (0xac7, 0xac9),
        (0xacb, 0xacd),
        (0xae2, 0xae3),
        (0xafa, 0xaff),
        (0xb01, 0xb03),
        (0xb3c, 0xb3c),
        (0xb3e, 0xb44),
        (0xb47, 0xb48),
        (0xb4b, 0xb4d),
        (0xb55, 0xb57),
        (0xb62, 0xb63),
        (0xb82, 0xb82),
        (0xbbe, 0xbc2),
        (0xbc6, 0xbc8),
        (0xbca, 0xbcd),
        (0xbd7, 0xbd7),
        (0xc00, 0xc04),
        (0xc3c, 0xc3c),
        (0xc3e, 0xc44),
        (0xc46, 0xc48),
        (0xc4a, 0xc4d),
        (0xc55, 0xc56),
        (0xc62, 0xc63),
        (0xc81, 0xc83),
        (0xcbc, 0xcbc),
        (0xcbe, 0xcc4),
        (0xcc6, 0xcc8),
        (0xcca, 0xccd),
        (0xcd5, 0xcd6),
        (0xce2, 0xce3),
        (0xcf3, 0xcf3),
        (0xd00, 0xd03),
        (0xd3b, 0xd3c),
        (0xd3e, 0xd44),
        (0xd46, 0xd48),
        (0xd4a, 0xd4d),
        (0xd57, 0xd57),
        (0xd62, 0xd63),
        (0xd81, 0xd83),
        (0xdca, 0xdca),
        (0xdcf, 0xdd4),
        (0xdd6, 0xdd6),
        (0xdd8, 0xddf),
        (0xdf2, 0xdf3),
        (0xe31, 0xe31),
        (0xe34, 0xe3a),
        (0xe47, 0xe4e),
        (0xeb1, 0xeb1),
        (0xeb4, 0xebc),
        (0xec8, 0xece),
        (0xf18, 0xf19),
        (0xf35, 0xf35),
        (0xf37, 0xf37),
        (0xf39, 0xf39),
        (0xf3e, 0xf3f),
        (0xf71, 0xf84),
        (0xf86, 0xf87),
        (0xf8d, 0xf97),
        (0xf99, 0xfbc),
        (0xfc6, 0xfc6),
        (0x102b, 0x103e),
        (0x1056, 0x1059),
        (0x105e, 0x1060),
        (0x1062, 0x1064),
        (0x1067, 0x106d),
        (0x1071, 0x1074),
        (0x1082, 0x108d),
        (0x108f, 0x108f),
        (0x109a, 0x109d),
        (0x135d, 0x135f),
        (0x1712, 0x1715),
        (0x1732, 0x1734),
        (0x1752, 0x1753),
        (0x1772, 0x1773),
        (0x17b4, 0x17d3),
        (0x17dd, 0x17dd),
        (0x180b, 0x180d),
        (0x180f, 0x180f),
        (0x1885, 0x1886),
        (0x18a9, 0x18a9),
        (0x1920, 0x192b),
        (0x1930, 0x193b),
        (0x1a17, 0x1a1b),
        (0x1a55, 0x1a5e),
        (0x1a60, 0x1a7c),
        (0x1a7f, 0x1a7f),
        (0x1ab0, 0x1add),
        (0x1ae0, 0x1aeb),
        (0x1b00, 0x1b04),
        (0x1b34, 0x1b44),
        (0x1b6b, 0x1b73),
        (0x1b80, 0x1b82),
        (0x1ba1, 0x1bad),
        (0x1be6, 0x1bf3),
        (0x1c24, 0x1c37),
        (0x1cd0, 0x1cd2),
        (0x1cd4, 0x1ce8),
        (0x1ced, 0x1ced),
        (0x1cf4, 0x1cf4),
        (0x1cf7, 0x1cf9),
        (0x1dc0, 0x1dff),
        (0x20d0, 0x20f0),
        (0x2cef, 0x2cf1),
        (0x2d7f, 0x2d7f),
        (0x2de0, 0x2dff),
        (0x302a, 0x302f),
        (0x3099, 0x309a),
        (0xa66f, 0xa672),
        (0xa674, 0xa67d),
        (0xa69e, 0xa69f),
        (0xa6f0, 0xa6f1),
        (0xa802, 0xa802),
        (0xa806, 0xa806),
        (0xa80b, 0xa80b),
        (0xa823, 0xa827),
        (0xa82c, 0xa82c),
        (0xa880, 0xa881),
        (0xa8b4, 0xa8c5),
        (0xa8e0, 0xa8f1),
        (0xa8ff, 0xa8ff),
        (0xa926, 0xa92d),
        (0xa947, 0xa953),
        (0xa980, 0xa983),
        (0xa9b3, 0xa9c0),
        (0xa9e5, 0xa9e5),
        (0xaa29, 0xaa36),
        (0xaa43, 0xaa43),
        (0xaa4c, 0xaa4d),
        (0xaa7b, 0xaa7d),
        (0xaab0, 0xaab0),
        (0xaab2, 0xaab4),
        (0xaab7, 0xaab8),
        (0xaabe, 0xaabf),
        (0xaac1, 0xaac1),
        (0xaaeb, 0xaaef),
        (0xaaf5, 0xaaf6),
        (0xabe3, 0xabea),
        (0xabec, 0xabed),
        (0xfb1e, 0xfb1e),
        (0xfe00, 0xfe0f),
        (0xfe20, 0xfe2f),
        (0x101fd, 0x101fd),
        (0x102e0, 0x102e0),
        (0x10376, 0x1037a),
        (0x10a01, 0x10a03),
        (0x10a05, 0x10a06),
        (0x10a0c, 0x10a0f),
        (0x10a38, 0x10a3a),
        (0x10a3f, 0x10a3f),
        (0x10ae5, 0x10ae6),
        (0x10d24, 0x10d27),
        (0x10d69, 0x10d6d),
        (0x10eab, 0x10eac),
        (0x10efa, 0x10eff),
        (0x10f46, 0x10f50),
        (0x10f82, 0x10f85),
        (0x11000, 0x11002),
        (0x11038, 0x11046),
        (0x11070, 0x11070),
        (0x11073, 0x11074),
        (0x1107f, 0x11082),
        (0x110b0, 0x110ba),
        (0x110c2, 0x110c2),
        (0x11100, 0x11102),
        (0x11127, 0x11134),
        (0x11145, 0x11146),
        (0x11173, 0x11173),
        (0x11180, 0x11182),
        (0x111b3, 0x111c0),
        (0x111c9, 0x111cc),
        (0x111ce, 0x111cf),
        (0x1122c, 0x11237),
        (0x1123e, 0x1123e),
        (0x11241, 0x11241),
        (0x112df, 0x112ea),
        (0x11300, 0x11303),
        (0x1133b, 0x1133c),
        (0x1133e, 0x11344),
        (0x11347, 0x11348),
        (0x1134b, 0x1134d),
        (0x11357, 0x11357),
        (0x11362, 0x11363),
        (0x11366, 0x1136c),
        (0x11370, 0x11374),
        (0x113b8, 0x113c0),
        (0x113c2, 0x113c2),
        (0x113c5, 0x113c5),
        (0x113c7, 0x113ca),
        (0x113cc, 0x113d0),
        (0x113d2, 0x113d2),
        (0x113e1, 0x113e2),
        (0x11435, 0x11446),
        (0x1145e, 0x1145e),
        (0x114b0, 0x114c3),
        (0x115af, 0x115b5),
        (0x115b8, 0x115c0),
        (0x115dc, 0x115dd),
        (0x11630, 0x11640),
        (0x116ab, 0x116b7),
        (0x1171d, 0x1172b),
        (0x1182c, 0x1183a),
        (0x11930, 0x11935),
        (0x11937, 0x11938),
        (0x1193b, 0x1193e),
        (0x11940, 0x11940),
        (0x11942, 0x11943),
        (0x119d1, 0x119d7),
        (0x119da, 0x119e0),
        (0x119e4, 0x119e4),
        (0x11a01, 0x11a0a),
        (0x11a33, 0x11a39),
        (0x11a3b, 0x11a3e),
        (0x11a47, 0x11a47),
        (0x11a51, 0x11a5b),
        (0x11a8a, 0x11a99),
        (0x11b60, 0x11b67),
        (0x11c2f, 0x11c36),
        (0x11c38, 0x11c3f),
        (0x11c92, 0x11ca7),
        (0x11ca9, 0x11cb6),
        (0x11d31, 0x11d36),
        (0x11d3a, 0x11d3a),
        (0x11d3c, 0x11d3d),
        (0x11d3f, 0x11d45),
        (0x11d47, 0x11d47),
        (0x11d8a, 0x11d8e),
        (0x11d90, 0x11d91),
        (0x11d93, 0x11d97),
        (0x11ef3, 0x11ef6),
        (0x11f00, 0x11f01),
        (0x11f03, 0x11f03),
        (0x11f34, 0x11f3a),
        (0x11f3e, 0x11f42),
        (0x11f5a, 0x11f5a),
        (0x13440, 0x13440),
        (0x13447, 0x13455),
        (0x1611e, 0x1612f),
        (0x16af0, 0x16af4),
        (0x16b30, 0x16b36),
        (0x16f4f, 0x16f4f),
        (0x16f51, 0x16f87),
        (0x16f8f, 0x16f92),
        (0x16fe4, 0x16fe4),
        (0x16ff0, 0x16ff1),
        (0x1bc9d, 0x1bc9e),
        (0x1cf00, 0x1cf2d),
        (0x1cf30, 0x1cf46),
        (0x1d165, 0x1d169),
        (0x1d16d, 0x1d172),
        (0x1d17b, 0x1d182),
        (0x1d185, 0x1d18b),
        (0x1d1aa, 0x1d1ad),
        (0x1d242, 0x1d244),
        (0x1da00, 0x1da36),
        (0x1da3b, 0x1da6c),
        (0x1da75, 0x1da75),
        (0x1da84, 0x1da84),
        (0x1da9b, 0x1da9f),
        (0x1daa1, 0x1daaf),
        (0x1e000, 0x1e006),
        (0x1e008, 0x1e018),
        (0x1e01b, 0x1e021),
        (0x1e023, 0x1e024),
        (0x1e026, 0x1e02a),
        (0x1e08f, 0x1e08f),
        (0x1e130, 0x1e136),
        (0x1e2ae, 0x1e2ae),
        (0x1e2ec, 0x1e2ef),
        (0x1e4ec, 0x1e4ef),
        (0x1e5ee, 0x1e5ef),
        (0x1e6e3, 0x1e6e3),
        (0x1e6e6, 0x1e6e6),
        (0x1e6ee, 0x1e6ef),
        (0x1e6f5, 0x1e6f5),
        (0x1e8d0, 0x1e8d6),
        (0x1e944, 0x1e94a),
        (0xe0100, 0xe01ef),
    ];

    fn pairs() -> Vec<String> {
        use std::collections::BTreeSet;

        let marks: Vec<_> = MARK_RANGES
            .iter()
            .flat_map(|&(start, end)| start..=end)
            .filter_map(char::from_u32)
            .collect();
        let joiners = vec!['\u{200c}', '\u{200d}'];
        let ignorables = [
            0xad, 0x34f, 0x61c, 0x180e, 0x200b, 0x200e, 0x200f, 0x2060, 0xfeff,
        ]
        .into_iter()
        .chain(0x180b..=0x180d)
        .chain(0x202a..=0x202e)
        .chain(0x2066..=0x2069)
        .chain(0xfe00..=0xfe0f)
        .chain(0xe0100..=0xe01ef)
        .filter_map(char::from_u32)
        .collect::<Vec<_>>();
        let (mut separators, mut dots) = (Vec::new(), Vec::new());
        let mut rejected = 0;
        for c in (0..=0x10ffff).filter_map(char::from_u32) {
            match Host::parse(&format!("a{c}a")) {
                Ok(Host::Domain(domain)) if domain == "a.a" => dots.push(c),
                Err(_) => {
                    rejected += 1;
                    if c <= '\u{ffff}' || c as u32 % 257 == 0 {
                        separators.push(c);
                    }
                }
                _ => {}
            }
        }
        for c in ['\u{3002}', '\u{ff0e}', '\u{ff61}'] {
            assert!(dots.contains(&c));
        }
        let classes = [marks, joiners, ignorables, separators, dots];
        eprintln!(
            "pair pools {:?}; parser rejects {rejected} framed probes",
            classes.each_ref().map(Vec::len)
        );
        let mut pairs = BTreeSet::new();
        for left in &classes {
            for right in &classes {
                for (a, b) in left
                    .iter()
                    .cycle()
                    .zip(right.iter().cycle())
                    .take(left.len().max(right.len()))
                {
                    pairs.insert(format!("{a}{b}"));
                }
            }
        }
        for mark in ['\u{0301}', '\u{0903}', '\u{20dd}'] {
            for neighbor in ['\u{0301}', '\u{200d}', '\u{ad}', '\u{a0}', '\u{3002}'] {
                pairs.insert(format!("{mark}{neighbor}"));
                pairs.insert(format!("{neighbor}{mark}"));
            }
        }
        pairs.into_iter().collect()
    }

    #[test]
    fn sweep_parser_oracle_pairs() {
        let started = Instant::now();
        let pairs = pairs();
        eprintln!("generated {} pairs in {:?}", pairs.len(), started.elapsed());
        sweep("pairs", pairs.into_iter());
    }

    #[test]
    fn checks_all_decode_layers_and_skips_invalid_utf8() {
        let text = "%61dobelogin.com";
        let layered = |depth: usize| text.replacen('%', &format!("%{}", "25".repeat(depth - 1)), 1);
        for depth in 1..=8 {
            assert!(blanks(&layered(depth)), "layer {depth}");
        }
        for (text, expected) in [
            ("%25%36%31dobelogin.com", true),
            ("%61do%C0%80belogin.com", true),
            ("adobe%E3%09%80%0A%82login.com", true),
            ("adobe%0Dlogin.com", true),
            ("ordinary%ZZ%C0%80", false),
        ] {
            assert_eq!(blanks(text), expected, "{text:?}");
        }
    }

    #[test]
    fn ninth_layer_fails_closed_for_an_ordinary_field() {
        let field = |depth: usize| format!("ordinary%{}2e", "25".repeat(depth - 1));
        assert!(!blanks(&field(8)));
        assert!(blanks(&field(9)));
    }

    #[test]
    fn preserves_ordinary_fields_and_documents_overblanking() {
        for text in [
            "ims-na1.adobelogin.org",
            "adobelogin.co",
            "https://ordinary.test/a//x?keep=1#after",
            "ordinary%20text",
            "tabs\tand\rnewlines\n",
            &"日".repeat(400),
            &"x".repeat(FIELD_BYTES),
        ] {
            let mut value = json!(text);
            scrub(&mut value);
            assert_eq!(value, text);
        }
        for text in ["adobe-login.com", &"x".repeat(FIELD_BYTES + 1)] {
            let mut value = json!(text);
            scrub(&mut value);
            assert_eq!(value, "");
        }
    }

    #[test]
    fn drops_matching_query_name_and_empties_matching_query_value() {
        let url = format!("{REQUEST}?first=plain&{HOST}=drop&q={HOST}&last=untouched");
        assert_eq!(
            query_pairs(&url),
            [
                json!({"name":"first","value":"plain"}),
                json!({"name":"q","value":""}),
                json!({"name":"last","value":"untouched"}),
            ]
        );
    }

    #[test]
    fn drops_matching_header_name_and_keeps_an_empty_header_array() {
        let entry = metadata(&json!({
            "request": {"url": REQUEST, "headers":[{"name": HOST, "value":"drop"}]},
            "response": {"headers":[{"name":"X-Keep", "value": HOST}]}
        }));
        assert_eq!(entry["request"]["headers"], json!([]));
        assert_eq!(
            entry["response"]["headers"],
            json!([{"name":"X-Keep","value":""}])
        );
    }

    #[test]
    fn empties_each_string_field_and_keeps_redirect_location_member() {
        let entry = metadata(&json!({
            "comment": HOST,
            "request": {"url": HOST, "method": HOST, "httpVersion": HOST, "postData":{"mimeType": HOST}},
            "response": {"_url": HOST, "httpVersion": HOST, "statusText": HOST, "content":{"mimeType": HOST},
                "redirectURL": HOST, "headers":[{"name":"Location","value": HOST}]}
        }));
        assert_eq!(
            entry,
            json!({
                "comment":"",
                "request":{"url":"","method":"","httpVersion":"","queryString":[],"postData":{"mimeType":""}},
                "response":{"_url":"","httpVersion":"","statusText":"","content":{"mimeType":""},
                    "redirectURL":"","headers":[{"name":"Location","value":""}]}
            })
        );
    }

    #[test]
    fn omits_matching_request_response_and_authority_hops() {
        for entry in [
            json!({"request":{"url":format!("{REQUEST}?next={HOST}")}}),
            json!({"response":{"_url":format!("https://{HOST}/p")}}),
            json!({"request":{"headers":[{"name":"HOST","value":format!("{HOST}:8443")}]}}),
            json!({"response":{"headers":[{"name":":authority","value":format!("{HOST}.")}]}}),
        ] {
            assert!(hop(&entry), "{entry}");
        }
        assert!(!hop(
            &json!({"request":{"headers":[{"name":"Host","value":"ims-na1.adobelogin.org"}]}})
        ));
    }
}
