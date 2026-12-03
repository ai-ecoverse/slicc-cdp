fn recovery_fixture() -> (Cdp, std::rc::Rc<std::cell::RefCell<PopupState>>, String, String) {
    let info = own_info("https://example.test/", "ordinary");
    let frame = json!({"id":"T","loaderId":"OLD","url":info["url"],"securityOrigin":"https://example.test"});
    let state = own_state(info.clone(), PopupFrame::Frame(frame.clone()));
    let mut cdp = own_client_from(state.clone(), &info);
    let reply = cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap();
    let client = reply["sessionId"].as_str().unwrap().to_string();
    let guard = cdp.guards["T"].clone();
    for session in [&client, &guard] { recovery_event(&mut cdp, session, "Page.frameNavigated", json!({"frame":frame})); }
    (cdp, state, client, guard)
}

fn recovery_event(cdp: &mut Cdp, session: &str, method: &str, params: Value) {
    cdp.absorb(json!({"method":method,"sessionId":session,"params":params}));
}

fn recovery_audit(cdp: &mut Cdp, session: &str, visible: bool) {
    let mark = cdp.events().len();
    recovery_event(cdp, session, "Audits.issueAdded", json!({"issue":{"code":"MixedContentIssue"}}));
    assert_eq!(cdp.events()[mark..].iter().any(|e| e["method"] == "Audits.issueAdded"), visible);
}

#[test]
fn aborted_protected_navigation_restores_only_its_still_committed_ordinary_loader() {
    for outcome in ["abort", "204", "205", "lagging protected", "lagging sealed", "sealed child in tree", "commit during proof", "private read failed"] {
        let (mut cdp, state, client, guard) = recovery_fixture();
        let start = |loader| json!({"frameId":"T","loaderId":loader,"url":POPUP_SEVEN});
        let aborted = |id| json!({"requestId":id,"type":"Document","errorText":"net::ERR_ABORTED","canceled":true});
        recovery_event(&mut cdp, &guard, "Page.frameStartedNavigating", start("SUPERSEDED"));
        recovery_event(&mut cdp, &guard, "Page.frameStartedNavigating", start("PENDING"));
        recovery_event(&mut cdp, &guard, "Page.frameStoppedLoading", json!({"frameId":"T"}));
        recovery_event(&mut cdp, &guard, "Network.loadingFailed", aborted("SUPERSEDED"));
        recovery_event(&mut cdp, &client, "Network.loadingFailed", aborted("PENDING"));
        recovery_event(&mut cdp, &guard, "Network.loadingFailed", json!({"requestId":"PENDING","type":"Document","errorText":"net::ERR_BLOCKED_BY_CLIENT"}));
        recovery_event(&mut cdp, &guard, "Network.loadingFailed", json!({"requestId":"PENDING","type":"Document","errorText":"net::ERR_ABORTED","canceled":false}));
        recovery_audit(&mut cdp, &client, false);
        let frame = if outcome == "lagging sealed" { own_error_frame("ERROR", POPUP_SEVEN) }
            else { json!({"id":"T","loaderId":"PENDING","url":POPUP_SEVEN,"securityOrigin":"https://seven.sliccy.ai"}) };
        if outcome.starts_with("lagging") { state.borrow_mut().frame = PopupFrame::Frame(frame.clone()); }
        if outcome == "sealed child in tree" {
            let mut child = own_error_frame("CHILD", POPUP_SEVEN);
            child["id"] = json!("C");
            child["parentId"] = json!("T");
            state.borrow_mut().frame = PopupFrame::Tree(json!({"frameTree":{"frame":{"id":"T","loaderId":"OLD","url":"https://example.test/","securityOrigin":"https://example.test"},"childFrames":[{"frame":child}]}}));
        }
        if outcome == "private read failed" { state.borrow_mut().frame = PopupFrame::Error; }
        if outcome == "commit during proof" {
            cdp.ws = Box::new(Pending { inbox:VecDeque::new(), answer:|call| vec![
                json!({"sessionId":call["sessionId"],"method":"Page.frameNavigated","params":{"frame":own_error_frame("ERROR", POPUP_SEVEN)}}),
                json!({"id":call["id"],"result":{"frameTree":{"frame":{"id":"T","loaderId":"OLD","url":"https://example.test/","securityOrigin":"https://example.test"}}}}),
            ] });
        }
        if let Ok(status) = outcome.parse::<u16>() {
            recovery_event(&mut cdp, &guard, "Network.responseReceived", json!({"frameId":"T","loaderId":"PENDING","requestId":"PENDING","type":"Document","response":{"status":status,"url":POPUP_SEVEN}}));
        } else { recovery_event(&mut cdp, &guard, "Network.loadingFailed", aborted("PENDING")); }
        let ordinary = matches!(outcome, "abort" | "204" | "205");
        recovery_audit(&mut cdp, &client, ordinary);
        if ordinary {
            assert_eq!(cdp.documents["T"].loader_id, "OLD");
            assert_eq!(cdp.document_versions[&("T".into(), "T".into())], "OLD");
        } else if outcome.starts_with("lagging") {
            recovery_event(&mut cdp, &guard, "Page.frameNavigated", json!({"frame":frame}));
            recovery_audit(&mut cdp, &client, false);
        }
    }
}

