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
fn locked_tree_reads_project_the_measured_root_and_each_descendant() {
    for sealed in [true, false] {
        let mut root = frame("MAIN", ORDINARY, ORDINARY_ORIGIN, "root-name", "L0");
        if sealed {
            root["url"] = json!(POPUP_ERROR);
            root["securityOrigin"] = json!("://");
            root["unreachableUrl"] = json!(VAULT);
        }
        let child = |id: &str, parent: &str, url: &str, origin: &str, name: &str| {
            let mut f = frame(id, url, origin, name, id);
            f["parentId"] = json!(parent);
            f
        };
        let public = json!({"type":"Script","url":"https://ordinary.example/app.js"});
        let mut resources = vec![public.clone()];
        for kind in ["Document", "Image", "Script", "Other"] { resources.push(json!({"type":kind,"url":VAULT})); }
        let tree = json!({"frame":root,"resources":[public],"childFrames":[
            {"frame":child("PLAIN", "MAIN", ORDINARY, ORDINARY_ORIGIN, "plain-name"),"resources":resources,
             "childFrames":[{"frame":child("GRAND", "PLAIN", ORDINARY, ORDINARY_ORIGIN, "ordinary name"),"resources":[]}]},
            {"frame":child("PROT", "MAIN", VAULT, VAULT_ORIGIN, CARRIER_MARK),"resources":[public]}]});
        let (mut cdp, state) = measured_carrier_cdp(tree.clone());
        cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"G","params":{"frame":root}}));
        cdp.record_frames(&json!({"frameTree":tree}), "G");
        assert!(cdp.document_locked("S"));
        for method in ["Page.getFrameTree", "Page.getResourceTree"] {
            let before = state.borrow().tree_serves;
            assert_refused(cdp.call(method, json!({"depth":1}), Some("S")));
            assert_eq!(state.borrow().tree_serves, before);
            let result = cdp.call(method, json!({}), Some("S")).unwrap();
            let tree = &result["frameTree"];
            let mut expected = json!({"id":"MAIN","loaderId":"L0","url":ORDINARY,"securityOrigin":ORDINARY_ORIGIN,"mimeType":"text/html","name":"root-name"});
            if sealed { expected = json!({"id":"MAIN","loaderId":"L0","url":POPUP_ERROR,"securityOrigin":"://","unreachableUrl":VAULT_ORIGIN}); }
            assert_eq!(tree["frame"], expected);
            assert_eq!(tree["childFrames"][1]["frame"], json!({"id":"PROT","parentId":"MAIN","loaderId":"PROT","url":VAULT_ORIGIN,"securityOrigin":VAULT_ORIGIN}));
            let plain = &tree["childFrames"][0];
            assert_eq!(plain["frame"]["url"], ORDINARY);
            assert_eq!(plain["frame"].get("name"), (!sealed).then(|| json!("plain-name")).as_ref());
            assert_eq!(plain["childFrames"][0]["frame"]["name"], "ordinary name");
            assert!(!result.to_string().contains(CARRIER_MARK));
            if method == "Page.getResourceTree" {
                assert_eq!(tree["resources"], if sealed { json!([]) } else { json!([public]) });
                assert_eq!(tree["childFrames"][1]["resources"], json!([]));
                assert_eq!(plain["resources"], json!([public]));
            }
        }
        for method in ["Page.getFrameTree", "Page.getResourceTree"] {
            let (_, observed) = cdp.tree_proof(method, &json!({}), "S").unwrap();
            let mut changed = tree.clone();
            changed["childFrames"][0]["frame"]["loaderId"] = json!("next");
            state.borrow_mut().tree = changed.clone();
            assert_refused(cdp.project_tree_reply(method, &json!({}), "S", json!({"result":{"frameTree":changed}}), observed));
            state.borrow_mut().tree = tree.clone();
        }
        for method in ["Page.getFrameTree", "Page.getResourceTree"] {
            for code in [-32000, -32601] {
                state.borrow_mut().client_error = Some(json!({"code":code,"message":CARRIER_MARK}));
                assert_eq!(cdp.call(method, json!({}), Some("S")).unwrap_err(), cdp.refusal());
            }
        }
        state.borrow_mut().client_error = None;
        for key in ["id", "loaderId", "parentId"] {
            let mut unplaced = tree.clone();
            unplaced["childFrames"][0]["frame"][key] = json!("WRONG");
            state.borrow_mut().client_tree = Some(unplaced.clone());
            state.borrow_mut().resources = unplaced;
            for method in ["Page.getFrameTree", "Page.getResourceTree"] {
                assert_refused(cdp.call(method, json!({}), Some("S")));
            }
        }
        let mut protected_root = tree.clone();
        protected_root["frame"] = frame("MAIN", VAULT, VAULT_ORIGIN, CARRIER_MARK, "L0");
        state.borrow_mut().client_tree = Some(protected_root);
        assert_refused(cdp.call("Page.getFrameTree", json!({}), Some("S")));
        assert!(cdp.is_protected_target("T") && cdp.session_blocked("S"));
    }
}

