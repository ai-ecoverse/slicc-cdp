fn revision_frame(id: &str, parent: &str, url: &str) -> Value {
    json!({"targetId":id,"type":"iframe","parentFrameId":parent,"url":url,"title":"fixture title"})
}

#[test]
fn round3_nested_extension_targets_answer_redacted_detail_after_attach_refusals() {
    let page = json!({"targetId":"TOP","type":"page","url":"http://plain.guard.test/blank"});
    let mut shadow = revision_frame("SHADOW", "TOP", "chrome-extension://fixture/frame.html");
    let mut nested = revision_frame("NESTED", "INLINE", "chrome-extension://fixture/frame.html");
    for info in [&mut shadow, &mut nested] { info["parentId"] = json!("TOP"); }
    let (mut cdp, _, sent) = logging_browser(vec![page.clone(), shadow.clone(), nested.clone()]);
    cdp.call("Target.setDiscoverTargets", json!({"discover":true}), None).unwrap();
    cdp.absorb(round2_notice("Target.targetCreated", &page));
    cdp.record_frames(&json!({"frameTree":{"frame":{"id":"TOP","url":page["url"]},"childFrames":[{"frame":{"id":"INLINE","parentId":"TOP","url":"about:blank","securityOrigin":"http://plain.guard.test"}}]}}), "PAGE");
    for info in [&shadow, &nested] { cdp.absorb(round2_notice("Target.targetCreated", info)); }
    for id in ["SHADOW", "NESTED"] {
        assert!(cdp.call("Target.attachToTarget", json!({"targetId":id,"flatten":true}), None).is_err());
    }
    for info in [&shadow, &nested] {
        let detail = cdp.call("Target.getTargetInfo", json!({"targetId":info["targetId"]}), None).unwrap();
        assert_eq!(detail["targetInfo"], super::shield::redacted(info));
    }
    assert!(!sent.borrow().iter().any(|call| call["method"] == "Target.attachToTarget"));
}

#[test]
fn round3_nested_extension_detail_survives_an_unanswered_initial_attach() {
    for changed in [false, true] {
        let mut cdp = pending(|call| {
            let nested = revision_frame("NESTED", "INLINE", "chrome-extension://fixture/frame.html");
            match call["method"].as_str().unwrap() {
                "Target.attachToTarget" => Vec::new(),
                "Target.getTargetInfo" => vec![json!({"id":call["id"],"result":{"targetInfo":nested}})],
                _ => vec![json!({"id":call["id"],"result":{}})],
            }
        });
        cdp.absorb(json!({"sessionId":"S","method":"Page.frameNavigated","params":{"frame":{"id":"INLINE","parentId":"TOP","url":"about:blank","securityOrigin":"http://plain.guard.test"}}}));
        cdp.absorb(round2_notice("Target.targetCreated", &revision_frame("SHADOW", "TOP", "chrome-extension://fixture/frame.html")));
        cdp.absorb(round2_notice("Target.targetCreated", &revision_frame("NESTED", "INLINE", "")));
        let nested = revision_frame("NESTED", "INLINE", "chrome-extension://fixture/frame.html");
        if changed { cdp.absorb(round2_notice("Target.targetInfoChanged", &nested)); }
        assert!(cdp.abandoned.contains("NESTED"));
        assert!(cdp.call("Target.attachToTarget", json!({"targetId":"NESTED","flatten":true}), None).is_err());
        let detail = cdp.call("Target.getTargetInfo", json!({"targetId":"NESTED"}), None).unwrap();
        assert_eq!(detail["targetInfo"], super::shield::redacted(&nested));
        assert!(cdp.abandoned.contains("NESTED"));
    }
    let extension = revision_frame("NESTED", "INLINE", "chrome-extension://fixture/frame.html");
    for url in ["https://vault.sliccy.ai/", "https://ordinary.test/", "about:blank"] {
        let (mut cdp, _, _) = logging_browser(vec![revision_frame("NESTED", "INLINE", url)]);
        cdp.absorb(round2_notice("Target.targetCreated", &extension));
        cdp.abandon("NESTED");
        assert!(cdp.call("Target.getTargetInfo", json!({"targetId":"NESTED"}), None).is_err());
    }
}

