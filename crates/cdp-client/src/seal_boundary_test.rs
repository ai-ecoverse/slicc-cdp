#[test]
fn boundary_ordinary_diagnostics_remain_specific() {
    let mut cdp = error_page_client();
    for (method, session) in [("Browser.getVersion", None), ("Page.enable", Some("unobserved"))] {
        cdp.call_replies.insert(42, json!({"id":42,"error":{"message":"fixture diagnostic"}}));
        assert_eq!(cdp.raw_reply(method, 42, session, DOCUMENT_CHECK, false).unwrap_err(), format!("{method}: fixture diagnostic\n"));
    }
    let id = cdp.start_navigation(json!({"url":POPUP_ORDINARY}), Some("S")).unwrap();
    cdp.absorb(json!({"id":id,"error":{"message":"fixture navigation"}}));
    assert_eq!(cdp.poll_navigation(id).unwrap().unwrap_err(), "Page.navigate: fixture navigation\n");
}

#[test]
fn boundary_only_navigation_destinations_are_admitted() {
    let mut cdp = boundary_fixture();
    let mut ordinary = error_page_client();
    for url in ["https://example.test/", "http://example.test/", "about:blank", "data:,fixture", "blob:https://example.test/id", "file:///fixture", "about:version"] {
        let params = json!({"url":url});
        assert!(cdp.sealed_method_allowed("Page.navigate", &params), "{url}");
        assert_eq!(cdp.admit("Page.navigate", &params, Some("S")), ordinary.admit("Page.navigate", &params, Some("S")), "{url}");
    }
    for url in ["javascript:", "  JaVa\tScRiPt:\n ", "about:srcdoc", "aBouT:sRcDoC#part", "about:blank?query", "about:blank#part"] {
        assert!(!cdp.sealed_method_allowed("Page.navigate", &json!({"url":url})), "{url}");
    }
}

#[test]
fn boundary_backend_diagnostic_across_commits() {
    let method = "Page.stopLoading";
    let error = json!({"message":"ordinary diagnostic"});
    let ordinary = json!({"id":"F","loaderId":"L2","url":POPUP_ORDINARY,"securityOrigin":"https://example.test"});
    for guarded in [false, true] {
        for sealed in [false, true] {
            let mut cdp = error_page_client();
            if guarded { observe_document(&mut cdp); }
            let source = cdp.reply_document(Some("S"));
            if sealed { error_commit(&mut cdp, POPUP_SEVEN, "://"); }
            cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":ordinary}}));
            let message = cdp.backend_error(method, &error, Some("S"), &source);
            let expected = if guarded || sealed { "CDP error" } else { "ordinary diagnostic" };
            assert_eq!(message, format!("{method}: {expected}\n"), "guarded={guarded} sealed={sealed}");
        }
    }
}

#[test]
fn boundary_protected_commit_invalidates_a_diagnostic_after_recovery() {
    for (url, origin) in [(POPUP_SEVEN,"https://seven.sliccy.ai"), ("about:blank","https://seven.sliccy.ai")] {
        let mut cdp = error_page_client();
        let source = cdp.reply_document(Some("S"));
        for (loader, url, origin) in [("LP",url,origin), ("L2",POPUP_ORDINARY,"https://example.test")] {
            cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","loaderId":loader,"url":url,"securityOrigin":origin}}}));
        }
        assert_eq!(cdp.backend_error("Page.stopLoading", &json!({"message":"fixture"}), Some("S"), &source), "Page.stopLoading: CDP error\n");
    }
}

#[test]
fn boundary_mixed_events_follow_their_frame() {
    let mut cdp = error_page_client();
    let mut child = own_error_frame("C1", POPUP_SEVEN);
    child["id"] = json!("C");
    child["parentId"] = json!("F");
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":child}}));
    for (frame, visible) in [("F", true), ("C", false)] {
        for method in ["Network.responseReceived", "Network.requestWillBeSent", "Page.javascriptDialogOpening"] {
            let count = cdp.events().len();
            cdp.publish_event(json!({"method":method,"sessionId":"S","params":{"frameId":frame,"type":"Script"}}));
            assert_eq!(cdp.events().len(), count + usize::from(visible), "{frame} {method}");
        }
    }
    let count = cdp.events().len();
    cdp.absorb(json!({"method":"Runtime.executionContextsCleared","sessionId":"S","params":{}}));
    assert_eq!(cdp.events().len(), count);
}

