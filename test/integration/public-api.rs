use cdp_client::connect::Start;
use cdp_client::resolve::{self, Choice, Rule};
use cdp_client::sanitize;

#[test]
fn redact_query_string_is_public_and_keeps_the_2_12_behaviour() {
    let redact: fn(&str) -> String = sanitize::redact_query_string;
    assert_eq!(
        redact("id_token=eyJ&state=x"),
        "id_token=\u{2026}&state=\u{2026}"
    );
    assert_eq!(redact("flag&a=&b=c=d"), "\u{2026}&a=\u{2026}&b=\u{2026}");
    assert_eq!(redact(""), "\u{2026}");
}

#[test]
fn describe_and_announce_keep_the_one_argument_shape_of_2_13() {
    let describe: fn(&Choice) -> String = resolve::describe;
    let announce: fn(&Choice) -> Option<String> = resolve::announce;
    let choice = Choice {
        start: Start::Direct("ws://u:p@127.0.0.1:9333/devtools/browser/b?token=s#f".to_string()),
        rule: Rule::Flag,
    };
    let redacted = sanitize::redact_url(resolve::endpoint(&choice.start));
    assert_eq!(
        redacted,
        "ws://\u{2026}:\u{2026}@127.0.0.1:9333/devtools/browser/b?token=\u{2026}#\u{2026}"
    );
    assert_eq!(describe(&choice), format!("* CDP {redacted} (via --cdp)\n"));
    assert_eq!(announce(&choice), Some(describe(&choice)));
    assert_eq!(
        format!(
            "* CDP {} (via {})\n",
            resolve::endpoint(&choice.start),
            choice.rule.label()
        ),
        "* CDP ws://u:p@127.0.0.1:9333/devtools/browser/b?token=s#f (via --cdp)\n"
    );
}
