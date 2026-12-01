use super::{label, pilot, quoted, Call, Error};
use serde_json::{json, Value};
use url::Url;

const JKT: &str = "GcQ_AwlsJJaOnKknp1hXLIo08um7bX0k796qClT9C8s";

fn argv(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| arg.to_string()).collect()
}

fn initial(url: &str, ttl: &str) -> Result<Call, Error> {
    Call::parse(&argv(&["lease", "request", "--allow", url, "--for", ttl]))
}

fn variant(result: Result<Call, Error>) -> String {
    match result {
        Ok(call) => format!("Ok({})", call.params),
        Err(err) => format!("{err:?}"),
    }
}

fn reason(err: Error) -> String {
    let output = err.output(None, false);
    let parsed: Value = serde_json::from_str(&output.stderr).unwrap();
    assert_eq!(output.code, 1);
    assert_eq!(output.stdout, "");
    parsed["reason"].as_str().unwrap().to_string()
}

fn pending(call: &Call, result: Value) -> String {
    call.pending(&result).unwrap()
}

fn reply() -> Value {
    json!({"request":"R1","lease":"L1","jkt":JKT})
}

fn grammar(raw: &str) -> Result<(), Error> {
    let url = Url::parse(raw).map_err(|_| Error::Pilot)?;
    pilot(raw, &url)
}

fn host(last: usize) -> String {
    format!(
        "{}.{}.{}.{}",
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(63),
        "d".repeat(last)
    )
}

fn requests(args: &[&str]) -> usize {
    let mut sent = 0;
    if let Ok(call) = Call::parse(&argv(args)) {
        let _ = call.run_with(&mut |_, _| {
            sent += 1;
            Err(Error::Unavailable)
        });
    }
    sent
}

#[test]
fn accepted_initial_exact_urls_send_one_exact_rule_with_the_literal() {
    for url in [
        "https://h.example/",
        "https://h.example/foo-bar/~index_2.0/",
        "https://h.example/my%20report/",
        "https://h.example:8443/Invoice_1042",
        "https://xn--bcher-kva.example/Invoice_1042",
        "https://h.example/foo",
        "https://h.example/foo/",
        "https://h.example/Invoice_A",
        "https://h.example/invoice_a",
        "https://a.b.h.example/A-z_9.~",
        "https://h.example/a%20%20b/%20",
        "https://h.example:0/",
        "https://h.example:1/x",
        "https://h.example:65535/x",
        "https://h.0xname/",
        "https://h.0x-abc/x",
        "https://0x7f.example/x",
        "https://ab--cd.example/invoice",
        "https://xn--ls8h.example/x",
    ] {
        let call = initial(url, "15m").unwrap_or_else(|err| panic!("{url}: {err:?}"));
        assert_eq!(call.method, "Slicc.leaseRequest");
        assert_eq!(
            call.params,
            json!({"allow":[{"kind":"exact","url":url}],"ttlSeconds":900}),
            "{url}"
        );
    }
}

#[test]
fn slashless_trailing_slash_and_case_are_distinct_rules() {
    let url = |raw: &str| initial(raw, "1h").unwrap().params["allow"][0]["url"].clone();
    assert_ne!(url("https://h.example/foo"), url("https://h.example/foo/"));
    assert_ne!(url("https://h.example/Foo"), url("https://h.example/foo"));
    assert_eq!(
        url("https://h.example/foo/"),
        json!("https://h.example/foo/")
    );
}

