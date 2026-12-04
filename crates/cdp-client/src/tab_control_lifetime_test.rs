#[test]
fn worker_version_control_needs_the_client_page_context_and_live_attachment() {
    for change in ["client", "context", "attachment"] {
        let (mut cdp, record) = browser_cache_client();
        cdp.client_sessions.extend(["S".into(), "S-SERVICE".into()]);
        cdp.call("ServiceWorker.enable", json!({}), Some("S")).unwrap();
        let client = if change == "client" { "OTHER" } else { "T" };
        if change == "context" {
            let mut page = cdp.targets["T"].clone();
            page["browserContextId"] = json!("OTHER");
            cdp.targets.insert("T".into(), page);
        }
        cdp.absorb(json!({"method":"ServiceWorker.workerVersionUpdated","sessionId":"S","params":{"versions":[{"versionId":"V","registrationId":"R","targetId":"T-SERVICE","scriptURL":"https://ordinary.test/sw.js","controlledClients":[client],"status":"activated","runningStatus":"running"}]}}));
        if change == "attachment" {
            cdp.detaching.insert(4, "S-SERVICE".into());
        }
        assert!(
            cdp.call("ServiceWorker.stopWorker", json!({"versionId":"V"}), Some("S"))
                .is_err(),
            "{change}"
        );
        assert_eq!(browser_cache_sent(&record, "ServiceWorker.stopWorker"), 0, "{change}");
    }
}

#[test]
fn page_close_does_not_interpret_a_browser_route_id_as_a_page() {
    let (mut cdp, sent) = tabs_with_reply(|call, result| {
        if call["method"] == "Target.getTargetInfo" && call["params"]["targetId"].is_null() {
            *result = json!({"targetInfo":{"targetId":"T","type":"browser","url":""}});
        }
        None
    });
    cdp.created_pages.insert("T".into());
    assert!(cdp.call("Page.close", json!({}), None).is_err());
    assert!(!sent
        .borrow()
        .iter()
        .any(|call| matches!(call["method"].as_str(), Some("Page.close" | "Page.getFrameTree"))));
}

#[test]
fn bare_target_actions_require_the_exact_parameters_and_an_attachment_until_dispatch() {
    let detach = std::rc::Rc::new(std::cell::RefCell::new(None::<String>));
    let pending = detach.clone();
    let (mut cdp, sent) = tabs_with_reply(move |call, _| {
        if call["method"] == "Target.getTargetInfo" && call["params"]["targetId"] == "T" {
            return pending
                .borrow_mut()
                .take()
                .map(|s| json!({"method":"Target.detachedFromTarget","params":{"sessionId":s}}));
        }
        None
    });
    let session = super::attach(&mut cdp, "T").unwrap();
    assert!(cdp
        .call("Target.activateTarget", json!({"targetId":"T","other":true}), None)
        .is_err());
    *detach.borrow_mut() = Some(session);
    assert!(cdp
        .call("Target.activateTarget", json!({"targetId":"T"}), None)
        .is_err());
    assert!(!forwarded(&sent, "Target.activateTarget", "T"));
}