#[test]
fn round3_public_detach_precedes_destroy_during_an_unrelated_probe() {
    let page = json!({"targetId":"X","type":"page","url":"https://ordinary.test/"});
    let (mut cdp, _, _) = logging_browser(vec![page]);
    let session = super::attach(&mut cdp, "X").unwrap();
    let mark = cdp.events().len();
    cdp.origin_probing = true;
    cdp.probing.insert("OTHER".into());
    let detach = json!({"method":"Target.detachedFromTarget","params":{"sessionId":session,"targetId":"X"}});
    let destroy = json!({"method":"Target.targetDestroyed","params":{"targetId":"X"}});
    cdp.absorb(detach.clone());
    cdp.absorb(destroy.clone());
    cdp.origin_probing = false;
    cdp.flush_probe_events();
    assert_eq!(&cdp.events()[mark..], &[detach, destroy]);
    assert!(!cdp.client_sessions.contains(&session));
}

#[test]
fn round3_wrapped_web_iframe_uses_the_inner_tuple_for_discovery() {
    for wrapper in ["filesystem:", "blob:", "view-source:"] {
        for host in ["seven.sliccy.ai", "vault.sliccy.ai", "ordinary.test"] {
            let protected = host != "ordinary.test";
            let info = revision_frame("X", "TOP", &format!("{wrapper}https://{host}/temporary/doc"));
            let (mut cdp, _, sent) = logging_browser(vec![info.clone()]);
            cdp.absorb(round2_notice("Target.targetCreated", &info));
            cdp.absorb(round2_notice("Target.targetInfoChanged", &info));
            assert_eq!(cdp.events().is_empty(), protected, "{wrapper}{host}");
            let list = cdp.call("Target.getTargets", json!({}), None).unwrap();
            assert_eq!(list["targetInfos"].as_array().unwrap().is_empty(), protected);
            assert_eq!(cdp.call("Target.getTargetInfo", json!({"targetId":"X"}), None).is_err(), protected);
            if protected {
                assert!(cdp.call("Target.attachToTarget", json!({"targetId":"X","flatten":true}), None).is_err());
                assert!(!sent.borrow().iter().any(|c| c["method"] == "Target.attachToTarget"));
                cdp.absorb(round2_notice("Target.attachedToTarget", &info));
                cdp.absorb(json!({"method":"Target.targetDestroyed","params":{"targetId":"X"}}));
                assert!(cdp.events().is_empty());
            }
        }
    }
}

#[test]
fn round3_parent_tree_evidence_dies_with_inventory_only_iframe() {
    let info = revision_frame("X", "TOP", "https://vault.sliccy.ai/old");
    let (mut cdp, browser, _) = logging_browser(vec![info.clone()]);
    cdp.record_frames(&json!({"frameTree":{"frame":{"id":"TOP","url":"https://ordinary.test/"},"childFrames":[{"frame":{"id":"X","loaderId":"OLD","url":info["url"],"securityOrigin":"https://vault.sliccy.ai"}}]}}), "PAGE");
    assert_eq!(cdp.call("Target.getTargets", json!({}), None).unwrap()["targetInfos"], json!([]));
    cdp.absorb(json!({"method":"Target.targetDestroyed","params":{"targetId":"X"}}));
    let ordinary = revision_frame("X", "TOP", "https://ordinary.test/new");
    browser.borrow_mut().infos = vec![ordinary.clone()];
    assert_eq!(cdp.call("Target.getTargets", json!({}), None).unwrap()["targetInfos"], json!([ordinary]));
}