#[test]
fn a_catalog_without_projected_tree_reads_never_releases_a_locked_tree() {
    let mut rules = slicc_browsers::Catalog::parse(slicc_browsers::CATALOG).unwrap().protected_origins;
    rules.document_lock.as_mut().unwrap().projected_tree_reads = None;
    let mut tree = ordinary_tree_with_named_iframe();
    tree["childFrames"][0]["frame"] = json!({"id":"PROT","parentId":"MAIN","loaderId":"L1","url":VAULT,"securityOrigin":VAULT_ORIGIN});
    let (mut cdp, state) = measured_carrier_cdp(tree.clone());
    cdp.guard = super::Protected::with_rules(rules, &[]);
    assert!(cdp.guard.configuration_error().is_none());
    cdp.record_frames(&json!({"frameTree":tree}), "G");
    assert!(cdp.document_locked("S"));
    for method in ["Page.getFrameTree", "Page.getResourceTree"] {
        assert_refused(cdp.call(method, json!({}), Some("S")));
        assert!(cdp.notify(method, json!({}), Some("S")).is_err());
    }
    assert_eq!(state.borrow().client_reads, 0);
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
fn sealed_forwards_stock_setup_and_withholds_the_enable_burst() { locked_setup("sealed"); }

#[test]
fn mixed_page_forwards_stock_setup_and_withholds_the_enable_burst() { locked_setup("child"); }

#[test]
fn history_seed_forwards_stock_setup_and_withholds_the_enable_burst() { locked_setup("history"); }

#[test]
fn unplaceable_page_forwards_stock_setup_and_withholds_the_enable_burst() { locked_setup("unplaceable"); }

fn locked_setup(lock: &str) {
    let info = own_info("https://example.test/", "ordinary");
    let state = own_state(info.clone(), PopupFrame::Frame(json!({"id":"T","loaderId":"L0","url":info["url"],"securityOrigin":"https://example.test"})));
    let mut cdp = own_client_from(state.clone(), &info);
    if lock == "history" {
        cdp.session_targets.insert("observer".into(), "T".into());
        cdp.absorb(json!({"sessionId":"observer","method":"Page.frameNavigated","params":{"frame":{"id":"T","loaderId":"LP","url":POPUP_SEVEN,"securityOrigin":"https://seven.sliccy.ai"}}}));
        assert!(cdp.is_protected_target("T"));
        cdp.absorb(json!({"sessionId":"observer","method":"Page.frameNavigated","params":{"frame":{"id":"T","loaderId":"L0","url":info["url"],"securityOrigin":"https://example.test"}}}));
    }
    let attached = cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap();
    let session = attached["sessionId"].as_str().unwrap();
    for method in ["Runtime.enable", "Log.enable", "Network.enable", "DOM.enable", "Accessibility.enable", "Performance.enable"] {
        cdp.call(method, json!({}), Some(session)).unwrap();
    }
    let mark = cdp.events().len();
    cdp.absorb(json!({"sessionId":session,"method":"DOM.documentUpdated","params":{}}));
    assert!(cdp.events()[mark..].iter().any(|e| e["method"] == "DOM.documentUpdated"));
    let guard = cdp.guards["T"].clone();
    let frame = match lock {
        "sealed" => own_error_frame("L1", POPUP_SEVEN),
        "history" => json!({"id":"T","loaderId":"L1","url":"data:text/html,ordinary","securityOrigin":"null"}),
        "unplaceable" => json!({"id":"T","loaderId":"L1","url":info["url"],"securityOrigin":"null"}),
        "child" => json!({"id":"C","parentId":"T","loaderId":"C1","url":POPUP_SEVEN,"securityOrigin":"https://seven.sliccy.ai"}),
        _ => unreachable!(),
    };
    state.borrow_mut().frame = if lock == "child" {
        PopupFrame::Tree(json!({"frameTree":{"frame":{"id":"T","loaderId":"L0","url":info["url"],"securityOrigin":"https://example.test"},"childFrames":[{"frame":frame}]}}))
    } else { PopupFrame::Frame(frame.clone()) };
    cdp.absorb(json!({"sessionId":guard,"method":"Page.frameNavigated","params":{"frame":frame}}));
    assert!(cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(session)).is_err());
    let forwarded = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    struct Burst { session: String, peer: Box<dyn Transport>, replay: Option<String>, calls: std::rc::Rc<std::cell::RefCell<Vec<Value>>> }
    impl Transport for Burst {
        fn send_text(&mut self, text: &str) -> Result<(), String> {
            let call: Value = serde_json::from_str(text).unwrap();
            if call["sessionId"] == self.session {
                self.calls.borrow_mut().push(call.clone());
                let event = match call["method"].as_str() {
                    Some("Runtime.enable") => "Runtime.executionContextCreated",
                    Some("DOM.enable") => "DOM.documentUpdated",
                    Some("CSS.enable") => "CSS.styleSheetAdded",
                    Some("Log.enable") => "Log.entryAdded",
                    Some("Audits.enable") => "Audits.issueAdded",
                    Some("Performance.enable") => "Performance.metrics",
                    _ => "",
                };
                if !event.is_empty() { self.replay = Some(json!({"sessionId":self.session,"method":event,"params":{"payload":"burst-fixture"}}).to_string()); }
            }
            self.peer.send_text(text)
        }

        fn recv_text(&mut self, deadline: Instant) -> Result<Option<String>, String> {
            if self.replay.is_some() { return Ok(self.replay.take()) }
            self.peer.recv_text(deadline)
        }
    }
    let peer = std::mem::replace(&mut cdp.ws, Box::new(Pending { inbox:VecDeque::new(), answer:|_| vec![] }));
    cdp.ws = Box::new(Burst { session:session.to_string(), peer, replay:None, calls:forwarded.clone() });
    for (method, params) in [("Runtime.enable", json!({})), ("Network.enable", json!({})), ("Log.enable", json!({})),
        ("Page.enable", json!({})), ("DOM.enable", json!({})), ("CSS.enable", json!({})), ("Audits.enable", json!({})), ("Performance.enable", json!({})),
        ("Emulation.setDeviceMetricsOverride", json!({"width":800,"height":600,"deviceScaleFactor":1,"mobile":false})),
        ("Emulation.setTouchEmulationEnabled", json!({"enabled":false})),
        ("Emulation.setFocusEmulationEnabled", json!({"enabled":true})), ("Emulation.setEmulatedMedia", json!({"media":"screen"})),
        ("Fetch.enable", json!({"patterns":[]})),
        ("Target.setAutoAttach", json!({"autoAttach":true,"flatten":true,"waitForDebuggerOnStart":false}))] {
        assert!(cdp.settled_refusal(method, &params, Some(session)).is_none(), "{method}");
        let reply = cdp.call(method, params.clone(), Some(session)).unwrap_or_else(|e| panic!("{method}: {e}"));
        assert_eq!(reply, json!({}), "{method}");
        assert!(forwarded.borrow().iter().any(|c| c["method"] == method && c["params"] == params), "{method}");
        assert!(cdp.events()[mark..].iter().all(|e| !e.to_string().contains("burst-fixture")), "{method}");
    }
    let tree = cdp.call("Page.getFrameTree", json!({}), Some(session)).unwrap();
    let (url, origin) = match lock {
        "sealed" => (POPUP_ERROR, "://"),
        "history" => ("data:text/html,ordinary", "null"),
        "unplaceable" => ("https://example.test/", "null"),
        _ => ("https://example.test/", "https://example.test"),
    };
    assert_eq!((tree["frameTree"]["frame"]["url"].as_str(), tree["frameTree"]["frame"]["securityOrigin"].as_str()), (Some(url), Some(origin)), "{lock}");
    if lock == "sealed" {
        for (method, params) in [
            ("Network.setCacheDisabled", json!({"cacheDisabled":true})),
            ("Network.overrideNetworkState", json!({"offline":true,"latency":0,"downloadThroughput":0,"uploadThroughput":0})),
            ("Network.emulateNetworkConditionsByRule", json!({"offline":true,"matchedNetworkConditions":[]})),
            ("Network.emulateNetworkConditions", json!({"offline":true,"latency":0,"downloadThroughput":0,"uploadThroughput":0})),
        ] {
            assert_refused(cdp.call(method, params, Some(session)));
            assert!(!forwarded.borrow().iter().any(|call| call["method"] == method));
        }
    }
    for method in ["Accessibility.nodesUpdated", "Debugger.scriptParsed", "Runtime.bindingCalled", "DOM.documentUpdated", "Media.playerEventsAdded", "Runtime.executionContextsCleared", "Log.entryAdded"] {
        let mark = cdp.events().len();
        cdp.absorb(json!({"sessionId":session,"method":method,"params":{"payload":"sample"}}));
        assert_eq!(cdp.events().len(), mark, "{method}");
    }
    for method in ["Runtime.evaluate", "DOM.getDocument", "Page.captureScreenshot", "Runtime.addBinding"] {
        let start = forwarded.borrow().len();
        assert!(cdp.call(method, json!({}), Some(session)).is_err(), "{method}");
        assert!(!forwarded.borrow()[start..].iter().any(|call| call["method"] == method), "{method}");
    }
    if lock == "child" {
        cdp.absorb(json!({"sessionId":guard,"method":"Page.frameDetached","params":{"frameId":"C","reason":"remove"}}));
    }
    let frame = json!({"id":"T","loaderId":"L2","url":info["url"],"securityOrigin":"https://example.test"});
    state.borrow_mut().frame = PopupFrame::Frame(frame.clone());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"frame":frame}}));
    let mark = cdp.events().len();
    cdp.absorb(json!({"sessionId":session,"method":"Audits.issueAdded","params":{"issue":{"code":"MixedContentIssue"}}}));
    assert!(cdp.events()[mark..].iter().any(|e| e["method"] == "Audits.issueAdded"));
    assert!(cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(session)).is_ok());
    if lock == "history" {
        let restored = json!({"id":"T","loaderId":"LP","url":POPUP_SEVEN,"securityOrigin":"https://seven.sliccy.ai"});
        state.borrow_mut().frame = PopupFrame::Frame(restored.clone());
        let mark = cdp.events().len();
        cdp.absorb(json!({"sessionId":guard,"method":"Page.frameNavigated","params":{"type":"BackForwardCacheRestore","frame":restored}}));
        cdp.absorb(json!({"sessionId":session,"method":"Log.entryAdded","params":{"entry":{"text":"restored"}}}));
        assert!(cdp.events()[mark..].iter().all(|e| e["method"] != "Log.entryAdded" && !e.to_string().contains(POPUP_SEVEN)));
        assert!(cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(session)).is_err());
    }
}

