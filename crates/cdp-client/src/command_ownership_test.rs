#[test]
fn command_ownership_browser_operations_do_not_reach_the_transport() {
    let (mut cdp, record) = browser_cache_client();
    let mut forwarded = Vec::new();
    for (method, params) in [
        ("ServiceWorker.stopAllWorkers", json!({})),
        ("Browser.close", json!({})),
        ("Browser.executeBrowserCommand", json!({"commandId":"openTabSearch"})),
        ("Browser.setDockTile", json!({"badgeLabel":"sample"})),
        ("Extensions.getExtensions", json!({})),
        ("Extensions.uninstall", json!({"id":"sample"})),
        ("Extensions.loadUnpacked", json!({"path":"sample"})),
        ("Tracing.start", json!({})),
        ("Tracing.end", json!({})),
        ("Tracing.getCategories", json!({})),
        ("Tracing.recordClockSyncMarker", json!({"syncId":"sample"})),
        ("Tracing.requestMemoryDump", json!({})),
        ("PWA.install", json!({"manifestId":"https://ordinary.test/app"})),
        ("PWA.launch", json!({"manifestId":"https://ordinary.test/app"})),
        ("PWA.uninstall", json!({"manifestId":"https://ordinary.test/app"})),
        (
            "Browser.setPermission",
            json!({"permission":{"name":"geolocation"},"setting":"granted"}),
        ),
        (
            "Browser.grantPermissions",
            json!({"permissions":["geolocation"],"browserContextId":"OTHER"}),
        ),
        ("Browser.resetPermissions", json!({})),
        ("Browser.resetPermissions", json!({"browserContextId":"OTHER"})),
        (
            "Browser.setPermission",
            json!({"permission":{"name":"geolocation"},"setting":"granted","origin":"https://seven.sliccy.ai"}),
        ),
        (
            "Browser.grantPermissions",
            json!({"permissions":["geolocation"],"origin":"https://seven.sliccy.ai","browserContextId":"OWN"}),
        ),
        ("ServiceWorker.stopWorker", json!({"versionId":"T-SERVICE"})),
        ("Target.disposeBrowserContext", json!({"browserContextId":"OTHER"})),
    ] {
        for session in [
            None,
            Some("S"),
            Some("S-CHILD"),
            Some("S-WORKER"),
            Some("S-SHARED"),
            Some("S-SERVICE"),
        ] {
            let before = browser_cache_sent(&record, method);
            let call = cdp.call(method, params.clone(), session);
            let notify = cdp.notify(method, params.clone(), session);
            let batch = cdp.call_batch(method, vec![params.clone(); 2], session);
            if call.is_ok() || notify.is_ok() || batch.is_ok() || browser_cache_sent(&record, method) != before {
                forwarded.push((method, session));
            }
        }
    }
    assert!(forwarded.is_empty(), "{forwarded:?}");
    for (method, params, session) in [
        (
            "ServiceWorker.startWorker",
            json!({"scopeURL":"https://ordinary.test/app/"}),
            Some("S"),
        ),
        (
            "ServiceWorker.unregister",
            json!({"scopeURL":"https://ordinary.test/app/"}),
            Some("S"),
        ),
        ("Storage.clearCookies", json!({"browserContextId":"OWN"}), None),
        ("Browser.getVersion", json!({}), None),
    ] {
        cdp.call(method, params, session).unwrap();
        assert_eq!(browser_cache_sent(&record, method), 1, "{method}");
    }
}

#[test]
fn command_ownership_context_disposal_consumes_the_creation_receipt() {
    for notify in [false, true] {
        let (mut cdp, record) = browser_cache_client();
        let params = json!({"browserContextId":"OWN"});
        let method = "Target.disposeBrowserContext";
        if notify {
            cdp.notify(method, params.clone(), None).unwrap()
        } else {
            cdp.call(method, params.clone(), None).unwrap();
        }
        assert!(cdp.call(method, params, None).is_err());
        assert_eq!(browser_cache_sent(&record, method), 1);
    }
}

fn worker_version_event(state: &str) -> Value {
    json!({"method":"ServiceWorker.workerVersionUpdated","sessionId":"S","params":{"versions":[{"versionId":"V","registrationId":"R","targetId":"T-SERVICE","scriptURL":"https://ordinary.test/sw.js","controlledClients":["T"],"status":"activated","runningStatus":state}]}})
}