#[test]
fn round3_teardown_preserves_a_frame_bound_to_a_different_live_document() {
    let old = revision_frame("X", "TOP", "https://seven.sliccy.ai/old");
    let live = revision_frame("A", "PARENT", "https://vault.sliccy.ai/live");
    let (mut cdp, browser, _) = logging_browser(vec![old, live.clone()]);
    cdp.call("Target.getTargets", json!({}), None).unwrap();
    cdp.session_targets.insert("LIVE".into(), "A".into());
    let frame = json!({"id":"X","parentId":"PARENT","loaderId":"NEW","url":live["url"],"securityOrigin":"https://vault.sliccy.ai"});
    cdp.main_commit("LIVE", &frame);
    cdp.record_frames(&json!({"frameTree":{"frame":frame}}), "LIVE");
    cdp.absorb(json!({"method":"Target.targetDestroyed","params":{"targetId":"X"}}));
    assert_eq!(cdp.frames.get("X").and_then(|e| e.get(1)).map(String::as_str), Some("https://vault.sliccy.ai"));
    assert_eq!(cdp.frame_parents.get("X").map(String::as_str), Some("PARENT"));
    let ordinary = revision_frame("X", "TOP", "https://ordinary.test/new");
    browser.borrow_mut().infos = vec![ordinary.clone(), live];
    assert_eq!(cdp.call("Target.getTargets", json!({}), None).unwrap()["targetInfos"], json!([ordinary]));
}

#[test]
fn round3_inventory_cannot_reinstate_a_target_destroyed_during_its_probe() {
    let mut cdp = pending(|call| {
        let old = revision_frame("X", "TOP", "about:blank");
        let new = revision_frame("X", "OTHER", "https://ordinary.test/");
        let result = match call["method"].as_str().unwrap() {
            "Target.getTargets" => json!({"targetInfos":[old]}),
            "Target.attachToTarget" => return vec![json!({"method":"Target.targetDestroyed","params":{"targetId":"X"}}), round2_notice("Target.targetCreated", &new), json!({"id":call["id"],"error":{"message":"gone"}})],
            _ => json!({}),
        };
        vec![json!({"id":call["id"],"result":result})]
    });
    assert_eq!(cdp.call("Target.getTargets", json!({}), None).unwrap()["targetInfos"], json!([]));
    assert_eq!(cdp.targets["X"]["parentFrameId"], "OTHER");
}

fn peer_attachment_changes(call: &Value, shape: Value, bound: i64) -> Vec<Value> {
    let page = |id: &str, attached: bool| {
        let mut info = shape.clone();
        info["targetId"] = json!(id);
        info["title"] = json!(format!("{id} title"));
        info["attached"] = json!(attached);
        info
    };
    let mut events = Vec::new();
    let result = match call["method"].as_str().unwrap() {
        "Target.setDiscoverTargets" => {
            events.push(round2_notice("Target.targetCreated", &page("X", false)));
            json!({})
        }
        "Target.getTargetInfo" => json!({"targetInfo":{"targetId":"OPENER","type":"page","url":"https://ordinary.test"}}),
        "Target.attachToTarget" => {
            let target = call["params"]["targetId"].as_str().unwrap();
            assert!(call["id"].as_i64().unwrap() <= bound, "peer attachment changes keep the answered discovery call in the probe FIFO");
            let other = if target == "X" { "Y" } else { "X" };
            events.push(round2_notice("Target.targetInfoChanged", &page(other, true)));
            if target == "X" { events.push(round2_notice("Target.attachedToTarget", &page(target, true))); }
            json!({"sessionId":format!("private-{target}")})
        }
        "Page.getFrameTree" => {
            let kept = call["sessionId"] == "private-Y";
            let mut frame = json!({"id":if kept { "Y" } else { "X" },"url":shape["url"],"securityOrigin":if kept { "https://vault.sliccy.ai" } else { "https://ordinary.test" },"loaderId":"L"});
            if shape["type"] == "iframe" { frame["parentId"] = shape["parentFrameId"].clone(); }
            json!({"frameTree":{"frame":frame}})
        }
        "Target.detachFromTarget" | "Fetch.disable" => json!({}),
        method => panic!("unexpected {method}"),
    };
    events.push(json!({"id":call["id"],"result":result}));
    events
}