#[test]
fn sealed_tab_refuses_the_four_network_settings_as_a_seven_target_without_forwarding() {
    let listed = slicc_browsers::catalog().protected_origins.sealed_allowed.unwrap_or_default();
    assert!(crate::protected::SEALED_NETWORK_REFUSED.iter().all(|method| listed.iter().any(|allowed| allowed == method)));
    let info = own_info("https://example.test/", "ordinary");
    let state = own_state(info.clone(), PopupFrame::Frame(json!({"id":"T","loaderId":"L0","url":info["url"],"securityOrigin":"https://example.test"})));
    let mut cdp = own_client_from(state.clone(), &info);
    let attached = cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap();
    let session = attached["sessionId"].as_str().unwrap().to_string();
    let guard = cdp.guards["T"].clone();
    let frame = own_error_frame("L1", POPUP_SEVEN);
    state.borrow_mut().frame = PopupFrame::Frame(frame.clone());
    cdp.absorb(json!({"sessionId":guard,"method":"Page.frameNavigated","params":{"frame":frame}}));
    assert!(cdp.document_locked(&session));
    struct Record { peer: Box<dyn Transport>, sent: std::rc::Rc<std::cell::RefCell<Vec<String>>> }
    impl Transport for Record {
        fn send_text(&mut self, text: &str) -> Result<(), String> {
            let call: Value = serde_json::from_str(text).unwrap();
            self.sent.borrow_mut().push(call["method"].as_str().unwrap_or("").to_string());
            self.peer.send_text(text)
        }
        fn recv_text(&mut self, deadline: Instant) -> Result<Option<String>, String> { self.peer.recv_text(deadline) }
    }
    let sent = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let peer = std::mem::replace(&mut cdp.ws, Box::new(Pending { inbox:VecDeque::new(), answer:|_| vec![] }));
    cdp.ws = Box::new(Record { peer, sent: sent.clone() });
    let rates = json!({"offline":true,"latency":0,"downloadThroughput":-1,"uploadThroughput":-1});
    for (method, params) in [
        ("Network.setCacheDisabled", json!({"cacheDisabled":true})),
        ("Network.emulateNetworkConditions", rates.clone()),
        ("Network.overrideNetworkState", rates),
        ("Network.emulateNetworkConditionsByRule", json!({"matchedNetworkConditions":[{"urlPattern":"","latency":0,"downloadThroughput":-1,"uploadThroughput":-1,"offline":true}]})),
    ] {
        assert_eq!(cdp.call(method, params, Some(&session)).unwrap_err(), "slicc: refused: target is on seven's origin\n", "{method}");
        assert!(sent.borrow().iter().all(|sent| sent != method), "{method}");
    }
}