#[test]
fn sealed_request_and_destination_response_have_different_release_evidence() {
    for (guard_first, redirected) in [(true, false), (false, false), (true, true)] {
        let (mut cdp, state, client, guard) = recovery_fixture();
        let sessions = if guard_first { [&guard, &client] } else { [&client, &guard] };
        let sealed = own_error_frame("ERROR", POPUP_SEVEN);
        state.borrow_mut().frame = PopupFrame::Frame(sealed.clone());
        for peer in sessions { recovery_event(&mut cdp, peer, "Page.frameNavigated", json!({"frame":sealed})); }
        let url = "https://example.test/destination";
        let request = |id, kind, loader| json!({"requestId":id,"loaderId":loader,"frameId":"T","type":kind,"documentURL":url,"request":{"url":url,"method":"POST","postData":"sealed-form","headers":{"X-Source":"sealed-form"}}});
        let destination_request = |cdp: &mut Cdp, peer: &str| {
            let mut doc = request("NEXT", "Document", "NEXT");
            if redirected { doc["redirectResponse"] = json!({"status":302,"url":"https://example.test/redirect"}); }
            recovery_event(cdp, peer, "Network.requestWillBeSent", doc);
        };
        for peer in sessions { recovery_event(&mut cdp, peer, "Network.requestWillBeSent", request("source", "XHR", "ERROR")); }
        destination_request(&mut cdp, sessions[0]);
        let mark = cdp.events().len();
        let extra = |cdp: &mut Cdp, id| recovery_event(cdp, &client, "Network.responseReceivedExtraInfo", json!({"requestId":id,"statusCode":200,"headers":{"X-Response":"destination-header"}}));
        let body = |cdp: &mut Cdp, id| cdp.call("Network.getResponseBody", json!({"requestId":id}), Some(&client));
        extra(&mut cdp, "NEXT");
        assert!(body(&mut cdp, "NEXT").is_err());
        let frame = json!({"id":"T","loaderId":"NEXT","url":url,"securityOrigin":"https://example.test"});
        state.borrow_mut().frame = PopupFrame::Frame(frame.clone());
        state.borrow_mut().popup = own_info(url, "destination-body");
        recovery_event(&mut cdp, sessions[0], "Page.frameNavigated", json!({"frame":frame}));
        extra(&mut cdp, "NEXT");
        assert!(body(&mut cdp, "NEXT").is_err());
        recovery_audit(&mut cdp, &client, false);
        assert!(!serde_json::to_string(&cdp.events()[mark..]).unwrap().contains("destination-header"));
        destination_request(&mut cdp, sessions[1]);
        recovery_event(&mut cdp, sessions[1], "Page.frameNavigated", json!({"frame":frame}));
        extra(&mut cdp, "source");
        assert!(!serde_json::to_string(&cdp.events()[mark..]).unwrap().contains("destination-header"));
        extra(&mut cdp, "NEXT");
        assert_eq!(serde_json::to_string(&cdp.events()[mark..]).unwrap().contains("destination-header"), !redirected);
        assert!(body(&mut cdp, "NEXT").unwrap()["body"].as_str().unwrap().contains("destination-body"));
        assert!(body(&mut cdp, "source").is_err());
        recovery_event(&mut cdp, &client, "Network.requestWillBeSentExtraInfo", json!({"requestId":"NEXT","headers":{"X-Source":"sealed-form"}}));
        assert!(cdp.call("Network.getRequestPostData", json!({"requestId":"NEXT"}), Some(&client)).is_err());
        assert!(!serde_json::to_string(cdp.events()).unwrap().contains("sealed-form"));
        let mut later = frame;
        later["loaderId"] = json!("LATER");
        state.borrow_mut().frame = PopupFrame::Frame(later.clone());
        for peer in sessions { recovery_event(&mut cdp, peer, "Page.frameNavigated", json!({"frame":later})); }
        assert!(body(&mut cdp, "NEXT").is_ok());
        assert!(body(&mut cdp, "source").is_err());
        assert!(cdp.call("Network.getRequestPostData", json!({"requestId":"NEXT"}), Some(&client)).is_err());
    }
}