fn check_peer_attachment_changes(answer: fn(&Value) -> Vec<Value>, iframe: bool) {
    let mut cdp = pending(answer);
    let start = Instant::now();
    cdp.call("Target.setDiscoverTargets", json!({"discover":true}), None).unwrap();
    assert!(start.elapsed() < Duration::from_secs(2));
    let events = cdp.events();
    assert_eq!(events.iter().filter(|e| e["method"] == "Target.targetCreated").count(), 1);
    assert_eq!(events.iter().filter(|e| e["method"] == "Target.targetInfoChanged").count(), if iframe { 1 } else { 2 });
    assert_eq!(events.iter().filter(|e| e["params"]["sessionId"] == "PUBLIC").count(), 1);
    let published = serde_json::to_string(events).unwrap();
    assert!(!published.contains("private-") && !published.contains("Y title"));
    assert!(published.contains("X title"));
}

#[test]
fn round4_an_answered_discovery_call_is_not_starved_by_peer_attachment_changes() {
    check_peer_attachment_changes(|call| peer_attachment_changes(call, json!({"type":"page","url":"about:blank"}), 40), false);
}

#[test]
fn round5_popup_attachment_changes_quiesce() {
    check_peer_attachment_changes(|call| peer_attachment_changes(call, json!({"type":"page","url":"about:blank","openerId":"OPENER"}), 60), false);
}

#[test]
fn round5_blank_fragment_and_query_attachment_changes_quiesce() {
    check_peer_attachment_changes(|call| peer_attachment_changes(call, json!({"type":"page","url":"about:blank#x"}), 60), false);
    check_peer_attachment_changes(|call| peer_attachment_changes(call, json!({"type":"page","url":"about:blank?x"}), 60), false);
}

#[test]
fn round5_iframe_attachment_changes_quiesce() {
    check_peer_attachment_changes(|call| peer_attachment_changes(call, json!({"type":"iframe","url":"about:blank","parentFrameId":"TOP"}), 60), true);
}

#[test]
fn round4_blank_page_notice_rechecks_origin_and_retires_its_private_session() {
    let mut info = json!({"targetId":"X","type":"page","url":"about:blank","attached":false,"title":"ordinary title"});
    let (mut cdp, browser, sent) = logging_browser(vec![info.clone()]);
    cdp.absorb(round2_notice("Target.targetCreated", &info));
    let session = sent.borrow().iter().find(|c| c["method"] == "Page.getFrameTree").unwrap()["sessionId"].as_str().unwrap().to_string();
    info["title"] = json!("must not publish");
    browser.borrow_mut().trees.insert("X".into(), json!({"frameTree":{"frame":{"id":"FRAME","loaderId":"L2","url":"about:blank","securityOrigin":"https://vault.sliccy.ai"}}}));
    cdp.absorb(round2_notice("Target.targetInfoChanged", &info));
    assert!(cdp.is_protected_target("X"));
    assert_eq!(cdp.events().last().unwrap()["params"]["targetInfo"]["title"], "about:blank");
    assert_eq!(sent.borrow().iter().filter(|c| c["method"] == "Target.attachToTarget").count(), 1);
    assert_eq!(sent.borrow().iter().filter(|c| c["method"] == "Page.getFrameTree" && c["sessionId"] == session).count(), 2);
    let mark = sent.borrow().len();
    info["url"] = json!("https://ordinary.test/next");
    cdp.absorb(round2_notice("Target.targetInfoChanged", &info));
    assert!(sent.borrow()[mark..].iter().any(|c| c["method"] == "Target.detachFromTarget" && c["params"]["sessionId"] == session));
    assert!(!serde_json::to_string(cdp.events()).unwrap().contains(&session));
}

