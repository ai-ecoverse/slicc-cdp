#[test]
fn browser_close_eligibility_is_the_same_for_existing_and_client_created_tabs() {
    let ordinary = "https://example.test/page";
    let protected = "https://seven.sliccy.ai/doc";
    let vault = "https://vault.sliccy.ai/";
    let mut differences = Vec::new();
    for created in [false, true] {
        for (case, url, mode, allow) in [
            ("ordinary", ordinary, ProbeMode::Ok, true),
            ("blank", "about:blank", ProbeMode::Ok, true),
            ("protected", protected, ProbeMode::Ok, true),
            ("Seven UI", "https://seven.sliccy.ai/os/app", ProbeMode::Ok, false),
            ("vault", vault, ProbeMode::Ok, false),
            ("ordinary error", ordinary, ProbeMode::Error, true),
            ("ordinary timeout", ordinary, ProbeMode::Timeout, true),
            ("protected error", protected, ProbeMode::Error, false),
            ("protected timeout", protected, ProbeMode::Timeout, false),
            ("crashed", ordinary, ProbeMode::Ok, false),
            ("kept URL latch", ordinary, ProbeMode::Timeout, false),
        ] {
            let (mut cdp, wire, info, frame, _, frame_mode, _, _, _, _) = close_probe_route("about:blank", true);
            if created {
                assert_eq!(
                    cdp.call("Target.createTarget", json!({"url":"about:blank"}), None)
                        .unwrap()["targetId"],
                    "T"
                );
            }
            info.borrow_mut()["url"] = json!(url);
            *frame.borrow_mut() = json!({"id":"F","url":url,"loaderId":"CURRENT","securityOrigin":origin_of(url)});
            if case == "kept URL latch" {
                let mut kept = info.borrow().clone();
                kept["url"] = json!(vault);
                cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":kept}}));
            }
            cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":info.borrow().clone()}}));
            if case == "crashed" {
                cdp.crashed_targets.insert("T".into());
            }
            if case == "kept URL latch" {
                assert!(cdp.kept_url_latch.contains("T"));
            }
            *frame_mode.borrow_mut() = mode;
            let at = wire.borrow().len();
            let result = cdp.call("Target.closeTarget", json!({"targetId":"T"}), None);
            let wire = wire.borrow();
            let sent = &wire[at..];
            let closes = sent
                .iter()
                .filter(|c| c["method"] == "Target.closeTarget")
                .collect::<Vec<_>>();
            assert!(closes
                .iter()
                .all(|c| c["params"] == json!({"targetId":"T"}) && c.get("sessionId").is_none()));
            if !matches!(mode, ProbeMode::Ok) {
                let reads = sent.iter().filter(|c| c["method"] == "Page.getFrameTree").count();
                assert!(
                    reads >= if allow { 3 } else { 1 },
                    "{case}, created={created}: {reads} root reads"
                );
            }
            let reply_matches = if allow {
                result == Ok(json!({"success":true}))
            } else {
                result.is_err()
            };
            if closes.len() != usize::from(allow) || !reply_matches {
                differences.push((case, created, closes.len(), result));
            }
        }
    }
    assert!(differences.is_empty(), "{differences:#?}");
}