#[test]
fn boundary_ordinary_child_commit_does_not_retire_a_route() {
    let mut cdp = error_page_client();
    boundary_pause(&mut cdp);
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"C","parentId":"F","loaderId":"C1","url":POPUP_ORDINARY,"securityOrigin":"https://example.test"}}}));
    let calls = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = calls.clone();
    cdp.set_decider("S", Some(Box::new(move |_| { seen.set(seen.get() + 1); crate::fetch::Decision::default() })));
    assert_eq!(calls.get(), 1);
}

#[test]
fn boundary_detached_seal_needs_a_later_guard_commit_and_tree() {
    let mut cdp = error_page_client();
    observe_document(&mut cdp);
    let frame = |loader: &str| json!({"id":"F","loaderId":loader,"url":"https://example.test/","securityOrigin":"https://example.test"});
    let commit = |cdp: &mut Cdp, session: &str, frame: Value| cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":session,"params":{"frame":frame}}));
    commit(&mut cdp, "G", frame("L1"));
    cdp.session_targets.insert("P".into(), "T".into());
    let mut failed = own_error_frame("LE", POPUP_SEVEN);
    failed["id"] = json!("F");
    commit(&mut cdp, "P", failed);
    cdp.forget_session("P");
    assert!(cdp.sealed_session("S"));
    assert!(cdp.verify_document_order(&json!({"frameTree":{"frame":frame("L1")}}), Some("G")).is_err());
    commit(&mut cdp, "G", frame("L2"));
    cdp.verify_document_order(&json!({"frameTree":{"frame":frame("L2")}}), Some("G")).unwrap();
    assert!(!cdp.sealed_session("S"));
}

#[test]
fn boundary_fresh_ordinary_error_renderer_tree_is_readable() {
    let mut cdp = error_page_client();
    let frame = |loader: &str| json!({"id":"C","parentId":"F","loaderId":loader,"url":POPUP_ERROR,"securityOrigin":"://","unreachableUrl":POPUP_ORDINARY});
    cdp.targets.insert("C".into(), json!({"targetId":"C","type":"iframe","parentFrameId":"F","url":POPUP_ORDINARY}));
    cdp.guards.insert("C".into(), "CG".into());
    cdp.guard_sessions.insert("CG".into());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"CG","params":{"frame":frame("C1")}}));
    cdp.ws = Box::new(Pending { inbox: VecDeque::new(), answer: |call| vec![json!({"id":call["id"],"result":{"frameTree":{"frame":{"id":"C","parentId":"F","loaderId":"C2","url":POPUP_ERROR,"securityOrigin":"://","unreachableUrl":POPUP_ORDINARY}}}})] });
    let fresh = cdp.raw_call("Page.getFrameTree", json!({}), Some("CG"), DOCUMENT_CHECK).unwrap();
    assert_eq!(fresh["frameTree"]["frame"], frame("C2"));
    assert!(!cdp.unchecked_document("C"));
}

#[test]
fn boundary_root_assembly_matches_the_document_vectors() {
    let rows = slicc_browsers::protected::vectors();
    let mut cdp = error_page_client();
    cdp.guard = crate::protected::Protected::new(&rows.origins.iter().map(String::as_str).collect::<Vec<_>>());
    for row in rows.targets.into_iter().chain(rows.frames) {
        let info = json!({"targetId":"T","url":row.url,"type":row.kind});
        if row.origin_read.as_deref() == Some("failed") { cdp.failed_origin_reads.insert("T".into()); } else { cdp.failed_origin_reads.clear(); }
        let failed = cdp.failed_origin_reads.contains("T");
        let no_doc = cdp.document_class_for(&info, None);
        if failed && !cdp.guard.url(&row.url) {
            assert!(no_doc.sealed, "failed read without replacement document: {row:?}");
            let mut changed = info.clone();
            changed["url"] = json!("https://example.test/later-listing");
            assert_eq!(cdp.document_class_for(&changed, None), no_doc, "failed read before listing change: {row:?}");
        } else {
            assert_eq!(no_doc, cdp.root_class(&info, None, None, None, None), "listing without document facts: {row:?}");
        }
        let class = cdp.root_class(&info, row.document_url.as_deref(), row.unreachable_url.as_deref(), row.security_origin.as_deref(), row.context_origin.as_deref());
        assert_eq!((class.protected, class.sealed), (row.protected, row.sealed.unwrap_or(false)), "{row:?}");
        if let Some(role) = &row.role { assert_eq!(serde_json::to_value(class.role).unwrap(), role.as_str(), "{row:?}"); }
        if row.origin.is_some() { assert_eq!(class.origin, row.origin, "{row:?}"); }
    }
}