#[test]
fn worker_stop_requires_only_the_version_id() {
    let (mut cdp, record) = browser_cache_client();
    cdp.client_sessions.extend(["S".into(), "S-SERVICE".into()]);
    cdp.call("ServiceWorker.enable", json!({}), Some("S")).unwrap();
    cdp.absorb(worker_version_event("running"));
    let method = "ServiceWorker.stopWorker";
    let result = cdp.call(method, json!({"versionId":"V", "extra":true}), Some("S"));
    assert_eq!(browser_cache_sent(&record, method), 0);
    assert!(result.is_err());
    cdp.call(method, json!({"versionId":"V"}), Some("S")).unwrap();
    assert_eq!(browser_cache_sent(&record, method), 1);
}

#[test]
fn command_ownership_worker_version_tracks_the_live_worker_attachment() {
    let (mut cdp, record) = browser_cache_client();
    cdp.client_sessions.insert("S".into());
    let stop = |cdp: &mut Cdp, session| cdp.call("ServiceWorker.stopWorker", json!({"versionId":"V"}), Some(session));
    cdp.call("ServiceWorker.enable", json!({}), Some("S")).unwrap();
    cdp.absorb(worker_version_event("running"));
    assert!(stop(&mut cdp, "S").is_err());
    cdp.client_sessions.insert("S-SERVICE".into());
    cdp.absorb(worker_version_event("running"));
    cdp.absorb(json!({"method":"ServiceWorker.workerRegistrationUpdated","sessionId":"S","params":{"registrations":[{"registrationId":"R","isDeleted":true}]}}));
    assert!(stop(&mut cdp, "S").is_err());
    cdp.absorb(worker_version_event("running"));
    assert!(stop(&mut cdp, "S-CHILD").is_err());
    stop(&mut cdp, "S").unwrap();
    assert!(stop(&mut cdp, "S").is_err());
    cdp.absorb(worker_version_event("running"));
    cdp.absorb(worker_version_event("stopped"));
    assert!(stop(&mut cdp, "S").is_err());
    cdp.absorb(worker_version_event("running"));
    cdp.notify("ServiceWorker.disable", json!({}), Some("S")).unwrap();
    cdp.absorb(worker_version_event("running"));
    assert!(stop(&mut cdp, "S").is_err());
    cdp.call("ServiceWorker.enable", json!({}), Some("S")).unwrap();
    cdp.absorb(worker_version_event("running"));
    cdp.absorb(json!({"method":"Target.detachedFromTarget","params":{"sessionId":"S-SERVICE"}}));
    assert!(stop(&mut cdp, "S").is_err());
    assert_eq!(browser_cache_sent(&record, "ServiceWorker.stopWorker"), 1);
}

#[test]
fn page_routes_manage_only_their_page_and_browser_activation_requires_control() {
    let (mut cdp, sent) = tabs_client();
    let other = super::attach(&mut cdp, "OTHER").unwrap();
    for method in ["Target.activateTarget", "Target.closeTarget"] {
        for session in [Some(other.as_str()), Some("unknown")] {
            let before = sent.borrow().len();
            let result = cdp.call(method, json!({"targetId":"T"}), session);
            assert!(
                !sent.borrow()[before..].iter().any(|c| c["method"] == method),
                "{method} {session:?}"
            );
            assert!(result.is_err());
        }
    }
    assert!(cdp
        .call("Target.activateTarget", json!({"targetId":"T"}), None)
        .is_err());
    assert!(!forwarded(&sent, "Target.activateTarget", "T"));
    assert!(cdp.call("Page.close", json!({}), None).is_err());
    assert!(!sent.borrow().iter().any(|c| c["method"] == "Page.close"));
    let sid = super::attach(&mut cdp, "T").unwrap();
    for method in ["Target.activateTarget", "Target.closeTarget"] {
        for session in [Some(sid.as_str()), None] {
            let before = sent.borrow().len();
            cdp.call(method, json!({"targetId":"T"}), session).unwrap();
            assert!(sent.borrow()[before..]
                .iter()
                .any(|c| c["method"] == method && c["sessionId"].as_str() == session));
        }
    }
    cdp.call("Page.close", json!({}), Some(&sid)).unwrap();
    super::detach(&mut cdp, &sid);
    let before = sent.borrow().len();
    assert!(cdp
        .call("Target.activateTarget", json!({"targetId":"T"}), None)
        .is_err());
    assert!(!sent.borrow()[before..]
        .iter()
        .any(|c| c["method"] == "Target.activateTarget"));
}