#[test]
fn a_browser_close_requires_a_unique_stable_target_and_protected_root_evidence() {
    for change in [
        "absent",
        "duplicate",
        "wrong id",
        "missing tree",
        "child frame",
        "missing origin",
        "different context",
        "destroyed",
        "protected navigation",
    ] {
        let protected = matches!(change, "missing tree" | "child frame" | "missing origin");
        let target = if protected { "P" } else { "T" };
        let (mut cdp, sent) = tabs_with_reply(move |call, result| {
            match (call["method"].as_str().unwrap(), change) {
                ("Target.getTargets", "absent") => result["targetInfos"] = json!([]),
                ("Target.getTargets", "duplicate") => result["targetInfos"].as_array_mut().unwrap().push(tab_info("T")),
                ("Target.getTargetInfo", "wrong id") if call["params"]["targetId"] == "T" => {
                    result["targetInfo"] = tab_info("OTHER")
                }
                ("Page.getFrameTree", "missing tree") => *result = json!({}),
                ("Page.getFrameTree", "child frame") => result["frameTree"]["frame"]["parentId"] = json!("P"),
                ("Page.getFrameTree", "missing origin") => {
                    result["frameTree"]["frame"]
                        .as_object_mut()
                        .unwrap()
                        .remove("securityOrigin");
                }
                ("Page.getFrameTree", "different context") => {
                    let mut info = tab_info("T");
                    info["browserContextId"] = json!("NEW");
                    return Some(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":info}}));
                }
                ("Page.getFrameTree", "destroyed") => {
                    return Some(json!({"method":"Target.targetDestroyed","params":{"targetId":"T"}}))
                }
                ("Page.getFrameTree", "protected navigation") => {
                    return Some(
                        json!({"method":"Page.frameNavigated","sessionId":call["sessionId"],"params":{"frame":{"id":"FT","loaderId":"NEXT","url":"https://seven.sliccy.ai/doc","securityOrigin":"https://seven.sliccy.ai"}}}),
                    )
                }
                _ => {}
            }
            None
        });
        let close = cdp.call("Target.closeTarget", json!({"targetId":target}), None);
        assert!(!forwarded(&sent, "Target.closeTarget", target), "{change}");
        assert!(close.is_err(), "{change}");
    }
}

#[test]
fn browser_close_rechecks_moving_existing_and_newly_created_pages() {
    let mut differences = Vec::new();
    for created in [false, true] {
        for case in ["committing", "pending", "protected", "unknown destination"] {
            let armed = std::rc::Rc::new(std::cell::Cell::new(false));
            let moves = std::rc::Rc::new(std::cell::Cell::new(0));
            let (start, count) = (armed.clone(), moves.clone());
            let (mut cdp, sent) = tabs_with_reply(move |call, result| {
                if call["method"] == "Target.createTarget" {
                    *result = json!({"targetId":"T"});
                }
                if start.get() && call["method"] == "Page.getFrameTree" {
                    let n = count.get() + 1;
                    count.set(n);
                    let origin = if case == "protected" {
                        "https://seven.sliccy.ai"
                    } else {
                        "https://example.test"
                    };
                    let url = format!("{origin}/doc?n={n}");
                    let loader = format!("L{n}");
                    if matches!(case, "pending" | "unknown destination") {
                        return Some(
                            json!({"method":"Page.frameStartedNavigating","sessionId":call["sessionId"],"params":{"frameId":"FT","url":if case == "pending" { &url } else { "" },"loaderId":loader,"navigationType":"differentDocument"}}),
                        );
                    }
                    let frame = json!({"id":"FT","url":url,"securityOrigin":origin,"loaderId":loader});
                    return Some(
                        json!({"method":"Page.frameNavigated","sessionId":call["sessionId"],"params":{"frame":frame}}),
                    );
                }
                None
            });
            if created {
                assert_eq!(
                    cdp.call("Target.createTarget", json!({"url":"https://example.test/page"}), None)
                        .unwrap()["targetId"],
                    "T"
                );
            }
            cdp.session_targets.insert("LIVE".into(), "T".into());
            cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"LIVE","params":{"frame":{"id":"FT","url":"https://example.test/","loaderId":"INITIAL","securityOrigin":"https://example.test"}}}));
            armed.set(true);
            let result = cdp.call("Target.closeTarget", json!({"targetId":"T"}), None);
            let allow = matches!(case, "committing" | "pending");
            assert!(moves.get() > 0);
            let forwards = sent
                .borrow()
                .iter()
                .filter(|c| c["method"] == "Target.closeTarget")
                .count();
            if forwards != usize::from(allow) || result.is_ok() != allow {
                differences.push((created, case, forwards, result));
            } else if case == "committing" {
                assert!((2..=6).contains(&moves.get()), "bounded root reads: {}", moves.get());
            }
        }
    }
    assert!(differences.is_empty(), "{differences:?}");
}

#[test]
fn a_browser_label_on_a_page_or_worker_session_does_not_authorize_closing_a_peer() {
    let (mut cdp, sent) = tabs_with_reply(|call, result| {
        if call["method"] == "Target.getTargetInfo" && call["params"]["targetId"].is_null() {
            result["targetInfo"] = json!({"type":"browser","targetId":"B","url":""});
        }
        None
    });
    for (id, kind) in [("P", "page"), ("W", "worker")] {
        cdp.targets.insert(
            id.into(),
            json!({"type":kind,"targetId":id,"url":"https://ordinary.example/"}),
        );
        cdp.session_targets.insert(id.into(), id.into());
        cdp.client_sessions.insert(id.into());
        assert!(cdp
            .call("Target.closeTarget", json!({"targetId":"OTHER"}), Some(id))
            .is_err());
    }
    assert!(!forwarded(&sent, "Target.closeTarget", "OTHER"));
}

#[test]
fn a_reassigned_session_id_does_not_control_its_new_page() {
    for destroyed in [false, true] {
        let (mut cdp, sent) = tabs_client();
        let sid = super::attach(&mut cdp, "T").unwrap();
        cdp.session_targets.insert("PARENT".into(), "P".into());
        if destroyed {
            cdp.absorb(json!({"method":"Target.targetDestroyed","params":{"targetId":"T"}}));
        }
        cdp.absorb(json!({"method":"Target.attachedToTarget","sessionId":"PARENT","params":{"sessionId":sid,"targetInfo":tab_info("OTHER")}}));
        assert_eq!(cdp.session_target(&sid).as_deref(), Some("OTHER"));
        assert!(
            cdp.call("Target.activateTarget", json!({"targetId":"OTHER"}), None)
                .is_err(),
            "destroyed={destroyed}"
        );
        assert!(!forwarded(&sent, "Target.activateTarget", "OTHER"));
    }
}