#[test]
fn the_origin_route_keeps_the_released_wire_and_output() {
    let call = initial("https://billing.example", "1h").unwrap();
    assert_eq!(
        call.wire(),
        r#"{"id":1,"method":"Slicc.leaseRequest","params":{"allow":[{"kind":"origin","url":"https://billing.example"}],"ttlSeconds":3600}}"#
    );
    assert_eq!(
        pending(&call, reply()),
        format!("Request: R1\nLease: L1\nPending owner review.\nCopy this line into the owner's terminal to review, not grant:\nslicc lease review --to jkt:{JKT} --allow https://billing.example --for 1h\n")
    );
    let reasoned = Call::parse(&argv(&[
        "lease",
        "request",
        "--allow",
        "https://billing.example",
        "--for",
        "1h",
        "--reason",
        "Open receipt",
    ]))
    .unwrap();
    assert_eq!(
        reasoned.wire(),
        r#"{"id":1,"method":"Slicc.leaseRequest","params":{"allow":[{"kind":"origin","url":"https://billing.example"}],"reason":"Open receipt","ttlSeconds":3600}}"#
    );
    let ipv6 = initial("https://[::1]", "15m").unwrap();
    assert_eq!(
        ipv6.params,
        json!({"allow":[{"kind":"origin","url":"https://[::1]"}],"ttlSeconds":900})
    );
    assert!(pending(&ipv6, reply()).ends_with(&format!(
        "Pending owner review.\nCopy this line into the owner's terminal to review, not grant:\nslicc lease review --to jkt:{JKT} --allow 'https://[::1]' --for 15m\n"
    )));
}

#[test]
fn the_exact_route_wire_golden() {
    let call = initial("https://h.example/foo", "15m").unwrap();
    assert_eq!(
        call.wire(),
        r#"{"id":1,"method":"Slicc.leaseRequest","params":{"allow":[{"kind":"exact","url":"https://h.example/foo"}],"ttlSeconds":900}}"#
    );
    let reasoned = Call::parse(&argv(&[
        "lease",
        "request",
        "--allow=https://h.example/foo",
        "--for=15m",
        "--reason=Read invoice",
    ]))
    .unwrap();
    assert_eq!(
        reasoned.wire(),
        r#"{"id":1,"method":"Slicc.leaseRequest","params":{"allow":[{"kind":"exact","url":"https://h.example/foo"}],"reason":"Read invoice","ttlSeconds":900}}"#
    );
    assert!(call.params.get("lease").is_none());
}

#[test]
fn exact_root_is_not_an_origin_and_the_origin_is_not_an_exact_root() {
    assert_eq!(
        initial("https://billing.example/", "1h").unwrap().params["allow"],
        json!([{"kind":"exact","url":"https://billing.example/"}])
    );
    assert_eq!(
        initial("https://billing.example", "1h").unwrap().params["allow"],
        json!([{"kind":"origin","url":"https://billing.example"}])
    );
    assert_eq!(
        initial("https://billing.example:8443", "1h")
            .unwrap()
            .params["allow"],
        json!([{"kind":"origin","url":"https://billing.example:8443"}])
    );
}

#[test]
fn the_exact_review_golden_has_the_scope_sentences_and_a_single_quoted_word() {
    let call = initial("https://h.example/foo", "15m").unwrap();
    assert_eq!(
        pending(&call, reply()),
        format!("Request: R1\nLease: L1\nPending owner review.\nScope: exact document, https://h.example/foo\nThis client does not verify which document is read.\nCopy this line into the owner's terminal to review, not grant:\nslicc lease review --to jkt:{JKT} --allow 'https://h.example/foo' --for 15m\n")
    );
    let spaced = initial("https://h.example/Invoice%201042", "15m").unwrap();
    assert!(pending(&spaced, reply()).ends_with(&format!(
        "Scope: exact document, https://h.example/Invoice%201042\nThis client does not verify which document is read.\nCopy this line into the owner's terminal to review, not grant:\nslicc lease review --to jkt:{JKT} --allow 'https://h.example/Invoice%201042' --for 15m\n"
    )));
    let origin = pending(&initial("https://h.example", "15m").unwrap(), reply());
    assert!(!origin.contains("Scope:"));
    assert!(!origin.contains("does not verify"));
    assert!(origin.ends_with(" --allow https://h.example --for 15m\n"));
}

#[test]
fn the_quoting_function_escapes_an_apostrophe() {
    assert_eq!(quoted("a'b"), r"'a'\''b'");
    assert_eq!(quoted("https://h.example/x"), "'https://h.example/x'");
    assert_eq!(quoted(""), "''");
}

#[test]
fn the_duration_is_generated_from_the_sent_seconds() {
    for (raw, seconds, shown) in [
        ("900s", 900, "15m"),
        ("15m", 900, "15m"),
        ("3600s", 3600, "1h"),
        ("60m", 3600, "1h"),
        ("1h", 3600, "1h"),
        ("901s", 901, "901s"),
        ("90m", 5400, "90m"),
    ] {
        let call = initial("https://h.example/foo", raw).unwrap();
        assert_eq!(call.params["ttlSeconds"], json!(seconds), "{raw}");
        let text = pending(&call, reply());
        assert!(
            text.ends_with(&format!(" --allow 'https://h.example/foo' --for {shown}\n")),
            "{raw}: {text}"
        );
    }
}

