pub fn display_url(raw: &str) -> String {
    terminal(&url(raw))
}

pub fn browser_message(s: &str) -> String {
    terminal(&cdp_client::sanitize::redact_urls_in_text(s))
}

pub fn url(raw: &str) -> String {
    cdp_client::sanitize::redact_credentials(raw)
}

pub fn href(raw: &str) -> String {
    if !cdp_client::sanitize::is_absolute_url(raw) {
        return raw.to_string();
    }
    url(raw)
}

pub fn terminal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\n' | '\t' => out.push(ch),
            '\x07' => out.push_str("\\x07"),
            '\r' => out.push_str("\\r"),
            '\x1b' => out.push_str("\\x1b"),
            '\x7f' => out.push_str("\\x7f"),
            c if c.is_control() && (c as u32) < 0x20 => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c if (0x80..=0x9f).contains(&(c as u32)) => {
                out.push_str(&format!("\\u{{{:x}}}", c as u32));
            }
            _ => out.push(ch),
        }
    }
    out
}

pub fn notice(text: &str) {
    eprint!("{}", cdp_client::url_params::apply(text));
}

pub fn json_c1(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let cp = ch as u32;
        if cp == 0x7f || (0x80..=0x9f).contains(&cp) {
            out.push_str(&format!("\\u{:04x}", cp));
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTICE_CHILD: &str = "SLICC_NOTICE_CHILD";

    #[test]
    fn a_holder_notice_prints_listed_values_as_redacted() {
        if std::env::var_os(NOTICE_CHILD).is_some() {
            notice("har-start: https://h/cb?code=abc&state=s\n");
            cdp_client::url_params::install(vec!["code".into()]);
            notice("har-start: https://h/cb?code=abc&state=s#code=t\n");
            return;
        }
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "sanitize::tests::a_holder_notice_prints_listed_values_as_redacted", "--nocapture", "--test-threads=1"])
            .env(NOTICE_CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&child.stdout);
        let stderr = String::from_utf8_lossy(&child.stderr);
        assert!(child.status.success(), "{stdout}{stderr}");
        assert!(stdout.contains("test result: ok. 1 passed;"), "{stdout}");
        assert_eq!(stderr, "har-start: https://h/cb?code=abc&state=s\nhar-start: https://h/cb?code=<redacted>&state=s#code=<redacted>\n");
    }

    #[test]
    fn holders_write_stderr_only_through_the_list() {
        let direct = |source: &'static str| -> Vec<&'static str> {
            source
                .lines()
                .map(str::trim)
                .filter(|line| ["eprint!(", "eprintln!(", "io::stderr()", "stderr.write"].iter().any(|write| line.contains(write)))
                .collect()
        };
        assert_eq!(
            direct(include_str!("har.rs")),
            ["let _ = stderr.write_all(cdp_client::url_params::apply(notice).as_bytes()).and_then(|_| stderr.flush());", "&mut io::stderr(),"]
        );
        assert_eq!(direct(include_str!("agent_discover.rs")), ["eprint!(\"{}\", cdp_client::resolve::describe(&choice));"]);
        for source in [include_str!("eval_attach.rs"), include_str!("recording.rs"), include_str!("dialog_holder.rs")] {
            assert_eq!(direct(source), Vec::<&str>::new());
        }
    }

    #[test]
    fn preserves_plain_text() {
        assert_eq!(terminal("hello world"), "hello world");
    }

    #[test]
    fn preserves_newline_and_tab() {
        assert_eq!(terminal("a\tb\nc"), "a\tb\nc");
    }

    #[test]
    fn escapes_esc() {
        assert_eq!(terminal("\x1b[2J"), "\\x1b[2J");
    }

    #[test]
    fn escapes_bel() {
        assert_eq!(terminal("\x07"), "\\x07");
    }

    #[test]
    fn escapes_cr() {
        assert_eq!(terminal("\r"), "\\r");
    }

    #[test]
    fn escapes_del() {
        assert_eq!(terminal("\x7f"), "\\x7f");
    }

    #[test]
    fn escapes_null() {
        assert_eq!(terminal("\x00"), "\\x00");
    }

    #[test]
    fn escapes_c1_range() {
        assert_eq!(terminal("\u{0080}"), "\\u{80}");
        assert_eq!(terminal("\u{009f}"), "\\u{9f}");
    }

    #[test]
    fn does_not_escape_u00a0() {
        assert_eq!(terminal("\u{00a0}"), "\u{00a0}");
    }

    #[test]
    fn mixed_terminal_injection() {
        let input = "\x1b]0;pwned\x07\x1b[2J\x1b[Hfake prompt";
        let output = terminal(input);
        assert!(!output.contains('\x1b'));
        assert!(!output.contains('\x07'));
        assert!(output.contains("\\x1b"));
        assert!(output.contains("\\x07"));
    }

    #[test]
    fn escapes_set_title_sequence() {
        let input = "\x1b]2;evil title\x07";
        let output = terminal(input);
        assert_eq!(output, "\\x1b]2;evil title\\x07");
    }

    #[test]
    fn escapes_cursor_movement() {
        let input = "\x1b[A\x1b[K";
        let output = terminal(input);
        assert_eq!(output, "\\x1b[A\\x1b[K");
    }

    #[test]
    fn href_keeps_queries_and_fragments_and_hides_only_credentials() {
        assert_eq!(href("/a?x=1&flag#top"), "/a?x=1&flag#top");
        assert_eq!(href("/a?#"), "/a?#");
        assert_eq!(href("#"), "#");
        assert_eq!(href("plain"), "plain");
        assert_eq!(href("https://h/p?q=1#f"), "https://h/p?q=1#f");
        assert_eq!(href("https://u:PW@h/p?q=1"), "https://\u{2026}:\u{2026}@h/p?q=1");
    }

    #[test]
    fn url_shows_query_values() {
        let shown = url("http://localhost:8080/callback?code=abc123&session_state=s1");
        assert_eq!(shown, "http://localhost:8080/callback?code=abc123&session_state=s1");
    }

    #[test]
    fn url_shows_fragment() {
        assert_eq!(url("http://example.com/app#/inbox?filter=unread"), "http://example.com/app#/inbox?filter=unread");
    }

    #[test]
    fn url_redacts_userinfo() {
        let redacted = url("http://user:pass@example.com/");
        assert!(!redacted.contains("user"));
        assert!(!redacted.contains("pass"));
    }

    #[test]
    fn url_preserves_no_query() {
        assert_eq!(
            url("https://example.com/path"),
            "https://example.com/path"
        );
    }

    #[test]
    fn url_preserves_data_urls() {
        assert_eq!(
            url("data:text/html,<h1>hi</h1>"),
            "data:text/html,<h1>hi</h1>"
        );
    }

    #[test]
    fn url_preserves_blob_urls_without_query() {
        assert_eq!(
            url("blob:https://example.com/abc"),
            "blob:https://example.com/abc"
        );
    }

    #[test]
    fn url_returns_invalid_as_is() {
        assert_eq!(url("not a url"), "not a url");
    }

    #[test]
    fn display_url_shows_the_query_by_default() {
        let output = display_url("http://127.0.0.1/auth?audience=a1&client_id=c1");
        assert_eq!(output, "http://127.0.0.1/auth?audience=a1&client_id=c1");
    }

    #[test]
    fn display_url_hides_credentials() {
        let output = display_url("http://u:PW@127.0.0.1/x?token=T");
        assert!(!output.contains("PW"), "{output}");
        assert!(output.contains("token=T"), "{output}");
    }

    #[test]
    fn display_url_also_escapes_terminal() {
        let output = display_url("http://example.com/\x1b[2J?x=1");
        assert!(!output.contains('\x1b'));
        assert!(output.contains("\\x1b"));
    }

    #[test]
    fn json_c1_escapes_del() {
        assert_eq!(json_c1("a\x7fb"), "a\\u007fb");
    }

    #[test]
    fn json_c1_escapes_csi() {
        assert_eq!(json_c1("a\u{009b}b"), "a\\u009bb");
    }

    #[test]
    fn json_c1_preserves_normal_text() {
        assert_eq!(json_c1("hello world"), "hello world");
    }

    #[test]
    fn json_c1_roundtrips_through_serde() {
        let input = "hello\x7fworld\u{0080}end";
        let serialized = serde_json::to_string(input).unwrap();
        let safe = json_c1(&serialized);
        let parsed: String = serde_json::from_str(&safe).unwrap();
        assert_eq!(parsed, input);
    }

    #[test]
    fn browser_message_redacts_userinfo() {
        let input = "TypeError: Failed to fetch https://u:PW@host.com/x";
        let result = browser_message(input);
        assert!(!result.contains("PW"), "{result}");
        assert!(result.contains("host.com/x"), "{result}");
    }

    #[test]
    fn browser_message_escapes_terminal() {
        let input = "Error: \x1b[2J https://u:PW@h.com/x";
        let result = browser_message(input);
        assert!(!result.contains('\x1b'), "{result}");
        assert!(!result.contains("PW"), "{result}");
    }

    #[test]
    fn browser_message_shows_query_values() {
        let result = browser_message("http://localhost:8080/callback?code=abc123&session_state=s1");
        assert_eq!(result, "http://localhost:8080/callback?code=abc123&session_state=s1");
    }

    #[test]
    fn browser_message_no_urls() {
        assert_eq!(browser_message("plain text"), "plain text");
    }
}