#[test]
fn a_page_destroyed_while_its_creation_is_checked_is_not_returned() {
    let (mut cdp, sent) = tabs_with_reply(|call, result| {
        if call["method"] == "Target.createTarget" {
            *result = json!({"targetId":"T"});
        }
        (call["method"] == "Target.getTargetInfo" && call["params"]["targetId"] == "T")
            .then(|| json!({"method":"Target.targetDestroyed","params":{"targetId":"T"}}))
    });
    cdp.guards.insert("T".into(), "S".into());
    cdp.attach_content_ok.insert("T".into());
    assert!(cdp
        .call("Target.createTarget", json!({"url":"https://ordinary.example/"}), None)
        .is_err());
    assert!(!sent.borrow().iter().any(|call| call["method"] == "Page.navigate"));
}

#[cfg(feature = "playwright-tab-commands")]
#[test]
fn an_ordinary_close_selection_does_not_survive_a_protection_latch() {
    let (mut cdp, sent) = tabs_client();
    cdp.call("Target.getTargets", json!({}), None).unwrap();
    let token = cdp.select_playwright_tab(super::TabAction::Close, "T", false).unwrap();
    cdp.protect_target("T");
    assert!(cdp.dispatch_playwright_tab(token).is_err());
    assert!(!forwarded(&sent, "Target.closeTarget", "T"));
}

#[cfg(feature = "playwright-tab-commands")]
#[test]
fn a_protected_close_rechecks_the_root_even_when_its_loader_and_protection_stamp_match() {
    let (mut cdp, sent, _, frame) = close_probe("https://seven.sliccy.ai/os/callback.html");
    cdp.call("Target.getTargets", json!({}), None).unwrap();
    *frame.borrow_mut() = json!({"id":"F","loaderId":"L","url":"https://ordinary.example/one","securityOrigin":"https://ordinary.example"});
    let token = cdp.select_playwright_tab(super::TabAction::Close, "T", true).unwrap();
    frame.borrow_mut()["url"] = json!("https://ordinary.example/two");
    assert!(cdp.dispatch_playwright_tab(token).is_err());
    assert!(!forwarded(&sent, "Target.closeTarget", "T"));
}

#[cfg(feature = "playwright-tab-commands")]
#[test]
fn a_direct_page_route_does_not_dispatch_another_pages_selection_or_download_cancellation() {
    let (mut cdp, sent) = tabs_with_reply(|call, result| {
        if call["method"] == "Target.getTargetInfo" && call["params"]["targetId"].is_null() {
            *result = json!({"targetInfo":tab_info("OTHER")});
        }
        None
    });
    cdp.call("Target.getTargets", json!({}), None).unwrap();
    let token = cdp.select_playwright_tab(super::TabAction::Close, "T", false).unwrap();
    assert!(cdp.dispatch_playwright_tab(token).is_err());
    assert!(cdp.call("Browser.cancelDownload", json!({"guid":"D"}), None).is_err());
    assert!(!sent.borrow().iter().any(|call| matches!(
        call["method"].as_str(),
        Some("Target.closeTarget" | "Browser.cancelDownload")
    )));
}

#[cfg(feature = "playwright-tab-commands")]
#[test]
fn dispatch_does_not_probe_a_tab_in_a_different_listed_context() {
    let changed = std::rc::Rc::new(std::cell::Cell::new(false));
    let inject = changed.clone();
    let (mut cdp, sent) = tabs_with_reply(move |call, reply| {
        if call["method"] == "Target.getTargets" && inject.get() {
            let page = reply["targetInfos"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|info| info["targetId"] == "T")
                .unwrap();
            page["browserContextId"] = json!("OTHER");
        }
        None
    });
    cdp.call("Target.getTargets", json!({}), None).unwrap();
    let selected = cdp.select_playwright_tab(super::TabAction::Close, "T", false).unwrap();
    changed.set(true);
    let at = sent.borrow().len();
    assert!(cdp.dispatch_playwright_tab(selected).is_err());
    assert!(!sent.borrow()[at..].iter().any(|c| c["params"]["targetId"] == "T"));
}

#[cfg(feature = "playwright-tab-commands")]
#[test]
fn a_tab_selection_checks_for_context_changes_during_both_root_reads() {
    for dispatch in [false, true] {
        let armed = std::rc::Rc::new(std::cell::Cell::new(false));
        let inject = armed.clone();
        let (mut cdp, sent) = tabs_with_reply(move |call, _| {
            if call["method"] == "Page.getFrameTree" && inject.replace(false) {
                let mut info = tab_info("T");
                info["browserContextId"] = json!("REPLACED");
                return Some(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":info}}));
            }
            None
        });
        cdp.call("Target.getTargets", json!({}), None).unwrap();
        armed.set(!dispatch);
        let result = cdp.select_playwright_tab(super::TabAction::Close, "T", false);
        if dispatch {
            let token = result.unwrap();
            armed.set(true);
            assert!(cdp.dispatch_playwright_tab(token).is_err());
        } else {
            assert!(result.is_err());
        }
        assert!(!armed.get());
        assert!(!forwarded(&sent, "Target.closeTarget", "T"));
    }
}