#[test]
fn the_review_line_comes_from_the_typed_rule_not_the_reply_or_reason() {
    let call = Call::parse(&argv(&[
        "lease",
        "request",
        "--allow",
        "https://h.example/foo",
        "--for",
        "15m",
        "--reason",
        "PRIVATE https://evil.example/x",
    ]))
    .unwrap();
    let text = pending(
        &call,
        json!({
            "request":"R1",
            "lease":"L1",
            "jkt":JKT,
            "allow":[{"kind":"origin","url":"https://evil.example"}],
            "url":"https://evil.example/x",
            "ttlSeconds":86400,
            "reviewCommand":"PRIVATE"
        }),
    );
    assert!(!text.contains("evil"));
    assert!(!text.contains("PRIVATE"));
    assert!(text.ends_with(&format!(
        "slicc lease review --to jkt:{JKT} --allow 'https://h.example/foo' --for 15m\n"
    )));
    for jkt in ["PRIVATE;", "GcQ_AwlsJJaOnKknp1hXLIo08um7bX0k796qClT9C8B"] {
        assert!(matches!(
            call.pending(&json!({"request":"R1","lease":"L1","jkt":jkt})),
            Err(Error::InvalidReply)
        ));
    }
}

const PILOT_DENIED: &[&str] = &[
    "https://billing.example./Invoice_1042",
    "https://billing.example//",
    "https://billing.example/a//b",
    "https://127.0.0.1/invoice",
    "https://10.0.0.1/invoice",
    "https://[::1]/invoice",
    "https://[2001:db8::1]/invoice",
    "https://intranet/invoice",
    "https://localhost/invoice",
    "https://app.localhost/invoice",
    "https://billing.example/Invoice_1042?view=one",
    "https://billing.example/Invoice_1042?",
    "https://billing.example/Invoice_1042#paid",
    "https://billing.example/Invoice_1042#",
    "https://billing.example/Invoice_1042?#",
    "https://billing.example/?",
    "https://billing.example/#",
    "https://billing.example/*",
    "https://billing.example/**",
    "https://billing.example/invoices/**",
    "https://billing.example/a*b",
    "https://billing.example/a'b",
    "https://billing.example/a$b",
    "https://billing.example/a;b",
    "https://billing.example/a&b",
    "https://billing.example/a[b",
    "https://billing.example/a]b",
    "https://billing.example/a(b",
    "https://billing.example/a)b",
    "https://billing.example/a!b",
    "https://billing.example/a+b",
    "https://billing.example/a,b",
    "https://billing.example/a=b",
    "https://billing.example/a@b",
    "https://billing.example/a:b",
    "https://billing.example/a|b",
    "https://-not.example/invoice",
    "https://not-.example/invoice",
    "https://a.b.localhost/invoice",
    "https://[::ffff:7f00:1]/invoice",
    "https://*.example/Invoice_1042",
    "https://*.billing.example/",
    "https://a*.example/x",
];

const ESCAPES: &[&str] = &[
    "%41",
    "%2D",
    "%2E",
    "%5F",
    "%7E",
    "%25",
    "%2F",
    "%5C",
    "%3F",
    "%23",
    "%3A",
    "%40",
    "%21",
    "%24",
    "%26",
    "%27",
    "%28",
    "%29",
    "%2A",
    "%2B",
    "%2C",
    "%3B",
    "%3D",
    "%22",
    "%3C",
    "%3E",
    "%60",
    "%7B",
    "%7D",
    "%5B",
    "%5D",
    "%5E",
    "%7C",
    "%00",
    "%1F",
    "%7F",
    "%80",
    "%E2%82%AC",
    "%C3%A9",
    "%2f",
    "%c3",
    "%e2",
    "%2e",
    "%7e",
    "%20%41",
    "%25%32%30",
];