#[test]
fn only_a_forwarded_enable_with_the_backend_code_is_browser_unsupported() {
    let mut cdp = boundary_fixture();
    cdp.ws = Box::new(Pending { inbox:VecDeque::new(), answer:|call| {
        if call["method"] == "Target.getTargetInfo" {
            return vec![json!({"id":call["id"],"result":{"targetInfo":{"targetId":"T","type":"page","url":POPUP_SEVEN}}})]
        }
        let error = if call["method"] == "Performance.enable" { json!({"code":-32601,"message":"arbitrary backend text"}) }
            else { json!({"code":-32000,"message":"'Audits.enable' wasn't found"}) };
        vec![json!({"id":call["id"],"sessionId":call["sessionId"],"error":error})]
    } });
    assert_eq!(cdp.call_enable("Performance.enable", json!({}), Some("S")).unwrap_err(), (Some(-32601), "Performance.enable: 'Performance.enable' wasn't found\n".into()));
    assert_eq!(cdp.call_enable("Audits.enable", json!({}), Some("S")).unwrap_err().0, None);
    assert_eq!(cdp.call_enable("Debugger.enable", json!({}), Some("S")).unwrap_err().0, None);
}

fn failed_read_fixture() -> Cdp {
    let info = own_info("about:blank", "fixture");
    let state = own_state(info.clone(), PopupFrame::Error);
    let mut cdp = own_client_from(state, &info);
    cdp.session_targets.insert("S".into(), "T".into());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"T","loaderId":"L","url":"about:blank","securityOrigin":""}}}));
    assert!(cdp.content_blocked("S"));
    cdp
}