#[cfg(feature = "playwright-tab-commands")]
#[test]
fn a_tab_action_does_not_authorize_a_later_activation_or_a_kept_tab_close() {
    let (mut cdp, sent) = tabs_client();
    cdp.call("Target.getTargets", json!({}), None).unwrap();
    let selected = cdp
        .select_playwright_tab(super::TabAction::Activate, "T", false)
        .unwrap();
    let (mut other, other_sent) = tabs_client();
    other.call("Target.getTargets", json!({}), None).unwrap();
    let before = other_sent.borrow().len();
    assert!(other.dispatch_playwright_tab(selected).is_err());
    assert_eq!(other_sent.borrow().len(), before);
    let selected = cdp
        .select_playwright_tab(super::TabAction::Activate, "T", false)
        .unwrap();
    cdp.dispatch_playwright_tab(selected).unwrap();
    assert!(forwarded(&sent, "Target.activateTarget", "T"));
    let before = sent.borrow().len();
    for (method, target) in [
        ("Target.activateTarget", "T"),
        ("Target.activateTarget", "OTHER"),
        ("Target.closeTarget", "V"),
    ] {
        let params = json!({"targetId":target});
        assert!(cdp.call(method, params.clone(), None).is_err());
        assert!(cdp.notify(method, params.clone(), None).is_err());
        assert!(cdp.call_batch(method, vec![params.clone(); 2], None).is_err());
    }
    assert!(!sent.borrow()[before..].iter().any(|c| matches!(
        c["method"].as_str(),
        Some("Target.activateTarget" | "Target.closeTarget")
    )));
}

#[cfg(feature = "playwright-tab-commands")]
#[test]
fn a_protected_close_checks_eligibility_before_and_after_selection() {
    for phase in ["selection", "dispatch"] {
        for change in [
            "missing URL",
            "missing origin",
            "missing loader",
            "child frame",
            "Seven UI",
            "vault",
            "different callback",
        ] {
            let url = "https://seven.sliccy.ai/os/callback.html";
            let (mut cdp, sent, _, frame) = close_probe(url);
            cdp.call("Target.getTargets", json!({}), None).unwrap();
            let select = |cdp: &mut Cdp| cdp.select_playwright_tab(super::TabAction::Close, "T", true);
            let selected = (phase == "dispatch").then(|| select(&mut cdp).unwrap());
            match change {
                "missing URL" => {
                    frame.borrow_mut().as_object_mut().unwrap().remove("url");
                }
                "missing origin" => {
                    frame.borrow_mut().as_object_mut().unwrap().remove("securityOrigin");
                }
                "missing loader" => {
                    frame.borrow_mut().as_object_mut().unwrap().remove("loaderId");
                }
                "child frame" => frame.borrow_mut()["parentId"] = json!("other"),
                "Seven UI" => frame.borrow_mut()["url"] = json!("https://seven.sliccy.ai/os/app"),
                "vault" => frame.borrow_mut()["securityOrigin"] = json!("https://vault.sliccy.ai"),
                _ if selected.is_none() => continue,
                _ => frame.borrow_mut()["url"] = json!("https://seven.sliccy.ai/os/callback.html?next"),
            }
            let refused = match selected {
                Some(token) => cdp.dispatch_playwright_tab(token).is_err(),
                None => select(&mut cdp).is_err(),
            };
            assert!(refused, "{phase}: {change}");
            assert!(!forwarded(&sent, "Target.closeTarget", "T"), "{phase}: {change}");
        }
    }
}

#[cfg(feature = "playwright-tab-commands")]
#[test]
fn a_selected_protected_callback_does_not_grant_activation_or_close_kept_tabs() {
    let (mut cdp, sent) = tabs_client();
    cdp.call("Target.getTargets", json!({}), None).unwrap();
    let before = sent.borrow().len();
    assert!(cdp
        .select_playwright_tab(super::TabAction::Activate, "C", true)
        .is_err());
    assert!(cdp.select_playwright_tab(super::TabAction::Close, "T", true).is_err());
    assert_eq!(sent.borrow().len(), before);
    let close = cdp.select_playwright_tab(super::TabAction::Close, "C", true).unwrap();
    cdp.dispatch_playwright_tab(close).unwrap();
    let probe_session = sent
        .borrow()
        .iter()
        .find_map(|c| (c["method"] == "Page.getFrameTree").then(|| c["sessionId"].as_str().unwrap().to_owned()))
        .unwrap();
    let before = sent.borrow().len();
    assert!(cdp.call("DOM.getDocument", json!({}), Some(&probe_session)).is_err());
    assert!(cdp.call("Browser.close", json!({}), None).is_err());
    for (method, tab) in [
        ("Target.closeTarget", "V"),
        ("Target.closeTarget", "O"),
        ("Target.activateTarget", "C"),
    ] {
        assert!(cdp.call(method, json!({"targetId":tab}), None).is_err());
        assert!(!sent.borrow()[before..].iter().any(|call| call["method"] == method));
    }
    assert!(!sent.borrow()[before..]
        .iter()
        .any(|c| matches!(c["method"].as_str(), Some("DOM.getDocument" | "Browser.close"))));
    let before_attach = sent.borrow().len();
    assert!(super::attach(&mut cdp, "C").is_err());
    assert!(!sent.borrow()[before_attach..]
        .iter()
        .any(|c| c["method"] == "Target.attachToTarget"));
    assert!(cdp.client_sessions.is_empty());
    assert!(!cdp.client_targets.contains("C") && !cdp.created_pages.contains("C"));
    let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
    assert!(!listed.to_string().contains("SECRETTITLE"));
    assert_eq!(
        sent.borrow()
            .iter()
            .filter(|call| call["method"] == "Target.closeTarget")
            .count(),
        1
    );
}