#[test]
fn round4_ordinary_child_names_its_withheld_parent_without_a_placeholder() {
    for (reported, copies, placed) in [(Some("MID"), 1, true), (None, 1, false), (Some("OTHER"), 1, false), (Some("MID"), 2, false)] {
        let private = revision_frame("MID", "TOP", "https://seven.sliccy.ai/private");
        let mut infos = vec![private];
        let mut targets = Vec::new();
        for n in 0..copies {
            let id = format!("INNER-{n}");
            infos.push(revision_frame(&id, "MID", "https://ordinary.test/child"));
            targets.push(id);
        }
        let (mut cdp, browser, sent) = logging_browser(infos);
        for id in targets {
            let mut root = json!({"id":"CHILD","loaderId":"L","url":"https://ordinary.test/child","securityOrigin":"https://ordinary.test"});
            if let Some(parent) = reported { root["parentId"] = json!(parent); }
            browser.borrow_mut().trees.insert(id, json!({"frameTree":{"frame":root}}));
        }
        let mut frames = revision_root();
        cdp.link_remote_frames(&mut frames).unwrap();
        assert_eq!(frames.len(), if placed { 2 } else { 1 }, "{reported:?}/{copies}: {frames:?}");
        if placed {
            assert_eq!(frames[1].frame_id, "CHILD");
            assert_eq!(frames[1].parent_frame_id.as_deref(), Some("MID"));
            assert_eq!(frames[1].target.as_deref(), Some("INNER-0"));
        }
        assert!(!sent.borrow().iter().any(|call| call["method"] == "Target.attachToTarget" && call["params"]["targetId"] == "MID"));
    }
}

#[test]
fn round4_listing_refuses_a_changed_inventory_and_holds_an_unanswered_attach() {
    for change in [false, true] {
        fn reply(call: &Value, change: bool) -> Vec<Value> {
            let child = revision_frame("INNER", "TOP", "https://ordinary.test/child");
            match call["method"].as_str().unwrap() {
                "Target.getTargets" => vec![json!({"id":call["id"],"result":{"targetInfos":[child]}})],
                "Target.attachToTarget" if change => vec![round2_notice("Target.targetInfoChanged", &revision_frame("INNER", "OTHER", "https://ordinary.test/child")), json!({"id":call["id"],"error":{"message":"target moved"}})],
                "Target.attachToTarget" => Vec::new(),
                _ => vec![json!({"id":call["id"],"result":{}})],
            }
        }
        let mut cdp = pending(if change { |call| reply(call, true) } else { |call| reply(call, false) });
        let mut frames = revision_root();
        let listing = cdp.link_remote_frames(&mut frames);
        if change { assert_eq!(listing, Err(cdp.page_changed())); }
        else {
            listing.unwrap();
            assert!(cdp.abandoned.contains("INNER") && cdp.is_protected_target("INNER"));
            assert!(cdp.call("Target.attachToTarget", json!({"targetId":"INNER","flatten":true}), None).is_err());
        }
        assert_eq!(frames.len(), 1);
    }
}

#[test]
fn a_listing_without_a_target_array_refuses_to_link_remote_frames() {
    for valid in [false, true] {
        let mut cdp = pending(if valid {
            |call| vec![json!({"id":call["id"],"result": if call["method"] == "Target.getTargets" { json!({"targetInfos":[]}) } else { json!({}) }})]
        } else {
            |call| vec![json!({"id":call["id"],"result":{}})]
        });
        let mut frames = revision_root();
        let listing = cdp.link_remote_frames(&mut frames);
        if valid { listing.unwrap() } else { assert_eq!(listing, Err(cdp.unverified())) }
        assert_eq!(frames.len(), 1);
    }
}

fn revision_root() -> Vec<super::FrameRec> {
    vec![super::FrameRec { frame_id:"TOP".into(), ..Default::default() }]
}

#[test]
fn round3_unverified_target_id_is_not_a_placeholder_or_a_parent() {
    let private = revision_frame("TARGET", "TOP", "https://seven.sliccy.ai/private");
    let child = revision_frame("INNER", "REAL-FRAME", "https://ordinary.test/");
    let other = revision_frame("SIBLING", "TOP", "https://ordinary.test/");
    let (mut cdp, _, _) = logging_browser(vec![child, other, private]);
    let mut frames = revision_root();
    cdp.link_remote_frames(&mut frames).unwrap();
    assert_eq!(frames.iter().map(|f| f.frame_id.as_str()).collect::<Vec<_>>(), ["TOP", "SIBLING"]);
}