const MALFORMED: &[&str] = &[
    "https://BILLING.EXAMPLE/Invoice_1042",
    "https://Billing.example/Invoice_1042",
    "HTTPS://billing.example/Invoice_1042",
    "https://billing.example:443/Invoice_1042",
    "https://billing.example:08443/Invoice_1042",
    "https://bücher.example/Invoice_1042",
    "https://agent@billing.example/Invoice_1042",
    "https://@billing.example/Invoice_1042",
    "https://agent:p@billing.example/Invoice_1042",
    "https://billing.example\\Invoice_1042",
    "https://billing.example/a\\b",
    "https://billing.example/Invoi\u{1}ce_1042",
    "https://billing.example/Invoi\tce_1042",
    "https://billing.example/a b",
    "https://billing.example/a\nb",
    "https://billing.example/a%",
    "https://billing.example/a%2",
    "https://billing.example/a%G1",
    "https://billing.example/Inv%xx",
    "https://billing.example/./Invoice_1042",
    "https://billing.example/old/../Invoice_1042",
    "https://billing.example/old/%2E%2e/Invoice_1042",
    "https://billing.example/a\"b",
    "https://billing.example/a<b",
    "https://billing.example/a>b",
    "https://billing.example/a`b",
    "https://billing.example/a{b",
    "https://billing.example/a}b",
    "https://billing.example/a^b",
    "https://*.example",
    "https://*.EXAMPLE/Invoice_1042",
    "https://*.example:443/Invoice_1042",
    "https://not_dns.example/invoice",
    "https://2130706433/invoice",
    "https://0177.0.0.1/invoice",
    "https://0x7f.0.0.1/invoice",
    "https://0x7f000001/invoice",
    "https://127.1/invoice",
    "https://0x7f.1/Invoice_1042",
    "https://h.0xface/x",
    "https://h.0x/x",
    "https://h.123/x",
    "https://[::ffff:127.0.0.1]/invoice",
    "https://billing.example:00/x",
    "http://billing.example/Invoice_1042",
    "wss://billing.example/Invoice_1042",
    "data:text/plain,example",
    "javascript:void(0)",
    "file:///fixture",
    "blob:https://billing.example/fixture",
];

#[test]
fn pilot_exclusions_are_unsupported_with_the_pilot_message() {
    let mut urls: Vec<String> = PILOT_DENIED.iter().map(|u| u.to_string()).collect();
    urls.extend(
        ESCAPES
            .iter()
            .map(|escape| format!("https://billing.example/a{escape}b")),
    );
    urls.push(format!("https://billing.example/{}", "a".repeat(2049 - 24)));
    for url in &urls {
        let err = initial(url, "15m")
            .err()
            .unwrap_or_else(|| panic!("{url} accepted"));
        assert!(matches!(err, Error::Pilot), "{url}: {err:?}");
        assert_eq!(reason(err), "E_UNSUPPORTED");
        let output = err.output(None, false);
        assert!(output.stderr.contains("URL not supported in this pilot"));
        assert!(!output.stderr.contains("billing"));
    }
}

#[test]
fn the_2048_byte_ceiling_is_inclusive() {
    let at = format!("https://billing.example/{}", "a".repeat(2048 - 24));
    assert_eq!(at.len(), 2048);
    assert!(initial(&at, "15m").is_ok());
    let over = format!("{at}a");
    assert!(matches!(initial(&over, "15m"), Err(Error::Pilot)));
    assert!(matches!(
        initial(
            &format!("https://billing.example/{}", "a".repeat(4100)),
            "15m"
        ),
        Err(Error::Arguments)
    ));
}

#[test]
fn malformed_or_noncanonical_spellings_are_argument_errors() {
    for url in MALFORMED {
        let err = initial(url, "15m")
            .err()
            .unwrap_or_else(|| panic!("{url:?} accepted"));
        assert!(matches!(err, Error::Arguments), "{url:?}: {err:?}");
        assert_eq!(reason(err), "E_ARGUMENT");
    }
}

#[test]
fn protected_surfaces_are_scope_errors_on_both_routes() {
    for url in [
        "https://vault.sliccy.ai/invoice",
        "https://vault.sliccy.ai",
        "https://vault.sliccy.ai/invoice?q=1",
    ] {
        let err = initial(url, "15m")
            .err()
            .unwrap_or_else(|| panic!("{url} accepted"));
        assert!(matches!(err, Error::Protected), "{url}: {err:?}");
        assert_eq!(reason(err), "E_SCOPE");
    }
}

