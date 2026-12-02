#[test]
fn sealed_after_restore_is_attachable_listed_and_closable() {
    for (failed, origin) in [(POPUP_SEVEN, "https://seven.sliccy.ai"), ("https://vault.sliccy.ai/private", "https://vault.sliccy.ai"), ("http://[", "about:blank")] {
        let info = popup_info(failed, "private");
        let frame = popup_error_frame(failed);
        let mut cdp = popup_client(info.clone(), PopupFrame::Frame(frame.clone()));
        cdp.session_targets.insert("W".into(), "P".into());
        cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"W","params":{"type":"BackForwardCacheRestore","frame":{"id":"P","loaderId":"real","url":POPUP_SEVEN,"securityOrigin":"https://seven.sliccy.ai"}}}));
        assert!(cdp.is_protected_target("P"));
        cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"W","params":{"frame":frame}}));
        assert!(!cdp.is_protected_target("P"), "{failed}");
        let reply = cdp.call("Target.attachToTarget", json!({"targetId":"P","flatten":true}), None).unwrap();
        let session = reply["sessionId"].as_str().unwrap();
        let list = cdp.call("Target.getTargets", json!({}), None).unwrap();
        let tab = list["targetInfos"].as_array().unwrap().iter().find(|i| i["targetId"] == "P").unwrap();
        assert_eq!(tab["url"], origin);
        assert_eq!(tab["title"], origin);
        for method in ["Page.captureScreenshot", "Page.printToPDF", "Page.startScreencast", "DOM.getDocument", "Input.insertText"] {
            assert!(cdp.call(method, json!({}), Some(session)).is_err(), "{method}");
        }
        assert!(cdp.call("Page.reload", json!({}), Some(session)).is_ok());
        assert!(cdp.call("Target.closeTarget", json!({"targetId":"P"}), None).is_ok());
    }
}

#[test]
fn sealed_child_is_withheld_and_reclassified_by_its_next_read() {
    let info = json!({"targetId":"P","type":"iframe","url":POPUP_ERROR,"parentFrameId":"O"});
    let state = own_state(info.clone(), PopupFrame::Frame(popup_error_frame(POPUP_SEVEN)));
    let mut cdp = own_client_from(state.clone(), &info);
    let listing = cdp.call("Target.getTargets", json!({}), None).unwrap();
    assert!(listing["targetInfos"].as_array().unwrap().iter().all(|i| i["targetId"] != "P"));
    assert!(cdp.call("Target.attachToTarget", json!({"targetId":"P","flatten":true}), None).is_err());
    let mut ordinary = popup_error_frame(POPUP_ORDINARY);
    ordinary["loaderId"] = json!("L2");
    state.borrow_mut().frame = PopupFrame::Frame(ordinary);
    let listing = cdp.call("Target.getTargets", json!({}), None).unwrap();
    assert!(listing["targetInfos"].as_array().unwrap().iter().any(|i| i["targetId"] == "P"));
}

#[test]
fn sealed_metadata_hides_unparseable_page_and_network_urls() {
    let failed = "http://[/sample-path?q=sample#sample-fragment";
    let mut cdp = error_page_client_url(failed);
    let mark = cdp.events().len();
    error_commit(&mut cdp, failed, "://");
    cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":"S","params":{"requestId":"r","request":{"url":"https://example.test/"},"documentURL":failed,"urlFragment":"#sample-fragment"}}));
    let events = &cdp.events()[mark..];
    let commit = events.iter().find(|e| e["method"] == "Page.frameNavigated").unwrap();
    assert_eq!(commit["params"]["frame"]["unreachableUrl"], "about:blank");
    assert!(events.iter().all(|e| !e.to_string().contains("sample")));
    let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
    let tab = listed["targetInfos"].as_array().unwrap().iter().find(|i| i["targetId"] == "T").unwrap();
    assert_eq!(tab["url"], "about:blank");
    assert_eq!(tab["title"], "about:blank");
}

#[test]
fn sealed_filters_existing_subscriptions_and_refuses_new_content_subscriptions() {
    let info = own_info("https://example.test/", "ordinary");
    let state = own_state(info.clone(), PopupFrame::Frame(json!({"id":"T","loaderId":"L0","url":info["url"],"securityOrigin":"https://example.test"})));
    let mut cdp = own_client_from(state.clone(), &info);
    let attached = cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap();
    let session = attached["sessionId"].as_str().unwrap();
    for method in ["Runtime.enable", "Log.enable", "Network.enable", "DOM.enable", "Accessibility.enable"] {
        cdp.call(method, json!({}), Some(session)).unwrap();
    }
    let mark = cdp.events().len();
    cdp.absorb(json!({"sessionId":session,"method":"DOM.documentUpdated","params":{}}));
    assert!(cdp.events()[mark..].iter().any(|e| e["method"] == "DOM.documentUpdated"));
    let guard = cdp.guards["T"].clone();
    let frame = own_error_frame("L1", POPUP_SEVEN);
    state.borrow_mut().frame = PopupFrame::Frame(frame.clone());
    cdp.absorb(json!({"sessionId":guard,"method":"Page.frameNavigated","params":{"frame":frame}}));
    for method in ["Runtime.enable", "Log.enable", "Network.enable"] {
        assert!(cdp.call(method, json!({}), Some(session)).is_err(), "{method}");
    }
    for method in ["Accessibility.nodesUpdated", "Debugger.scriptParsed", "Runtime.bindingCalled", "DOM.documentUpdated", "Media.playerEventsAdded", "Runtime.executionContextsCleared", "Log.entryAdded"] {
        let mark = cdp.events().len();
        cdp.absorb(json!({"sessionId":session,"method":method,"params":{"payload":"sample"}}));
        assert_eq!(cdp.events().len(), mark, "{method}");
    }
}

#[test]
fn sealed_failed_origin_read_retries_without_holding_the_page() {
    for url in ["about:blank", "about:srcdoc", ""] {
        for failure in [PopupFrame::Silent, PopupFrame::Error] {
            let info = own_info(url, "private");
            let state = own_state(info.clone(), failure);
            let mut cdp = own_client_from(state.clone(), &info);
            cdp.session_targets.insert("S".into(), "T".into());
            assert!(cdp.content_blocked("S"), "{url:?}");
            let attached = cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap();
            assert!(cdp.content_blocked(attached["sessionId"].as_str().unwrap()));
            assert!(cdp.call("Target.closeTarget", json!({"targetId":"T"}), None).is_ok());
            for (method, params) in [("Runtime.evaluate", json!({"expression":"0"})), ("Page.captureScreenshot", json!({})), ("Input.insertText", json!({"text":"a"}))] {
                assert!(cdp.call(method, params, Some("S")).is_err(), "{url:?} {method}");
            }
            assert!(cdp.call_batch("DOM.describeNode", vec![json!({"nodeId":1}); 2], Some("S")).is_err());
            assert!(cdp.call("Page.navigate", json!({"url":"https://example.test/"}), Some("S")).is_ok());
            let listed = cdp.call("Target.getTargetInfo", json!({"targetId":"T"}), None).unwrap();
            assert_ne!(listed["targetInfo"]["title"], "private");
            state.borrow_mut().frame = PopupFrame::Frame(json!({"id":"T","loaderId":"L","url":url,"securityOrigin":"https://example.test"}));
            assert!(cdp.call("Runtime.evaluate", json!({"expression":"0"}), Some("S")).is_ok());
            assert!(!cdp.content_blocked("S"));
        }
    }
}