fn boundary_fixture() -> Cdp {
    let mut cdp = error_page_client();
    error_commit(&mut cdp, POPUP_SEVEN, "://");
    cdp
}

#[test]
fn boundary_backend_error_needs_document_provenance() {
    let mut cdp = boundary_fixture();
    cdp.call_replies.insert(42, json!({"id":42,"error":{"message":"fixture diagnostic"}}));
    let error = cdp.raw_reply("Page.enable", 42, Some("S"), DOCUMENT_CHECK, false).unwrap_err();
    assert_eq!(error, cdp.refusal());
    let id = cdp.start_navigation(json!({"url":POPUP_ORDINARY}), Some("S")).unwrap();
    cdp.absorb(json!({"id":id,"error":{"message":"fixture diagnostic"}}));
    assert_eq!(cdp.poll_navigation(id).unwrap().unwrap_err(), cdp.refusal());
}

#[test]
fn boundary_page_and_network_notifications_are_projected_or_withheld() {
    let mut cdp = boundary_fixture();
    for method in ["Page.javascriptDialogOpening", "Network.webSocketFrameReceived"] {
        let count = cdp.events().len();
        cdp.publish_event(json!({"sessionId":"S","method":method,"params":{}}));
        assert_eq!(cdp.events().len(), count, "{method}");
    }
    cdp.publish_event(json!({"sessionId":"S","method":"Page.lifecycleEvent","params":{"frameId":"F","loaderId":"L","name":"load","timestamp":1,"extra":"fixture"}}));
    let params = &cdp.events().last().unwrap()["params"];
    assert_eq!(params["frameId"], "F");
    assert!(params.get("extra").is_none());
    cdp.publish_event(json!({"method":"Network.responseReceived","sessionId":"S","params":{"requestId":"r","type":"Document","response":{"url":"https://example.test/","status":200,"headers":{"Fixture":"value"}}}}));
    let response = &cdp.events().last().unwrap()["params"]["response"];
    assert_eq!(response["status"], 200);
    assert!(response.get("headers").is_none());
    cdp.publish_event(json!({"method":"Network.loadingFailed","sessionId":"S","params":{"requestId":"r","timestamp":1,"errorText":"fixture diagnostic"}}));
    assert_eq!(cdp.events().last().unwrap()["params"], json!({"requestId":"r","timestamp":1}));
}

fn boundary_pause(cdp: &mut Cdp) {
    cdp.absorb(json!({"sessionId":"S","method":"Fetch.requestPaused","params":{"requestId":"r","resourceType":"Other","request":{"url":"https://example.test/","method":"GET"}}}));
}

#[test]
fn boundary_interception_keeps_receipt_and_delivery_in_one_document() {
    let mut cdp = boundary_fixture();
    boundary_pause(&mut cdp);
    assert!(cdp.paused.is_empty());
    cdp.set_decider("S", Some(Box::new(|_| panic!("sealed pause reached an installed decider"))));
    boundary_pause(&mut cdp);
    assert!(!cdp.handed.contains_key(&("S".into(), "r".into())));
    let mut cdp = error_page_client();
    boundary_pause(&mut cdp);
    assert_eq!(cdp.paused.len(), 1);
    error_commit(&mut cdp, POPUP_SEVEN, "://");
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","loaderId":"L2","url":"https://example.test/","securityOrigin":"https://example.test"}}}));
    cdp.set_decider("S", Some(Box::new(|_| panic!("delivery crossed documents"))));
    assert!(cdp.paused.is_empty());
}

#[test]
fn boundary_pending_root_applies_to_target_peers() {
    let mut cdp = error_page_client();
    observe_document(&mut cdp);
    cdp.session_targets.insert("P".into(), "T".into());
    error_commit(&mut cdp, POPUP_SEVEN, "://");
    let count = cdp.events().len();
    cdp.publish_event(json!({"method":"Log.entryAdded","sessionId":"P","params":{}}));
    assert_eq!(cdp.events().len(), count);
}

