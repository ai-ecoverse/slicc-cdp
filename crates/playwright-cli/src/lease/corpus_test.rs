use super::{Call, Error};
use serde_json::{json, Value};

const CORPUS: &[u8] = include_bytes!("../../../../test/integration/lease-scope-v1.candidate.json");
const SOURCE: &str = "1c98de71a01b0ad4cdf597c43e95b69e240bde9c";
const DIGEST: &str = "0fbec3e0add0af611c196a0ab5cb8918a933db243d7724cfe9df441889e01246";
const LENGTH: usize = 151818;

fn sha256(data: &[u8]) -> String {
    cdp_client::hash::sha256_hex(data)
}

fn corpus() -> Value {
    assert_eq!(
        sha256(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(SOURCE.len(), 40);
    assert_eq!(CORPUS.len(), LENGTH);
    assert_eq!(sha256(CORPUS), DIGEST);
    serde_json::from_slice(CORPUS).expect("candidate corpus is JSON")
}

fn argv(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| arg.to_string()).collect()
}

fn initial(url: &str) -> Result<Call, Error> {
    Call::parse(&argv(&["lease", "request", "--allow", url, "--for", "15m"]))
}

fn variant(result: &Result<Call, Error>) -> String {
    match result {
        Ok(call) => format!("Ok({})", call.params["allow"][0]["kind"]),
        Err(err) => format!("{err:?}"),
    }
}

const ARGUMENT: &[&str] = &[
    "bad-pct-2",
    "bad-pct-G1",
    "invalid-alabel-appears-ascii",
    "hex-ipv4-short",
    "uppercase-host-rule",
    "uppercase-scheme-rule",
    "explicit-default-port-rule",
    "unicode-idn-rule",
    "decimal-ipv4",
    "octal-ipv4",
    "hex-ipv4",
    "underscore-host",
    "http-rule",
    "wss-rule",
    "data-rule",
    "blob-rule",
    "javascript-rule",
    "file-rule",
    "userinfo-rule",
    "empty-userinfo-rule",
    "userinfo-pass-rule",
    "raw-backslash-rule",
    "raw-ctl-rule",
    "raw-tab-rule",
    "dot-segment-rule",
    "dotdot-segment-rule",
    "encoded-dotdot-rule",
    "malformed-percent-rule",
    "raw-char-space",
    "raw-char-percent",
    "raw-char-double-quote",
    "raw-char-backtick",
    "raw-char-lt",
    "raw-char-gt",
    "raw-char-lbrace",
    "raw-char-rbrace",
    "raw-char-caret",
    "raw-char-backslash",
];

const GOTO_ARGUMENT: &[&str] = &[
    "pct20-vs-space",
    "uppercase-host-goto",
    "uppercase-scheme-goto",
    "explicit-default-port-goto",
    "unicode-idn-goto",
    "http-goto",
    "wss-goto",
    "data-goto",
    "blob-goto",
    "javascript-goto",
    "file-goto",
    "userinfo-goto",
    "empty-userinfo-goto",
    "userinfo-pass-goto",
    "raw-backslash-goto",
    "raw-ctl-goto",
    "raw-tab-goto",
    "dot-segment-goto",
    "dotdot-segment-goto",
    "encoded-dotdot-goto",
    "malformed-percent-goto",
    "wildcard-authority-goto",
    "wildcard-authority-rule",
];

fn goto(url: &str) -> Result<Call, Error> {
    Call::parse(&argv(&["--lease", "L1", "goto", url]))
}

#[test]
fn the_vendored_candidate_bytes_are_checked_before_parsing() {
    let corpus = corpus();
    assert_eq!(corpus["exactInitialPilotCandidate"]["status"], "candidate");
    assert_eq!(
        corpus["exactInitialPilotCandidate"]["unsupportedLiteral"]["message"],
        "URL not supported in this pilot"
    );
    assert_eq!(
        corpus["exactInitialPilotCases"].as_array().unwrap().len(),
        215
    );
    assert_eq!(corpus["grantEchoCases"].as_array().unwrap().len(), 16);
    assert_eq!(
        corpus["exactInitialPilotReviewCases"]
            .as_array()
            .unwrap()
            .len(),
        8
    );
}

#[test]
fn candidate_pilot_rule_columns_against_the_initial_request() {
    let corpus = corpus();
    let cases = corpus["exactInitialPilotCases"].as_array().unwrap();
    let mut accepted = Vec::new();
    let mut denied = Vec::new();
    let mut routed = Vec::new();
    let mut other = Vec::new();
    let mut gotos = Vec::new();
    for row in cases {
        let id = row["id"].as_str().unwrap();
        let first_time = row["initial"].as_bool().unwrap();
        let pilot = row["contexts"]["pilot"]["ruleAccepted"].as_bool().unwrap();
        let allow = row["allow"].as_array().unwrap();
        let url = match (first_time, allow.as_slice()) {
            (true, [rule]) if rule["kind"] == "exact" => rule["url"].as_str().unwrap(),
            _ => {
                other.push(id);
                continue;
            }
        };
        let result = initial(url);
        for _ in 0..2 {
            assert_eq!(variant(&initial(url)), variant(&result), "{id}");
        }
        let candidate = row["url"].as_str().unwrap();
        match goto(candidate) {
            Ok(call) => {
                assert!(
                    !ARGUMENT.contains(&id)
                        && !GOTO_ARGUMENT.contains(&id)
                        && id != "protected-host",
                    "{id}: goto {candidate:?} accepted"
                );
                assert_eq!(
                    call.params,
                    json!({"lease":"L1","op":"goto","args":{"url":candidate}}),
                    "{id}"
                );
                gotos.push(id);
            }
            Err(err) => {
                let expected = if id == "protected-host" {
                    "Protected"
                } else if ARGUMENT.contains(&id) || GOTO_ARGUMENT.contains(&id) {
                    "Arguments"
                } else {
                    panic!("{id}: goto {candidate:?} refused {err:?}")
                };
                assert_eq!(format!("{err:?}"), expected, "{id}: goto {candidate:?}");
            }
        }
        println!(
            "CANDIDATE-ROW id={id} pilotRuleAccepted={pilot} client={}",
            variant(&result)
        );
        match (pilot, result) {
            (true, Ok(call)) => {
                assert_eq!(
                    call.params,
                    json!({"allow":[{"kind":"exact","url":url}],"ttlSeconds":900}),
                    "{id}"
                );
                accepted.push(id);
            }
            (true, Err(err)) => panic!("{id}: pilot row refused {err:?}"),
            (false, Ok(call)) => {
                assert_eq!(
                    call.params["allow"],
                    json!([{"kind":"origin","url":url}]),
                    "{id}: a pilot-denied literal was sent as an exact rule"
                );
                routed.push(id);
            }
            (false, Err(err)) => {
                let expected = if id == "protected-host" {
                    "Protected"
                } else if ARGUMENT.contains(&id) {
                    "Arguments"
                } else {
                    "Pilot"
                };
                assert_eq!(format!("{err:?}"), expected, "{id}");
                denied.push(id);
            }
        }
    }
    println!(
        "CANDIDATE-ACCEPTED {} {}",
        accepted.len(),
        accepted.join(" ")
    );
    println!("CANDIDATE-DENIED {} {}", denied.len(), denied.join(" "));
    println!("CANDIDATE-ROUTED-ORIGIN {}", routed.join(" "));
    println!("CANDIDATE-OTHER {}", other.join(" "));
    println!("CANDIDATE-GOTO-ACCEPTED {}", gotos.len());
    assert_eq!(routed, ["exact-bare-wire"]);
    assert_eq!(
        other,
        [
            "legacy-origin",
            "origin-with-slash",
            "multiple-exact",
            "mixed-invalid",
            "prefix",
            "parent-expansion"
        ]
    );
    assert_eq!(
        accepted.len() + denied.len() + routed.len() + other.len(),
        215
    );
    for id in ARGUMENT {
        assert!(denied.contains(id), "{id}");
    }
    assert_eq!(
        (accepted.len(), denied.len(), gotos.len()),
        (51, 157, 209 - ARGUMENT.len() - GOTO_ARGUMENT.len() - 1)
    );
    for id in GOTO_ARGUMENT {
        assert!(!ARGUMENT.contains(id), "{id}");
        assert!(
            cases
                .iter()
                .any(|row| row["id"] == *id && row["initial"] == true),
            "{id}"
        );
    }
}

#[test]
fn candidate_rows_outside_the_single_initial_exact_shape() {
    let corpus = corpus();
    let row = |id: &str| {
        corpus["exactInitialPilotCases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap_or_else(|| panic!("{id}"))
            .clone()
    };
    let url = |id: &str, n: usize| row(id)["allow"][n]["url"].as_str().unwrap().to_string();
    assert_eq!(
        initial(&url("legacy-origin", 0)).unwrap().params["allow"],
        json!([{"kind":"origin","url":"https://billing.example"}])
    );
    assert_eq!(
        initial(&url("origin-with-slash", 0)).unwrap().params["allow"],
        json!([{"kind":"exact","url":"https://billing.example/"}])
    );
    for id in ["multiple-exact", "mixed-invalid"] {
        let args = [
            "lease",
            "request",
            "--allow",
            &url(id, 0),
            "--allow",
            &url(id, 1),
            "--for",
            "15m",
        ];
        assert!(
            matches!(Call::parse(&argv(&args)), Err(Error::Arguments)),
            "{id}"
        );
    }
    assert_eq!(row("prefix")["allow"][0]["kind"], "path-prefix");
    assert!(matches!(
        initial(&format!("{}/**", url("prefix", 0))),
        Err(Error::Pilot)
    ));
    let parent = url("parent-expansion", 0);
    assert_eq!(row("parent-expansion")["initial"], false);
    assert_eq!(
        Call::parse(&argv(&[
            "lease", "request", "--from", "L1", "--add", &parent
        ]))
        .unwrap()
        .params,
        json!({"lease":"L1","allow":[{"kind":"exact","url":parent}]})
    );
}

#[test]
fn candidate_invalid_rules_hold_one_sign_in_origin_that_is_now_ordinary() {
    let corpus = corpus();
    let rules = corpus["invalidRules"].as_array().unwrap();
    let urls: Vec<&str> = rules.iter().map(|rule| rule["url"].as_str().unwrap()).collect();
    let sign_in: Vec<&str> = urls.iter().copied().filter(|url| url.contains("adobelogin")).collect();
    assert_eq!(sign_in, ["https://ims-na1.adobelogin.com"], "the only candidate row the sign-in list used to refuse");
    let protected: Vec<&str> = urls.iter().copied().filter(|url| matches!(initial(url), Err(Error::Protected))).collect();
    assert_eq!(protected, ["https://vault.sliccy.ai"], "invalidRules the client refuses as protected");
    assert_eq!(variant(&initial("https://ims-na1.adobelogin.com")), variant(&initial("https://billing.example")));
}