#[test]
fn sealed_page_auto_attach_binds_children_to_their_own_targets() {
    let mut cdp = boundary_fixture();
    let params = json!({"autoAttach":true,"flatten":true,"waitForDebuggerOnStart":false});
    cdp.call("Target.setAutoAttach", params.clone(), Some("S")).unwrap();
    assert!(cdp.call("Target.setAutoAttach", params.clone(), None).is_err());
    for (target, url, shown) in [("O", POPUP_ORDINARY, true), ("P", POPUP_SEVEN, false)] {
        let child = format!("auto-{target}");
        let mark = cdp.events().len();
        cdp.absorb(json!({"sessionId":"S","method":"Target.attachedToTarget","params":{"sessionId":child,"targetInfo":{"targetId":target,"type":"iframe","url":url,"parentFrameId":"F"}}}));
        assert_eq!(cdp.events()[mark..].iter().any(|v| v["params"]["sessionId"] == child), shown);
        if shown { assert_eq!(cdp.session_target(&child).as_deref(), Some(target)); }
        else { assert!(cdp.blocked.contains(&child)); }
    }
}

#[test]
fn failed_read_dialog_is_textless_and_dismissible_once() {
    let mut cdp = failed_read_fixture();
    cdp.absorb(json!({"method":"Page.javascriptDialogOpening","sessionId":"S","params":{"frameId":"T","url":"about:blank","type":"prompt","message":"fixture","defaultPrompt":"fixture"}}));
    let opening = cdp.events().last().unwrap();
    assert_eq!(opening["method"], "Page.javascriptDialogOpening");
    assert_eq!(opening["params"], json!({"frameId":"T","type":"prompt","url":"","message":"","defaultPrompt":""}));
    cdp.call("Page.handleJavaScriptDialog", json!({"accept":false}), Some("S")).unwrap();
    assert!(cdp.call("Page.handleJavaScriptDialog", json!({"accept":false}), Some("S")).is_err());
    cdp.absorb(json!({"method":"Page.javascriptDialogClosed","sessionId":"S","params":{"frameId":"T","result":false,"userInput":"fixture"}}));
    assert_eq!(cdp.events().last().unwrap()["params"], json!({"frameId":"T","result":false,"userInput":""}));
}