#[test]
fn boundary_same_document_notice_cannot_replace_a_lagging_sealed_commit() {
    let mut cdp = error_page_client();
    observe_document(&mut cdp);
    cdp.session_targets.insert("P".into(), "T".into());
    let mut failed = own_error_frame("error-loader", POPUP_SEVEN);
    failed["id"] = json!("F");
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":failed}}));
    cdp.absorb(json!({"method":"Page.navigatedWithinDocument","sessionId":"P","params":{"frameId":"F","url":"https://example.test/#fragment"}}));
    for peer in ["S", "P"] {
        let mark = cdp.events().len();
        cdp.absorb(json!({"method":"Log.entryAdded","sessionId":peer,"params":{"entry":{"text":"replay"}}}));
        assert_eq!(cdp.events().len(), mark, "{peer}");
    }
}

#[test]
fn boundary_navigation_to_a_protected_root_withholds_replay_before_commit() {
    let mut cdp = error_page_client();
    observe_document(&mut cdp);
    cdp.absorb(json!({"method":"Page.frameStartedNavigating","sessionId":"G","params":{"frameId":"F","loaderId":"new","url":POPUP_SEVEN}}));
    let notifications = [
        json!({"method":"Audits.issueAdded","sessionId":"S","params":{"issue":{"code":"MixedContentIssue"}}}),
        json!({"method":"Runtime.executionContextCreated","sessionId":"S","params":{"context":{"id":3,"auxData":{"frameId":"F"}}}}),
        json!({"method":"Log.entryAdded","sessionId":"S","params":{"entry":{"source":"network","text":"fixture"}}}),
    ];
    let mark = cdp.events().len();
    for event in &notifications { cdp.absorb(event.clone()); }
    assert_eq!(cdp.events().len(), mark);
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"G","params":{"frame":{"id":"F","loaderId":"new","url":POPUP_ORDINARY,"securityOrigin":"https://example.test"}}}));
    let mark = cdp.events().len();
    for event in &notifications { cdp.absorb(event.clone()); }
    assert_eq!(&cdp.events()[mark..], &notifications);
}

#[test]
fn boundary_origin_failure_survives_unrelated_changes_and_incomplete_reads() {
    let mut cdp = Cdp::from_transport(Box::new(Pending { inbox:VecDeque::new(), answer: |call| if call["id"] != 1 { vec![json!({"id":call["id"],"result":{"frameTree":{"frame":{"id":"F","loaderId":"L","url":"about:blank","securityOrigin":""}}}})] } else { vec![
        json!({"method":"Page.frameAttached","sessionId":"OTHER","params":{"frameId":"other-child"}}),
        json!({"id":call["id"],"error":{"message":"no tree"}}),
    ] } }));
    cdp.targets.insert("T".into(), own_info("about:blank", "fixture"));
    cdp.guards.insert("T".into(), "G".into());
    cdp.guard_sessions.insert("G".into());
    assert!(cdp.raw_exchange("Page.getFrameTree", json!({}), Some("G"), DOCUMENT_CHECK, false).is_err());
    assert!(cdp.failed_origin_reads.contains("T"));
    cdp.targets.insert("T".into(), own_info(POPUP_ORDINARY, "changed"));
    assert!(cdp.sealed_class("T").is_some());
    let _ = cdp.raw_exchange("Page.getFrameTree", json!({}), Some("G"), DOCUMENT_CHECK, false);
    assert!(cdp.failed_origin_reads.contains("T"));
}

#[test]
fn boundary_lagging_error_tree_cannot_replace_a_commit() {
    let mut cdp = Cdp::from_transport(Box::new(Pending { inbox:VecDeque::new(), answer: |call| vec![
        json!({"method":"Page.frameNavigated","sessionId":"G","params":{"frame":own_error_frame("new", POPUP_SEVEN)}}),
        json!({"id":call["id"],"result":{"frameTree":{"frame":own_error_frame("old", POPUP_ORDINARY)}}}),
    ] }));
    cdp.targets.insert("T".into(), own_info(POPUP_ERROR, "fixture"));
    cdp.guards.insert("T".into(), "G".into());
    cdp.guard_sessions.insert("G".into());
    cdp.main_commit("G", &own_error_frame("old", POPUP_ORDINARY));
    let _ = cdp.refresh("T", DOCUMENT_CHECK);
    assert_eq!(cdp.documents["T"].loader_id, "new");
    assert!(cdp.sealed_class("T").is_some());
}