#[test]
fn round3_listed_ordinary_descendants_use_renderer_frame_ids() {
    let mid = revision_frame("MID-TARGET", "TOP", "https://ordinary.test/mid");
    let inner = revision_frame("INNER-TARGET", "MID-FRAME", "https://ordinary.test/inner");
    let (mut cdp, browser, _) = logging_browser(vec![inner.clone(), mid.clone()]);
    for (info, frame) in [(mid, "MID-FRAME"), (inner, "INNER-FRAME")] {
        browser.borrow_mut().trees.insert(info["targetId"].as_str().unwrap().into(), json!({"frameTree":{"frame":{"id":frame,"parentId":info["parentFrameId"],"url":info["url"],"securityOrigin":"https://ordinary.test","loaderId":"L"}}}));
    }
    let mut frames = revision_root();
    cdp.link_remote_frames(&mut frames).unwrap();
    assert_eq!(frames.iter().map(|rec| rec.frame_id.as_str()).collect::<Vec<_>>(), ["TOP", "MID-FRAME", "INNER-FRAME"]);
    assert_eq!(frames[2].parent_frame_id.as_deref(), Some("MID-FRAME"));
}

#[test]
fn round3_distinct_frame_binding_requires_a_consistent_parent() {
    for (listed, rendered, duplicate, expected) in [("TOP", "OTHER", false, 1), ("TOP", "TOP", true, 3), ("TOP", "TOP", false, 3)] {
        let child = revision_frame("INNER", "REAL-FRAME", "https://ordinary.test/");
        let private = revision_frame("TARGET", listed, "about:srcdoc");
        let (mut cdp, browser, _) = logging_browser(vec![child, private]);
        browser.borrow_mut().trees.insert("TARGET".into(), json!({"frameTree":{"frame":{"id":"REAL-FRAME","parentId":rendered,"loaderId":"L","url":"about:srcdoc","securityOrigin":"https://vault.sliccy.ai"}}}));
        let mut frames = revision_root();
        if duplicate {
            frames.push(super::FrameRec { frame_id:"SIDE".into(), parent_frame_id:Some("TOP".into()), ..Default::default() });
            frames.push(super::FrameRec { frame_id:"REAL-FRAME".into(), parent_frame_id:Some("SIDE".into()), ..Default::default() });
        }
        cdp.link_remote_frames(&mut frames).unwrap();
        assert_eq!(frames.len(), expected, "{listed}/{rendered}/{duplicate}: {frames:?}");
        assert!(frames.iter().all(|f| f.frame_id != "TARGET"));
        if !duplicate && listed == rendered {
            assert_eq!(frames[1].frame_id, "REAL-FRAME");
            assert_eq!(frames[1].url, "https://vault.sliccy.ai");
            assert_eq!(frames[1].target, None);
            assert_eq!(frames[2].parent_frame_id.as_deref(), Some("REAL-FRAME"));
        }
    }
}

#[test]
fn round3_inventory_overflow_rejects_the_reply_already_in_hand() {
    for method in ["Target.getTargets", "Target.getTargetInfo"] {
        let mut cdp = pending(|call| {
            let info = json!({"targetId":"X","type":"iframe","url":"about:blank"});
            let result = match call["method"].as_str().unwrap() {
                "Target.getTargets" => json!({"targetInfos":[info]}),
                "Target.getTargetInfo" => json!({"targetInfo":info}),
                "Target.attachToTarget" => return vec![round2_notice("Target.targetInfoChanged", &info); 4097],
                _ => panic!("unexpected transport call"),
            };
            vec![json!({"id":call["id"],"result":result})]
        });
        let params = if method == "Target.getTargets" { json!({}) } else { json!({"targetId":"X"}) };
        assert_eq!(cdp.call(method, params, None), Err(super::NOTICE_OVERFLOW.into()));
        assert_eq!(cdp.call("Target.getTargets", json!({}), None), Err(super::NOTICE_OVERFLOW.into()));
    }
}
