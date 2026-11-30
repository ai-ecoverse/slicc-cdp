use super::*;

fn filters(flags: &[&str]) -> FilterSet {
    FilterSet::parse(&parsed(
        &[["har-start", "traffic.har"].as_slice(), flags].concat(),
    ))
    .unwrap()
}

#[test]
fn single_include_and_both_command_spellings() {
    for args in [
        vec!["har-start", "traffic.har", "--filter", "**/api/*"],
        vec!["har-start", "traffic.har", "--url-filter", "**/api/*"],
        vec!["record", "--filter=**/api/*"],
    ] {
        let set = FilterSet::parse(&parsed(&args)).unwrap();
        assert!(set.matches("https://example.test/api/foo"));
        assert!(!set.matches("https://example.test/api/foo/bar"));
    }
    let alias = filters(&["--url-filter=!literal"]);
    assert!(alias.matches("!literal"));
    assert!(!alias.matches("literal"));
    assert!(!alias.matches("https://example.test/"));
}

#[test]
fn repeatable_union_minus_excludes() {
    for invocation in starts(&[
        "--filter=**/api/**",
        "--filter=**/img/**",
        "--filter=!**/private/**",
    ]) {
        let set = FilterSet::parse(&invocation).unwrap();
        for (path, keep) in [
            ("api/foo", true),
            ("img/foo", true),
            ("api/private/foo", false),
            ("other", false),
        ] {
            assert_eq!(set.matches(&format!("https://example.test/{path}")), keep);
        }
    }
    let set = filters(&["--filter=!**/private/**"]);
    assert!(set.matches("https://example.test/other"));
    assert!(!set.matches("https://example.test/private/foo"));
}

#[test]
fn escaped_bang_is_a_literal_include() {
    let set = filters(&[r"--filter=\!api*"]);
    assert!(set.matches("!api-data"));
    assert!(!set.matches("api-data"));
    assert!(!set.matches("other"));
}

#[test]
fn bare_origin_is_a_tuple_not_a_prefix_or_path_glob() {
    for (flag, include) in [
        ("--filter=HTTPS://A.Example:443", true),
        ("--filter=!HTTPS://A.Example:443", false),
    ] {
        let set = filters(&[flag]);
        for url in ["https://a.example/path?a#b", "HTTPS://A.EXAMPLE:443/"] {
            assert_eq!(set.matches(url), include);
        }
        for url in [
            "https://a.example.evil/path",
            "http://a.example/path",
            "https://a.example:444/path",
        ] {
            assert_ne!(set.matches(url), include);
        }
    }
    for suffix in ["/", "/path", "?query", "#fragment"] {
        let url = format!("https://a.example{suffix}");
        let set = filters(&[&format!("--filter={url}")]);
        assert!(set.matches(&url));
        assert!(!set.matches("https://a.example/other"));
    }
    assert!(filters(&["--filter=https://*.example"]).matches("https://a.example"));
}

#[test]
fn empty_port_and_absent_port_match_the_default_port_origin() {
    for (scheme, port) in [("http", 80), ("https", 443)] {
        let origin = format!("{scheme}://example.test");
        for pattern in [&origin, &format!("{origin}:")] {
            for (prefix, keep) in [("", true), ("!", false)] {
                let set = filters(&[&format!("--filter={prefix}{pattern}")]);
                assert_eq!(set.matches(&format!("{origin}/path")), keep);
                assert_eq!(set.matches(&format!("{origin}:{port}/path")), keep);
                assert_ne!(set.matches(&format!("{origin}:8080/path")), keep);
            }
        }
    }
}

#[test]
fn precheck_refuses_every_pattern_not_just_the_last() {
    for invalid in ["", "!", "{", "!{", "!https://x;", "!function", "!a=>b"] {
        for command in ["har-start", "record"] {
            let mut args = vec![command.to_string()];
            if command == "har-start" {
                args.push("traffic.har".into());
            }
            args.extend([format!("--filter={invalid}"), "--filter=**".into()]);
            let invocation = crate::args::parse(&args).unwrap();
            assert!(precheck(&invocation)
                .unwrap()
                .contains("URL glob, not arbitrary JavaScript"));
        }
    }
}

#[test]
fn refuses_excess_patterns_and_invalid_or_excess_headers() {
    let over_pattern = format!("--filter=!{}", "ü".repeat(512));
    let over_name = format!("--filter-header={}", "x".repeat(257));
    let mut mixed = vec!["--filter=!x"; 64];
    mixed.push("--url-filter=x");
    for (flags, reason) in [
        (mixed, "64 URL patterns"),
        (vec![over_pattern.as_str()], "1,024 bytes"),
        (
            vec!["--filter-header=bad:name", "--filter-header=ok"],
            "HTTP token",
        ),
        (vec!["--filter-header="], "HTTP token"),
        (vec![over_name.as_str()], "256 bytes"),
        (vec!["--filter-header=x"; 65], "64 header names"),
    ] {
        let args = [vec!["har-start", "traffic.har"], flags].concat();
        let invocation =
            crate::args::parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
        assert!(precheck(&invocation).unwrap().contains(reason));
    }
}

#[test]
fn filter_examples_and_limits_in_help_and_readme() {
    let readme = include_str!("../../../../README.md");
    for command in ["record", "har-start"] {
        let help = crate::help::command_help(crate::spec::lookup(command).unwrap());
        for needle in [
            "What a recording contains and how to filter",
            "--filter '!**/analytics/**'",
            "--filter 'https://api.example.test/**'",
            "--filter '!https://tracker.example'",
            "--filter-header x-api-key",
            "alias for an include pattern",
            "64 URL patterns",
            "1,024 bytes",
            "including a leading",
            "256 bytes",
            "literal semicolon",
            r"\!",
        ] {
            assert!(readme.contains(needle), "README: {needle}");
            assert!(help.contains(needle), "{command}: {needle}");
        }
    }
    assert!(readme.contains("previous hop's Location header and redirectURL"));
}