#[test]
fn zone_hosts_are_scope_errors_only_when_the_zone_protects_them() {
    for url in ["https://seven.sliccy.ai", "https://main--seven.sliccy.ai/os/index.html", "https://www.sliccy.ai/7", "https://ordinary.sliccy.ai"] {
        let err = initial(url, "15m").err().unwrap_or_else(|| panic!("{url} accepted"));
        assert!(matches!(err, Error::Protected), "{url}: {err:?}");
        assert_eq!(reason(err), "E_SCOPE");
    }
    for (url, kind) in [
        ("https://lease-pilot.sliccy.ai", "origin"),
        ("https://lease-pilot.sliccy.ai/auth/callback", "exact"),
        ("https://echo.sliccy.ai/x", "exact"),
        ("https://get.sliccy.ai", "origin"),
        ("https://sliccy.ai/x", "exact"),
        ("https://a.b.sliccy.ai", "origin"),
    ] {
        let call = initial(url, "15m").unwrap_or_else(|err| panic!("{url}: {err:?}"));
        assert_eq!(call.params["allow"], json!([{"kind": kind, "url": url}]), "{url}");
    }
}

#[test]
fn sign_in_hosts_are_requested_like_any_host() {
    for (url, kind) in [
        ("https://ims-na1.adobelogin.com/x", "exact"),
        ("https://ims-na1.adobelogin.com", "origin"),
        ("https://idp.example.test/login", "exact"),
        ("https://idp.example.test", "origin"),
    ] {
        let call = initial(url, "15m").unwrap_or_else(|err| panic!("{url}: {err:?}"));
        assert_eq!(call.params["allow"], json!([{"kind": kind, "url": url}]), "{url}");
    }
}

#[test]
fn one_rule_only_and_no_initial_exact_with_from() {
    for args in [
        vec![
            "--allow",
            "https://h.example/a",
            "--allow",
            "https://h.example/b",
            "--for",
            "15m",
        ],
        vec![
            "--from",
            "L1",
            "--add",
            "https://h.example/a",
            "--allow",
            "https://h.example/b",
        ],
        vec![
            "--allow",
            "https://h.example/a",
            "--from",
            "L1",
            "--for",
            "15m",
        ],
        vec!["--allow", "https://h.example/a"],
        vec!["--allow", "https://h.example/a", "--for", "0s"],
        vec![
            "--allow",
            "https://h.example/a",
            "--for",
            "15m",
            "--add",
            "https://h.example/b",
        ],
    ] {
        let mut full = vec!["lease", "request"];
        full.extend(&args);
        let err = Call::parse(&argv(&full))
            .err()
            .unwrap_or_else(|| panic!("{args:?}"));
        assert!(matches!(err, Error::Arguments), "{args:?}: {err:?}");
    }
}

#[test]
fn every_denied_shape_maps_to_the_same_code_on_every_parse() {
    let mut urls: Vec<String> = PILOT_DENIED
        .iter()
        .chain(MALFORMED)
        .map(|u| u.to_string())
        .collect();
    urls.extend(
        ESCAPES
            .iter()
            .map(|e| format!("https://billing.example/a{e}b")),
    );
    for url in &urls {
        let first = variant(initial(url, "15m"));
        for _ in 0..3 {
            assert_eq!(variant(initial(url, "15m")), first, "{url:?}");
        }
    }
}