fn failed_read_network(cdp: &mut Cdp, method: &str) {
    cdp.absorb(json!({"method":method,"sessionId":"S","params":{"requestId":"R","frameId":"T","loaderId":"L","type":"XHR","request":{"method":"POST","url":"https://example.test/path","postData":"fixture","headers":{"X":"fixture"}},"response":{"url":"https://example.test/path","status":200,"securityDetails":{"subjectName":"fixture"},"headersText":"fixture"}}}));
}

#[test]
fn failed_read_network_uses_origins_and_withholds_payloads_including_late_events() {
    let mut cdp = failed_read_fixture();
    for method in ["Network.requestWillBeSent", "Network.responseReceived", "Network.loadingFinished"] {
        failed_read_network(&mut cdp, method);
        let e = cdp.events().last().unwrap();
        assert_eq!(e["method"], method);
        assert_eq!(e["params"]["request"]["method"], "POST");
        assert_eq!(e["params"]["response"]["url"], "https://example.test");
        assert!(!e.to_string().contains("fixture"));
    }
    for recovered in [false, true] {
        if recovered { cdp.main_commit("S", &json!({"id":"T","loaderId":"L2","url":POPUP_ORDINARY,"securityOrigin":"https://example.test"})); }
        for method in ["Network.requestWillBeSentExtraInfo", "Network.responseReceivedExtraInfo"] {
            let mark = cdp.events().len();
            failed_read_network(&mut cdp, method);
            assert_eq!(cdp.events().len(), mark, "{method} recovered={recovered}");
        }
    }
}