#[test]
fn boundary_history_projects_each_structured_entry_or_refuses() {
    let mut cdp = error_page_client();
    for key in ["url", "userTypedURL"] {
        let mut entry = json!({"id":1,"url":POPUP_ORDINARY,"userTypedURL":POPUP_ORDINARY,"title":"fixture"});
        entry[key] = json!("not a URL");
        let result = cdp.after("Page.getNavigationHistory", &json!({}), Some("S"), json!({"currentIndex":1,"entries":[entry,{"url":POPUP_ORDINARY}]})).unwrap();
        let projected = &result["entries"][0];
        assert_eq!(projected["url"], "about:blank");
        assert_eq!(projected["userTypedURL"], "about:blank");
        assert_eq!(projected["title"], "");
    }
    for invalid in [json!({}),json!({"currentIndex":1,"entries":[]}),json!({"currentIndex":0,"entries":[{"url":0}]}),json!({"currentIndex":0,"entries":[{"url":POPUP_ORDINARY,"userTypedURL":false}]})] {
        assert!(cdp.after("Page.getNavigationHistory", &json!({}), Some("S"), invalid).is_err());
    }
}

#[test]
fn boundary_nested_resource_node_needs_no_redundant_parent_id() {
    let mut cdp = error_page_client();
    let tree = json!({"frameTree":{"frame":{"id":"F","url":"https://example.test/","securityOrigin":"https://example.test"},"childFrames":[{"frame":own_error_frame("L", POPUP_SEVEN),"resources":[{"url":"https://example.test/asset"}]}]}});
    let projected = cdp.after("Page.getResourceTree", &json!({}), Some("S"), tree).unwrap();
    assert_eq!(projected["frameTree"]["childFrames"][0]["resources"], json!([]));
}

#[test]
fn boundary_reload_admission_distinguishes_script_parameter() {
    let mut cdp = boundary_fixture();
    assert!(cdp.admit("Page.reload", &json!({}), Some("S")).is_ok());
    assert!(cdp.admit("Page.reload", &json!({"scriptToEvaluateOnLoad":""}), Some("S")).is_err());
}

#[test]
fn boundary_changed_probe_listing_needs_fresh_root() {
    let info = own_info(POPUP_ERROR, "first");
    let state = own_state(info.clone(), PopupFrame::Frame(own_error_frame("old", POPUP_SEVEN)));
    let mut cdp = own_client_from(state.clone(), &info);
    cdp.call("Target.getTargets", json!({}), None).unwrap();
    assert!(cdp.documents["T"].probed);
    let changed = own_info("https://example.test/", "second");
    state.borrow_mut().popup = changed.clone();
    state.borrow_mut().frame = PopupFrame::Silent;
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":changed}}));
    cdp.session_targets.insert("S".into(), "T".into());
    assert!(cdp.content_blocked("S"));
    state.borrow_mut().frame = PopupFrame::Frame(json!({"id":"T","loaderId":"next","url":changed["url"],"securityOrigin":"https://example.test"}));
    let result = cdp.call("Target.getTargetInfo", json!({"targetId":"T"}), None).unwrap();
    assert_eq!(result["targetInfo"]["title"], "second");
}

#[test]
fn boundary_mixed_page_withholds_catalog_events_even_from_ordinary_frames() {
    let mut cdp = error_page_client();
    let mut child = own_error_frame("C1", POPUP_SEVEN);
    child["id"] = json!("C");
    child["parentId"] = json!("F");
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":child}}));
    let count = cdp.events().len();
    cdp.absorb(json!({"method":"DOM.documentUpdated","sessionId":"S","params":{}}));
    assert_eq!(cdp.events().len(), count);
    for frame in ["F", "C"] {
        let count = cdp.events().len();
        cdp.absorb(json!({"method":"Runtime.executionContextCreated","sessionId":"S","params":{"context":{"id":1,"origin":"https://example.test","name":"","auxData":{"frameId":frame,"isDefault":true}}}}));
        assert_eq!(cdp.events().len(), count);
    }
}