#[test]
fn the_pilot_grammar_alone_refuses_what_the_canonical_compare_also_refuses() {
    for url in [
        "https://billing.example/./x",
        "https://billing.example/a/../x",
        "https://billing.example/a/.",
        "https://billing.example/a/..",
        "https://BILLING.example/x",
        "https://billing.example:443/x",
        "https://billing.example:00/x",
        "https://billing.example:08443/x",
        "https://billing.example:/x",
        "https://billing.example:99999/x",
        "https://agent@billing.example/x",
        "https://@billing.example/x",
        "https://[::1]/x",
        "https://xn--a.example/x",
        "https://xn--ascii-.example/x",
        "https://127.0.0.1/x",
        "https://a.b.localhost/x",
        "https://billing.example",
        "http://billing.example/x",
        "https:///x",
        "https://a..example/x",
        "https://billing.example/a b",
        "https://billing.example/a%",
        "https://billing.example/a%2",
        "https://billing.example/a\\b",
    ] {
        assert!(matches!(grammar(url), Err(Error::Pilot)), "{url}");
    }
    for url in [
        "https://billing.example/",
        "https://billing.example:8443/x/",
        "https://billing.example:0/x",
        "https://xn--bcher-kva.example/x",
        "https://ab--cd.example/x",
        "https://h.0xname/x",
        "https://h.example/a%20b",
    ] {
        assert!(grammar(url).is_ok(), "{url}");
    }
}

#[test]
fn the_pilot_section_does_not_reach_add_goto_or_the_origin_route() {
    for url in [
        "https://billing.example/Invoice_1042?view=one",
        "https://billing.example/Invoice_1042#paid",
        "https://billing.example/a%41b",
        "https://billing.example./Invoice_1042",
        "https://intranet/invoice",
        "https://billing.example/a'b",
    ] {
        let add = Call::parse(&argv(&["lease", "request", "--from", "L1", "--add", url]))
            .unwrap_or_else(|err| panic!("--add {url}: {err:?}"));
        assert_eq!(
            add.params,
            json!({"lease":"L1","allow":[{"kind":"exact","url":url}]})
        );
        assert!(add.params.get("ttlSeconds").is_none());
        let goto = Call::parse(&argv(&["--lease", "L1", "goto", url]))
            .unwrap_or_else(|err| panic!("goto {url}: {err:?}"));
        assert_eq!(goto.params["args"]["url"], json!(url));
    }
    let long = format!("https://billing.example/{}", "a".repeat(3000));
    assert!(Call::parse(&argv(&["lease", "request", "--from", "L1", "--add", &long])).is_ok());
    let add = Call::parse(&argv(&[
        "lease",
        "request",
        "--from",
        "L1",
        "--add",
        "https://receipts.example/r/1042",
    ]))
    .unwrap();
    assert_eq!(
        add.wire(),
        r#"{"id":1,"method":"Slicc.leaseRequest","params":{"allow":[{"kind":"exact","url":"https://receipts.example/r/1042"}],"lease":"L1"}}"#
    );
    assert_eq!(
        pending(&add, json!({"request":"R2","lease":"L2"})),
        "Request: R2\nLease: L2\nPending owner review.\n"
    );
    for origin in [
        "https://billing.example",
        "https://intranet",
        "https://127.0.0.1",
        "https://billing.example:8443",
    ] {
        assert_eq!(
            initial(origin, "1h").unwrap().params["allow"],
            json!([{"kind":"origin","url":origin}])
        );
    }
}

#[test]
fn the_dns_name_is_at_most_253_bytes_without_the_port() {
    for (last, accepted) in [(61, true), (62, false), (63, false)] {
        let name = host(last);
        assert_eq!(name.len(), 192 + last);
        for url in [format!("https://{name}/"), format!("https://{name}:8443/x")] {
            let result = initial(&url, "15m");
            if accepted {
                let call = result.unwrap_or_else(|err| panic!("{url}: {err:?}"));
                assert_eq!(call.params["allow"], json!([{"kind":"exact","url":url}]));
            } else {
                let err = result.err().unwrap_or_else(|| panic!("{url} accepted"));
                assert!(matches!(err, Error::Pilot), "{url}: {err:?}");
                assert_eq!(reason(err), "E_UNSUPPORTED");
            }
        }
        let origin = format!("https://{name}");
        assert_eq!(
            initial(&origin, "15m").unwrap().params["allow"],
            json!([{"kind":"origin","url":origin}])
        );
    }
}