#[test]
fn ordinary_commit_does_not_release_an_unmatched_document_request() {
    for mismatch in ["frameId", "requestId", "loaderId", "type", "url"] {
        let (mut cdp, state, client, guard) = recovery_fixture();
        let sealed = own_error_frame("ERR", POPUP_SEVEN);
        let url = "https://example.test/next";
        let mut request = json!({"requestId":"NEXT","loaderId":"NEXT","frameId":"T","type":"Document","request":{"url":url}});
        if mismatch == "url" { request["request"]["url"] = json!("https://example.test/other"); } else { request[mismatch] = json!("other"); }
        state.borrow_mut().frame = PopupFrame::Frame(sealed.clone());
        for peer in [&client, &guard] { recovery_event(&mut cdp, peer, "Page.frameNavigated", json!({"frame":sealed})); }
        for peer in [&client, &guard] { recovery_event(&mut cdp, peer, "Network.requestWillBeSent", request.clone()); }
        let next = json!({"id":"T","loaderId":"NEXT","url":url,"securityOrigin":"https://example.test"});
        state.borrow_mut().frame = PopupFrame::Frame(next.clone());
        for peer in [&client, &guard] { recovery_event(&mut cdp, peer, "Page.frameNavigated", json!({"frame":next})); }
        let params = json!({"requestId":request["requestId"]});
        assert!(cdp.call("Network.getResponseBody", params.clone(), Some(&client)).is_err(), "{mismatch}");
        let mark = cdp.events().len();
        recovery_event(&mut cdp, &client, "Network.responseReceivedExtraInfo", params);
        assert_eq!(cdp.events().len(), mark, "{mismatch}");
    }
}

#[test]
fn network_and_intercepted_fetch_sightings_invalidate_private_absence() {
    for (method, params) in [("Network.responseReceived", json!({"frameId":"ALIAS","type":"XHR","requestId":"N"})),
        ("Fetch.requestPaused", json!({"frameId":"ALIAS","requestId":"I","resourceType":"XHR","request":{"method":"GET","url":"https://example.test/"}}))] {
        let (mut cdp, _, client, _) = recovery_fixture();
        for id in ["REMOTE", "ALIAS"] { cdp.targets.check_absence(id, "REMOTE", "T").set(true); }
        assert!(cdp.targets.absent_from("ALIAS", "T"));
        recovery_event(&mut cdp, &client, method, params);
        for id in ["ALIAS", "REMOTE"] { assert!(!cdp.targets.absent_from(id, "T")); }
    }
}