#[cfg(feature = "playwright-tab-commands")]
#[test]
fn a_tab_held_since_selection_is_not_dispatched() {
    let (mut cdp, sent) = tabs_client();
    cdp.call("Target.getTargets", json!({}), None).unwrap();
    let selected = cdp.select_playwright_tab(super::TabAction::Close, "T", false).unwrap();
    cdp.session_targets.insert("S-held".into(), "T".into());
    cdp.paused_documents.insert(("S-held".into(), "F".into()));
    let before = sent.borrow().len();
    assert!(cdp.dispatch_playwright_tab(selected).is_err());
    assert_eq!(sent.borrow().len(), before);
    assert!(!forwarded(&sent, "Target.closeTarget", "T"));
}

#[test]
fn a_direct_page_connection_can_only_focus_or_close_its_own_page() {
    let (mut cdp, sent) = tabs_with_reply(|call, result| {
        if call["method"] == "Target.getTargetInfo" && call["params"].get("targetId").is_none() {
            *result = json!({"targetInfo":tab_info("T")});
        }
        None
    });
    for method in ["Target.activateTarget", "Target.closeTarget"] {
        let result = cdp.call(method, json!({"targetId":"OTHER"}), None);
        assert!(!forwarded(&sent, method, "OTHER"), "{method}");
        assert!(result.is_err());
        cdp.call(method, json!({"targetId":"T"}), None).unwrap();
        assert!(forwarded(&sent, method, "T"));
    }
}

#[cfg(feature = "playwright-tab-commands")]
#[test]
fn foreground_dispatch_checks_the_current_root_after_a_loader_change() {
    let (mut cdp, sent, _, frame) = close_probe("https://ordinary.example/");
    cdp.call("Target.getTargets", json!({}), None).unwrap();
    let selected = cdp
        .select_playwright_tab(super::TabAction::Activate, "T", false)
        .unwrap();
    *frame.borrow_mut() = json!({"id":"F","url":"https://seven.sliccy.ai/doc","securityOrigin":"https://seven.sliccy.ai","loaderId":"NEXT"});
    let result = cdp.dispatch_playwright_tab(selected);
    assert!(!forwarded(&sent, "Target.activateTarget", "T"));
    assert!(result.is_err());
}

#[cfg(feature = "playwright-tab-commands")]
#[test]
fn close_dispatch_requires_one_inventory_entry_for_the_selected_tab() {
    let duplicate = std::rc::Rc::new(std::cell::Cell::new(false));
    let inject = duplicate.clone();
    let (mut cdp, sent) = tabs_with_reply(move |call, result| {
        if call["method"] == "Target.getTargets" && inject.get() {
            result["targetInfos"].as_array_mut().unwrap().push(tab_info("T"));
        }
        None
    });
    cdp.call("Target.getTargets", json!({}), None).unwrap();
    let selected = cdp.select_playwright_tab(super::TabAction::Close, "T", false).unwrap();
    duplicate.set(true);
    let result = cdp.dispatch_playwright_tab(selected);
    assert!(!forwarded(&sent, "Target.closeTarget", "T"));
    assert!(result.is_err());
}

#[test]
fn command_ownership_direct_page_close_uses_its_live_page() {
    let (mut cdp, sent, _, _) = close_probe("https://example.test/");
    cdp.call("Page.close", json!({}), None).unwrap();
    assert!(sent
        .borrow()
        .iter()
        .any(|c| c["method"] == "Page.close" && c.get("sessionId").is_none()));
}