#[test]
fn a_wildcard_host_is_a_pilot_exclusion_only_on_the_initial_exact_route() {
    for url in [
        "https://*.example/Invoice_1042",
        "https://*.billing.example/",
        "https://a*.example/x",
        "https://*.vault.sliccy.ai/x",
        "https://*.echo.sliccy.ai/x",
    ] {
        let err = initial(url, "15m")
            .err()
            .unwrap_or_else(|| panic!("{url} accepted"));
        assert!(matches!(err, Error::Pilot), "{url}: {err:?}");
        assert_eq!(reason(err), "E_UNSUPPORTED");
        assert_eq!(
            requests(&["lease", "request", "--allow", url, "--for", "15m"]),
            0
        );
        for args in [
            vec!["lease", "request", "--from", "L1", "--add", url],
            vec!["--lease", "L1", "goto", url],
        ] {
            assert!(
                matches!(Call::parse(&argv(&args)), Err(Error::Arguments)),
                "{args:?}"
            );
        }
    }
    for url in [
        "https://*.example",
        "https://*.EXAMPLE/x",
        "https://*.example:443/x",
        "https://*.sliccy.ai/x",
        "https://s*.sliccy.ai/x",
        "https://*.vault.sliccy.ai",
    ] {
        assert!(
            matches!(initial(url, "15m"), Err(Error::Arguments)),
            "{url}"
        );
        assert_eq!(
            requests(&["lease", "request", "--allow", url, "--for", "15m"]),
            0
        );
    }
    assert_eq!(
        requests(&[
            "lease",
            "request",
            "--allow",
            "https://h.example/x",
            "--for",
            "15m"
        ]),
        1
    );
}

#[test]
fn an_unsupported_reply_to_an_exact_request_ends_after_one_request() {
    let call = initial("https://billing.example/Invoice_1042", "15m").unwrap();
    let mut sent = Vec::new();
    let result = call.run_with(&mut |wire, _| {
        sent.push(wire.to_string());
        Ok(if sent.len() == 1 {
            br#"{"id":1,"error":{"code":-32000,"message":"PRIVATE","data":{"reason":"E_UNSUPPORTED"}}}"#.to_vec()
        } else {
            json!({"id":1,"result":reply()}).to_string().into_bytes()
        })
    });
    let err = result.err().expect("an E_UNSUPPORTED reply is a refusal");
    assert!(matches!(err, Error::Unsupported), "{err:?}");
    let output = err.output(None, false);
    assert_eq!(output.stdout, "");
    assert!(!output.stderr.contains("PRIVATE"));
    assert_eq!(reason(err), "E_UNSUPPORTED");
    assert_eq!(
        sent,
        [
            r#"{"id":1,"method":"Slicc.leaseRequest","params":{"allow":[{"kind":"exact","url":"https://billing.example/Invoice_1042"}],"ttlSeconds":900}}"#
        ]
    );
}

#[test]
fn the_printed_scope_and_duration_follow_the_typed_rule_after_parsing() {
    let mut call = initial("https://h.example/foo", "15m").unwrap();
    call.params["allow"][0]["url"] = json!("https://h.example/typed");
    call.params["ttlSeconds"] = json!(3600);
    assert_eq!(
        pending(&call, reply()),
        format!("Request: R1\nLease: L1\nPending owner review.\nScope: exact document, https://h.example/typed\nThis client does not verify which document is read.\nCopy this line into the owner's terminal to review, not grant:\nslicc lease review --to jkt:{JKT} --allow 'https://h.example/typed' --for 1h\n")
    );
    let mut origin = initial("https://h.example", "15m").unwrap();
    origin.params["allow"][0]["url"] = json!("https://typed.example");
    assert!(pending(&origin, reply()).ends_with(&format!(
        "slicc lease review --to jkt:{JKT} --allow https://typed.example --for 15m\n"
    )));
}

#[test]
fn a_labels_are_decoded_and_reencoded_and_other_labels_are_ldh() {
    for name in [
        "xn--bcher-kva",
        "xn--tda",
        "xn--zca",
        "xn--ls8h",
        "ab--cd",
        "0xname",
        "a",
    ] {
        assert!(label(name), "{name}");
    }
    for name in [
        "xn--a",
        "xn--zzzz",
        "xn---tda",
        "xn--wca",
        "xn--u-ccb",
        "xn--1ug",
        "xn--ascii-",
        "xn--",
        "-ab",
        "ab-",
        "a_b",
        "Ab",
        "a*",
        "",
    ] {
        assert!(!label(name), "{name}");
    }
    assert!(label(&"a".repeat(63)));
    assert!(!label(&"a".repeat(64)));
}