#[test]
fn inclusive_byte_and_count_boundaries() {
    let pattern = format!("--filter=!{}", "x".repeat(1023));
    let header = format!("--filter-header={}", "X".repeat(256));
    let mut flags = vec![pattern.as_str(); 63];
    flags.push("--url-filter=**");
    flags.extend([header.as_str(); 64]);
    filters(&flags);
}

fn feed(holder: &mut Holder, cdp: &mut Cdp, peer: &Rc<RefCell<Peer>>, events: &[Value]) {
    queue(peer, events);
    for _ in events {
        assert!(cdp.pump(Instant::now() + Duration::from_secs(1)).unwrap());
    }
    assert_eq!(holder.absorb(cdp), Ok(false));
}

#[test]
fn admission_precedes_pending_and_body_reads() {
    for flags in [
        vec!["--filter=**/keep"],
        vec!["--filter=!**/drop"],
        vec!["--filter=**/api/**", "--filter=!**/drop"],
    ] {
        let root = scratch("filter-admission");
        let (mut cdp, peer) = capped_client(Vec::new());
        let mut holder = holding(&root.0, &cdp, true);
        holder.filter = filters(&flags);
        for (id, keep) in [("drop", false), ("keep", true)] {
            let events = exchange(id);
            feed(&mut holder, &mut cdp, &peer, &events[..1]);
            let pending = holder.pending.contains_key(id);
            feed(&mut holder, &mut cdp, &peer, &events[1..]);
            assert_eq!(
                peer.borrow()
                    .commands
                    .iter()
                    .any(|c| c["method"] == BODY_READS[0] && c["params"]["requestId"] == id),
                keep
            );
            assert_eq!(pending, keep);
            assert_eq!(holder.entries.len(), usize::from(keep));
        }
    }
}

#[test]
fn excluded_ids_still_reach_the_cap() {
    let root = scratch("filter-cap");
    let (mut cdp, peer) = capped_client(Vec::new());
    let mut holder = holding(&root.0, &cdp, true);
    holder.filter = filters(&["--filter=!**"]);
    cdp.limit_requests(2);
    for id in ["first", "second"] {
        feed(&mut holder, &mut cdp, &peer, &exchange(id)[..1]);
        assert!(holder.pending.is_empty());
        assert_eq!(cdp.request_limit_reached(), id == "second");
    }
}

#[test]
fn redirects_skip_only_the_excluded_middle_hop() {
    let root = scratch("filter-redirect");
    let (mut cdp, peer) = capped_client(Vec::new());
    let mut holder = holding(&root.0, &cdp, true);
    holder.filter = filters(&["--filter=!**/middle"]);
    let mut previous: Option<Value> = None;
    for hop in ["first", "middle", "last"] {
        let mut events = exchange("chain");
        let url = format!("https://example.test/{hop}");
        events[0]["params"]["request"]["url"] = json!(url);
        if let Some(mut redirect) = previous.take() {
            redirect["headers"]["Location"] = json!(url);
            events[0]["params"]["redirectResponse"] = redirect;
        }
        feed(&mut holder, &mut cdp, &peer, &events[..1]);
        assert_eq!(holder.pending.contains_key("chain"), hop != "middle");
        events[1]["params"]["response"]["url"] = json!(url);
        if hop == "last" {
            feed(&mut holder, &mut cdp, &peer, &events[1..]);
        } else {
            events[1]["params"]["response"]["status"] = json!(302);
            previous = Some(events[1]["params"]["response"].take());
        }
    }
    holder.checkpoint(&cdp).unwrap();
    let archive = read(&holder.path).unwrap();
    let entries = archive["log"]["entries"].as_array().unwrap();
    let middle = "https://example.test/middle";
    assert_eq!(
        entries[0]["response"]["headers"],
        json!([{"name":"Location","value":middle}])
    );
    assert_eq!(entries[0]["response"]["redirectURL"], middle);
    assert_eq!(
        entries
            .iter()
            .map(|e| text(&e["request"], "url"))
            .collect::<Vec<_>>(),
        ["https://example.test/first", "https://example.test/last"]
    );
}

#[test]
fn checkpoint_removes_named_headers_after_credential_checks() {
    let root = scratch("filter-headers");
    let (mut cdp, peer) = capped_client(Vec::new());
    let mut holder = holding(&root.0, &cdp, false);
    holder.filter = filters(&["--filter-header=x-Hide", "--filter-header=host"]);
    for id in ["keep", "omit"] {
        let mut events = exchange(id);
        events[0]["params"]["request"]["headers"] =
            json!({"X-Hide":"1","x-keep":"2","Authorization":"3"});
        events[1]["params"]["response"]["headers"] = json!({"x-hide":"4","X-Keep":"5","Set-Cookie":"6","Host":if id == "omit" {"ims-na1.adobelogin.com"} else {"example.test"}});
        feed(&mut holder, &mut cdp, &peer, &events);
    }
    holder.checkpoint(&cdp).unwrap();
    assert_eq!(holder.persisted, 1);
    let entry = &read(&holder.path).unwrap()["log"]["entries"][0];
    assert_eq!(
        entry["request"]["headers"],
        json!([{"name":"x-keep","value":"2"}])
    );
    assert_eq!(
        entry["response"]["headers"],
        json!([{"name":"X-Keep","value":"5"}])
    );
}