#[test]
fn recovered_pauses_check_sealed_ids_at_receipt_and_delivery() {
    let pause = |id: &str, network: &str| json!({"method":"Fetch.requestPaused","sessionId":"S","params":{"requestId":id,"networkId":network,"frameId":"T","resourceType":"Fetch","request":{"method":"GET","url":POPUP_ORDINARY}}});
    for inline in [true, false] {
        let mut cdp = failed_read_fixture();
        failed_read_network(&mut cdp, "Network.requestWillBeSent");
        cdp.main_commit("S", &json!({"id":"T","loaderId":"L2","url":POPUP_ORDINARY,"securityOrigin":"https://example.test"}));
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        cdp.absorb(pause("queued", "later-sealed"));
        assert_eq!(cdp.paused.len(), 1);
        cdp.sealed_requests.insert("later-sealed".into());
        if inline {
            let seen = seen.clone();
            cdp.set_decider("S", Some(Box::new(move |p| { seen.borrow_mut().push(p.request_id.clone()); crate::fetch::Decision::default() })));
        }
        cdp.absorb(pause("retained", "R"));
        assert!(cdp.sealed_requests.contains("retained"));
        assert!(!cdp.handed.contains_key(&("S".into(), "retained".into())));
        cdp.absorb(pause("fresh", "new-network"));
        if !inline {
            let p = cdp.next_paused(Some("S"), Duration::ZERO).unwrap().unwrap();
            seen.borrow_mut().push(p.request_id);
            assert!(cdp.next_paused(Some("S"), Duration::ZERO).unwrap().is_none());
        }
        assert_eq!(*seen.borrow(), ["fresh"]);
    }
}

#[test]
fn failed_read_body_ids_remain_refused_after_recovery() {
    let mut cdp = failed_read_fixture();
    failed_read_network(&mut cdp, "Network.requestWillBeSent");
    cdp.absorb(json!({"method":"Network.requestIntercepted","sessionId":"S","params":{"interceptionId":"I","request":{"url":"https://example.test/path"}}}));
    for recovered in [false, true] {
        if recovered { cdp.main_commit("S", &json!({"id":"T","loaderId":"L2","url":POPUP_ORDINARY,"securityOrigin":"https://example.test"})); }
        for method in ["Network.getRequestPostData", "Network.getResponseBody", "Network.searchInResponseBody", "Network.streamResourceContent", "Network.replayXHR", "Audits.getEncodedResponse", "Network.getResponseBodyForInterception", "Network.takeResponseBodyForInterceptionAsStream", "Fetch.getResponseBody", "Fetch.takeResponseBodyAsStream"] {
            let params = if method.contains("Interception") { json!({"interceptionId":"I"}) } else { json!({"requestId":"R"}) };
            assert_eq!(cdp.admit(method, &params, Some("S")), Err(cdp.refusal()), "{method} recovered={recovered}");
        }
    }
}

fn cli_offline_params() -> Value {
    json!({"offline":true,"latency":0,"downloadThroughput":-1,"uploadThroughput":-1})
}

#[test]
fn cli_offline_retries_a_failed_origin_read_before_arming_the_new_page() {
    let info = own_info("about:blank", "blank");
    let state = own_state(info.clone(), PopupFrame::Error);
    let mut cdp = own_client_from(state.clone(), &info);
    let attached = cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap();
    let session = attached["sessionId"].as_str().unwrap();
    assert!(cdp.failed_origin_reads.contains("T") && cdp.content_blocked(session));
    state.borrow_mut().frame = PopupFrame::Frame(json!({"id":"T","loaderId":"L","url":"about:blank","securityOrigin":"https://example.test"}));
    cdp.call("Network.emulateNetworkConditions", cli_offline_params(), Some(session)).unwrap();
    assert!(!cdp.failed_origin_reads.contains("T") && !cdp.content_blocked(session));
}

#[test]
fn cli_offline_remains_refused_on_a_sealed_unparseable_failure() {
    let (mut cdp, state, session, sent) = subscription_seed();
    let frame = own_error_frame("L1", "http://[");
    state.borrow_mut().frame = PopupFrame::Frame(frame.clone());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":cdp.guards["T"],"params":{"frame":frame}}));
    let method = "Network.emulateNetworkConditions";
    let params = cli_offline_params();
    assert!(cdp.sealed_session(&session) && cdp.network_state_admitted(method, &params, Some(&session)));
    assert_refused(cdp.call(method, params, Some(&session)));
    assert!(!sent.borrow().iter().any(|c| c["method"] == method));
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
