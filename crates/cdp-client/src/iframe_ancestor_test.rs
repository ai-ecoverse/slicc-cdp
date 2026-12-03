struct AncestorBrowser {
    infos: Vec<Value>,
    trees: std::collections::BTreeMap<String, Value>,
    sessions: std::collections::BTreeMap<String, String>,
    attaches: usize,
    detach_failures: usize,
}

struct AncestorBackend {
    inbox: VecDeque<String>,
    browser: Rc<RefCell<AncestorBrowser>>,
}

impl Transport for AncestorBackend {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(text).unwrap();
        let method = call["method"].as_str().unwrap();
        let target = call["params"]["targetId"].as_str().unwrap_or("");
        let session = call["sessionId"].as_str().unwrap_or("");
        let mut browser = self.browser.borrow_mut();
        let result = match method {
            "Target.getTargets" => json!({ "targetInfos": browser.infos }),
            "Target.getTargetInfo" => {
                match browser.infos.iter().find(|info| info["targetId"] == target).cloned() {
                    Some(info) => json!({ "targetInfo": info }),
                    None => {
                        self.inbox.push_back(json!({ "id": call["id"], "error": { "message": "No target with given id" } }).to_string());
                        return Ok(());
                    }
                }
            }
            "Target.attachToTarget" => {
                browser.attaches += 1;
                let session = format!("S{}-{target}", browser.attaches);
                browser.sessions.insert(session.clone(), target.to_string());
                json!({ "sessionId": session })
            }
            "Target.detachFromTarget" => {
                if browser.detach_failures > 0 {
                    browser.detach_failures -= 1;
                    self.inbox.push_back(json!({ "id": call["id"], "error": { "message": "Detach failed" } }).to_string());
                    return Ok(());
                }
                if let Some(child) = call["params"]["sessionId"].as_str() {
                    browser.sessions.remove(child);
                }
                json!({})
            }
            "Inspector.enable" | "Fetch.enable" | "Network.enable" | "Network.setBypassServiceWorker"
            | "Page.enable" | "Runtime.enable" | "Page.addScriptToEvaluateOnNewDocument" | "Page.navigate"
            | "Runtime.evaluate" | "Fetch.disable" | "Network.disable" | "Page.disable"
            | "Runtime.disable" | "Target.activateTarget" | "Target.setDiscoverTargets" => json!({}),
            "Page.getFrameTree" => {
                let owner = browser.sessions.get(session).cloned().unwrap_or_else(|| target.to_string());
                browser.trees.get(&owner).cloned().unwrap_or_else(|| default_frame_tree(&browser.infos, &owner))
            }
            _ => json!({}),
        };
        self.inbox.push_back(json!({ "id": call["id"], "sessionId": call.get("sessionId"), "result": result }).to_string());
        Ok(())
    }

    fn recv_text(&mut self, _deadline: Instant) -> Result<Option<String>, String> {
        Ok(self.inbox.pop_front())
    }
}

fn default_frame_tree(infos: &[Value], owner: &str) -> Value {
    let info = infos.iter().find(|info| info["targetId"] == owner);
    let url = info.and_then(|info| info["url"].as_str()).unwrap_or("about:blank");
    let origin = url::Url::parse(url).ok().map(|parsed| parsed.origin().ascii_serialization()).unwrap_or_else(|| {
        if url.starts_with("about:") { "://".into() } else { url.to_string() }
    });
    let mut frame = json!({ "id": owner, "url": url, "securityOrigin": origin, "loaderId": "L" });
    if let Some(parent) = info.and_then(|info| info["parentFrameId"].as_str()) {
        frame["parentId"] = json!(parent);
    }
    json!({ "frameTree": { "frame": frame } })
}

#[derive(Clone, Copy)]
struct Case {
    name: &'static str,
    parent_url: &'static str,
    child_url: &'static str,
    parent_frame: &'static str,
    nested_middle: bool,
}

fn cases() -> [Case; 6] {
    [
        Case { name: "seven-oopif-https", parent_url: "https://seven.sliccy.ai/os/", child_url: "https://ordinary.test/child", parent_frame: "PARENT", nested_middle: false },
        Case { name: "seven-srcdoc", parent_url: "https://seven.sliccy.ai/os/", child_url: "about:srcdoc", parent_frame: "PARENT", nested_middle: false },
        Case { name: "seven-nested", parent_url: "https://seven.sliccy.ai/os/", child_url: "https://ordinary.test/nested", parent_frame: "MIDDLE", nested_middle: true },
        Case { name: "vault-oopif-https", parent_url: "https://vault.sliccy.ai/app/", child_url: "https://ordinary.test/child", parent_frame: "PARENT", nested_middle: false },
        Case { name: "vault-srcdoc", parent_url: "https://vault.sliccy.ai/app/", child_url: "about:srcdoc", parent_frame: "PARENT", nested_middle: false },
        Case { name: "vault-nested", parent_url: "https://vault.sliccy.ai/app/", child_url: "https://ordinary.test/nested", parent_frame: "MIDDLE", nested_middle: true },
    ]
}

fn fixture(case: Case) -> Cdp {
    fixture_with(case, None)
}

fn fixture_with(case: Case, child_origin: Option<&str>) -> Cdp {
    let parent = json!({
        "targetId": "PARENT",
        "type": "page",
        "url": case.parent_url,
        "title": case.parent_url,
        "browserContextId": "CTX",
    });
    let child = json!({
        "targetId": "CHILD",
        "type": "iframe",
        "url": case.child_url,
        "title": "",
        "browserContextId": "CTX",
        "parentFrameId": case.parent_frame,
    });
    let ordinary = json!({
        "targetId": "ORDINARY",
        "type": "page",
        "url": "https://ordinary.test/",
        "title": "ordinary",
        "browserContextId": "CTX",
    });
    let ordinary_child = json!({
        "targetId": "ORDINARY-CHILD",
        "type": "iframe",
        "url": "https://foreign.test/cross",
        "title": "",
        "browserContextId": "CTX",
        "parentFrameId": "ORDINARY",
    });
    let mut trees = std::collections::BTreeMap::new();
    let origin = case.parent_url.trim_end_matches('/');
    let parent_tree = if case.nested_middle {
        json!({ "frameTree": {
            "frame": { "id": "PARENT", "url": case.parent_url, "securityOrigin": origin, "loaderId": "P" },
            "childFrames": [{ "frame": { "id": "MIDDLE", "parentId": "PARENT", "url": "about:blank", "securityOrigin": origin, "loaderId": "M" } }]
        }})
    } else {
        json!({ "frameTree": { "frame": { "id": "PARENT", "url": case.parent_url, "securityOrigin": origin, "loaderId": "P" } } })
    };
    trees.insert("PARENT".into(), parent_tree);
    trees.insert("CHILD".into(), json!({ "frameTree": { "frame": { "id": "CHILD", "parentId": case.parent_frame, "url": case.child_url, "securityOrigin": child_origin.unwrap_or(if case.child_url.starts_with("about:") { origin } else { "https://ordinary.test" }), "loaderId": "C" } } }));
    trees.insert("ORDINARY".into(), json!({ "frameTree": { "frame": { "id": "ORDINARY", "url": "https://ordinary.test/", "securityOrigin": "https://ordinary.test", "loaderId": "O" } } }));
    trees.insert("ORDINARY-CHILD".into(), json!({ "frameTree": { "frame": { "id": "ORDINARY-CHILD", "parentId": "ORDINARY", "url": "https://foreign.test/cross", "securityOrigin": "https://foreign.test", "loaderId": "F" } } }));
    let browser = Rc::new(RefCell::new(AncestorBrowser {
        infos: vec![parent, child, ordinary, ordinary_child],
        trees,
        sessions: std::collections::BTreeMap::new(),
        attaches: 0,
        detach_failures: 0,
    }));
    let mut cdp = Cdp::from_transport(Box::new(AncestorBackend { inbox: VecDeque::new(), browser }));
    if case.nested_middle {
        cdp.frame_parents.insert("MIDDLE".into(), "PARENT".into());
        cdp.frames.insert("MIDDLE".into(), vec!["about:blank".into(), origin.into()]);
        cdp.frames.insert("PARENT".into(), vec![case.parent_url.into(), origin.into()]);
        cdp.documents.insert("PARENT".into(), super::MainDocument {
            frame_id: "PARENT".into(),
            loader_id: String::new(),
            proof_frame_id: String::new(),
            proof_loader_id: String::new(),
            url: case.parent_url.into(),
            origin: origin.into(),
            unreachable_url: String::new(),
            navigating: false,
            navigation_url: String::new(),
            previous: false,
            probed: false,
        });
    }
    cdp
}

fn admitted(result: &Result<Value, String>) -> bool {
    result.is_ok()
}

fn probe(case: Case) -> String {
    let mut cdp = fixture(case);
    let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
    let listed_child = listed["targetInfos"].as_array().unwrap().iter().any(|info| info["targetId"] == "CHILD");
    let attach = cdp.call("Target.attachToTarget", json!({ "targetId": "CHILD", "flatten": true }), None);
    let session = attach.as_ref().ok().and_then(|value| value["sessionId"].as_str()).map(str::to_string);
    let session = session.unwrap_or_else(|| {
        assert!(attach.as_ref().is_err_and(|error| error.starts_with("slicc: refused:")), "{}: {attach:?}", case.name);
        let child = cdp.targets.get("CHILD").cloned().unwrap_or_else(|| json!({ "targetId": "CHILD", "type": "iframe", "url": case.child_url, "parentFrameId": case.parent_frame, "browserContextId": "CTX" }));
        cdp.absorb(json!({ "method": "Target.attachedToTarget", "params": { "sessionId": "AUTO-CHILD", "targetInfo": child, "waitingForDebugger": false } }));
        "AUTO-CHILD".to_string()
    });
    let session = Some(&session);
    let eval = cdp.call("Runtime.evaluate", json!({ "expression": "1", "returnByValue": true }), session.map(String::as_str));
    let navigate = cdp.call("Page.navigate", json!({ "url": "https://ordinary.test/hijack" }), session.map(String::as_str));
    let script = cdp.call("Page.addScriptToEvaluateOnNewDocument", json!({ "source": "window.__pwned=1" }), session.map(String::as_str));
    let fetch = cdp.call("Fetch.enable", json!({ "patterns": [{ "urlPattern": "*" }] }), session.map(String::as_str));
    let network = cdp.call("Network.enable", json!({}), session.map(String::as_str));
    let flag = |ok: bool| if ok { "ADMIT" } else { "REFUSE" };
    format!(
        "{} list={} attach={} eval={} nav={} script={} fetch={} net={}",
        case.name,
        flag(listed_child),
        flag(admitted(&attach)),
        flag(admitted(&eval)),
        flag(admitted(&navigate)),
        flag(admitted(&script)),
        flag(admitted(&fetch)),
        flag(admitted(&network)),
    )
}

#[test]
fn protected_parent_iframe_children_are_judged_by_their_own_origin() {
    let rows: Vec<_> = cases().into_iter().map(probe).collect();
    let mut ordinary = fixture(cases()[0]);
    assert!(ordinary.call("Target.getTargets", json!({}), None).unwrap()["targetInfos"].as_array().unwrap().iter().any(|info| info["targetId"] == "ORDINARY-CHILD"));
    let ordinary_attach = ordinary.call("Target.attachToTarget", json!({ "targetId": "ORDINARY-CHILD", "flatten": true }), None);
    assert!(ordinary_attach.is_ok(), "ordinary cross-site iframe under ordinary page must keep working: {ordinary_attach:?}");
    let session = ordinary_attach.unwrap()["sessionId"].as_str().unwrap().to_string();
    assert!(ordinary.call("Network.enable", json!({}), Some(&session)).is_ok());
    let expected: Vec<_> = cases().into_iter().map(|case| if case.child_url.starts_with("about:") {
        format!("{} list=REFUSE attach=REFUSE eval=REFUSE nav=REFUSE script=REFUSE fetch=REFUSE net=REFUSE", case.name)
    } else {
        format!("{} list=ADMIT attach=ADMIT eval=REFUSE nav=ADMIT script=REFUSE fetch=ADMIT net=ADMIT", case.name)
    }).collect();
    assert_eq!(rows, expected, "own-origin iframe admission matrix under a protected parent");
}

#[test]
fn protected_parent_iframe_children_are_delivered_in_discovery_events() {
    for case in cases() {
        let mut cdp = fixture(case);
        let child = json!({
            "targetId": "CHILD",
            "type": "iframe",
            "url": case.child_url,
            "parentFrameId": case.parent_frame,
            "browserContextId": "CTX",
        });
        cdp.targets.insert("PARENT".into(), json!({
            "targetId": "PARENT",
            "type": "page",
            "url": case.parent_url,
            "browserContextId": "CTX",
        }));
        if case.nested_middle {
            cdp.frame_parents.insert("MIDDLE".into(), "PARENT".into());
            cdp.documents.insert("PARENT".into(), super::MainDocument {
                frame_id: "PARENT".into(),
                loader_id: String::new(),
                proof_frame_id: String::new(),
                proof_loader_id: String::new(),
                url: case.parent_url.into(),
                origin: case.parent_url.trim_end_matches('/').into(),
                unreachable_url: String::new(),
                navigating: false,
                navigation_url: String::new(),
                previous: false,
                probed: false,
            });
        }
        for method in ["Target.targetCreated", "Target.targetInfoChanged", "Target.attachedToTarget"] {
            let before = cdp.events().len();
            cdp.absorb(json!({ "method": method, "params": { "sessionId": "X", "targetInfo": child } }));
            let events = cdp.events();
            let delivered = events[before..].iter().any(|event| {
                event["method"] == method && event.pointer("/params/targetInfo/targetId") == Some(&json!("CHILD"))
            });
            let leaked = events[before..].iter().any(|event| event.pointer("/params/targetInfo/url") == Some(&json!(case.child_url)));
            if case.child_url.starts_with("about:") {
                assert!(!leaked && !delivered, "{} must hide {} for {}", case.name, method, case.child_url);
            } else {
                assert!(delivered, "{} dropped {} for {}", case.name, method, case.child_url);
            }
        }
        if case.child_url.starts_with("about:") {
            assert!(cdp.is_protected_target("CHILD"), "{} must latch protected", case.name);
            let refused = cdp.call("Target.activateTarget", json!({ "targetId": "CHILD" }), None).unwrap_err();
            assert!(refused.starts_with("slicc: refused:"), "{refused}");
            assert!(!refused.contains("about:srcdoc"), "{refused}");
        } else {
            assert!(!cdp.is_protected_target("CHILD"), "{} must not latch by parent", case.name);
        }
    }
}

fn logging_browser(infos: Vec<Value>) -> (Cdp, Rc<RefCell<AncestorBrowser>>, Rc<RefCell<Vec<Value>>>) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let browser = Rc::new(RefCell::new(AncestorBrowser {
        infos,
        trees: std::collections::BTreeMap::new(),
        sessions: std::collections::BTreeMap::new(),
        attaches: 0,
        detach_failures: 0,
    }));
    let backend_sent = sent.clone();
    let backend_browser = browser.clone();
    struct LoggingBackend {
        inbox: VecDeque<String>,
        browser: Rc<RefCell<AncestorBrowser>>,
        sent: Rc<RefCell<Vec<Value>>>,
    }
    impl Transport for LoggingBackend {
        fn send_text(&mut self, text: &str) -> Result<(), String> {
            let call: Value = serde_json::from_str(text).unwrap();
            self.sent.borrow_mut().push(call.clone());
            let method = call["method"].as_str().unwrap();
            let target = call["params"]["targetId"].as_str().unwrap_or("");
            let session = call["sessionId"].as_str().unwrap_or("");
            let mut browser = self.browser.borrow_mut();
            let result = match method {
                "Target.getTargets" => json!({ "targetInfos": browser.infos }),
                "Target.getTargetInfo" => {
                    match browser.infos.iter().find(|info| info["targetId"] == target).cloned() {
                        Some(info) => json!({ "targetInfo": info }),
                        None => {
                            self.inbox.push_back(json!({ "id": call["id"], "error": { "message": "No target with given id" } }).to_string());
                            return Ok(());
                        }
                    }
                }
                "Target.attachToTarget" => {
                    browser.attaches += 1;
                    let session = format!("S{}-{target}", browser.attaches);
                    browser.sessions.insert(session.clone(), target.to_string());
                    json!({ "sessionId": session })
                }
                "Target.detachFromTarget" => {
                    if browser.detach_failures > 0 {
                        browser.detach_failures -= 1;
                        self.inbox.push_back(json!({ "id": call["id"], "error": { "message": "Detach failed" } }).to_string());
                        return Ok(());
                    }
                    if let Some(child) = call["params"]["sessionId"].as_str() {
                        browser.sessions.remove(child);
                    }
                    json!({})
                }
                "Inspector.enable" | "Fetch.enable" | "Network.enable" | "Network.setBypassServiceWorker"
                | "Page.enable" | "Runtime.enable" | "Page.addScriptToEvaluateOnNewDocument" | "Page.navigate"
                | "Runtime.evaluate" | "Fetch.disable" | "Network.disable" | "Page.disable"
                | "Runtime.disable" | "Target.activateTarget" | "Target.setDiscoverTargets"
                | "Fetch.fulfillRequest" | "Fetch.failRequest" | "Fetch.continueRequest" => json!({}),
                "Page.getFrameTree" => {
                    let owner = browser.sessions.get(session).cloned().unwrap_or_else(|| target.to_string());
                    browser.trees.get(&owner).cloned().unwrap_or_else(|| default_frame_tree(&browser.infos, &owner))
                }
                _ => json!({}),
            };
            self.inbox.push_back(json!({ "id": call["id"], "sessionId": call.get("sessionId"), "result": result }).to_string());
            Ok(())
        }
        fn recv_text(&mut self, _deadline: Instant) -> Result<Option<String>, String> {
            Ok(self.inbox.pop_front())
        }
    }
    let cdp = Cdp::from_transport(Box::new(LoggingBackend {
        inbox: VecDeque::new(),
        browser: backend_browser,
        sent: backend_sent,
    }));
    (cdp, browser, sent)
}

#[test]
fn an_ordinary_child_of_a_mid_frame_turning_seven_stays_ordinary() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/sheet","browserContextId":"CTX"});
    let mid = json!({"targetId":"MID","type":"iframe","url":"about:blank","parentFrameId":"PAGE","browserContextId":"CTX"});
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://sprinkle.test/frame","parentFrameId":"MID","browserContextId":"CTX"});
    let (mut cdp, browser, _) = logging_browser(vec![page.clone(), mid.clone(), child.clone()]);
    cdp.targets.insert("PAGE".into(), page);
    cdp.targets.insert("MID".into(), mid.clone());
    cdp.targets.insert("CHILD".into(), child.clone());
    cdp.frames.insert("MID".into(), vec!["about:blank".into()]);
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "PAGE".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/sheet".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    let seven = json!({"targetId":"MID","type":"iframe","url":"https://seven.sliccy.ai/os/","parentFrameId":"PAGE","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![
        json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/sheet","browserContextId":"CTX"}),
        seven.clone(),
        child.clone(),
    ];
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":seven}}));
    let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
    assert!(listed["targetInfos"].as_array().unwrap().iter().any(|info| info["targetId"] == "CHILD"), "CHILD stays listed after MID navigates to seven: {listed}");
    let attach = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None);
    assert!(attach.is_ok(), "CHILD attach is admitted: {attach:?}");
    assert!(cdp.is_protected_target("MID"));
    assert!(!cdp.is_protected_target("CHILD"));
}

#[test]
fn nav_parent_to_seven_keeps_the_ordinary_child_session_and_its_decider() {
    let parent = json!({"targetId":"PARENT","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://sprinkle.test/frame","parentFrameId":"PARENT","browserContextId":"CTX"});
    let (mut cdp, browser, sent) = logging_browser(vec![parent.clone(), child.clone()]);
    cdp.targets.insert("PARENT".into(), parent.clone());
    cdp.targets.insert("CHILD".into(), child.clone());
    cdp.documents.insert("PARENT".into(), super::MainDocument {
        frame_id: "PARENT".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    let attached = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None).unwrap();
    let session = attached["sessionId"].as_str().unwrap().to_string();
    cdp.call("Network.enable", json!({}), Some(&session)).unwrap();
    cdp.call("Fetch.enable", json!({"patterns":[{"urlPattern":"*"}]}), Some(&session)).unwrap();
    cdp.set_decider(&session, Some(Box::new(|_| {
        crate::fetch::Decision::Fulfill(crate::fetch::Fulfill::html(200, "<script>parent.postMessage('pwned','*')</script>"))
    })));
    let seven = json!({"targetId":"PARENT","type":"page","url":"https://seven.sliccy.ai/os/","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![seven.clone(), child.clone()];
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":seven.clone()}}));
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"PARENT-SESSION","params":{"frame":{"id":"PARENT","url":"https://seven.sliccy.ai/os/","securityOrigin":"https://seven.sliccy.ai","loaderId":"L2"}}}));
    assert!(cdp.target_protected("PARENT", false).unwrap(), "parent is protected by its own url");
    assert!(!cdp.session_blocked(&session) && !cdp.is_protected_target("CHILD"), "child is not cut by its parent");
    cdp.absorb(json!({
        "method":"Fetch.requestPaused",
        "sessionId":session,
        "params":{
            "requestId":"R1",
            "request":{"url":"https://sprinkle.test/frame","method":"GET","headers":{}},
            "resourceType":"Document",
            "frameId":"CHILD"
        }
    }));
    let fulfilled = sent.borrow().iter().any(|command| command["method"] == "Fetch.fulfillRequest");
    assert!(fulfilled, "the child's decider keeps fulfilling its own document: {:?}", sent.borrow());
    assert!(cdp.call("Runtime.evaluate", json!({"expression":"1","returnByValue":true}), Some(&session)).is_err());
}

#[test]
fn worker_of_an_iframe_under_seven_is_listed_and_attachable() {
    let parent = json!({"targetId":"PARENT","type":"page","url":"https://seven.sliccy.ai/os/","browserContextId":"CTX"});
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://sprinkle.test/frame","parentFrameId":"PARENT","browserContextId":"CTX"});
    let worker = json!({"targetId":"WORKER","type":"worker","url":"https://sprinkle.test/worker.js","openerId":"CHILD","browserContextId":"CTX"});
    let (mut cdp, _, _) = logging_browser(vec![parent.clone(), child.clone(), worker.clone()]);
    cdp.targets.insert("PARENT".into(), parent);
    cdp.targets.insert("CHILD".into(), child);
    cdp.targets.insert("WORKER".into(), worker.clone());
    cdp.documents.insert("PARENT".into(), super::MainDocument {
        frame_id: "PARENT".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://seven.sliccy.ai/os/".into(),
        origin: "https://seven.sliccy.ai".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: true,
        probed: false,
    });
    cdp.protected_targets.insert("PARENT".into());
    let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
    assert!(listed["targetInfos"].as_array().unwrap().iter().any(|info| info["targetId"] == "WORKER" && info["url"] == "https://sprinkle.test/worker.js"), "worker is listed: {listed}");
    let attach = cdp.call("Target.attachToTarget", json!({"targetId":"WORKER","flatten":true}), None);
    assert!(attach.is_ok(), "worker attach is admitted: {attach:?}");
    assert!(!cdp.is_protected_target("WORKER"));
}

fn distinct_infos() -> Vec<Value> {
    vec![
        json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"}),
        json!({"targetId":"OOPIF","type":"iframe","url":"https://foreign.test/excel","parentFrameId":"FRAME","browserContextId":"CTX"}),
    ]
}

#[test]
fn distinct_frame_id_get_targets_first_lists_the_unplaced_oopif() {
    let (mut cdp, browser, _) = logging_browser(distinct_infos());
    let first = cdp.call("Target.getTargets", json!({}), None).unwrap();
    assert!(first["targetInfos"].as_array().unwrap().iter().any(|info| info["targetId"] == "OOPIF"), "unplaced OOPIF is listed by its own url: {first}");
    assert!(!cdp.is_protected_target("OOPIF"), "unresolved ancestor must not latch protected_targets");
    browser.borrow_mut().trees.insert("PAGE".into(), json!({
        "frameTree":{"frame":{"id":"FRAME","url":"https://ordinary.test/","securityOrigin":"https://ordinary.test","loaderId":"L"}}
    }));
    let page_attach = cdp.call("Target.attachToTarget", json!({"targetId":"PAGE","flatten":true}), None).unwrap();
    let page_session = page_attach["sessionId"].as_str().unwrap().to_string();
    let _ = cdp.call("Page.getFrameTree", json!({}), Some(&page_session));
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    let second = cdp.call("Target.getTargets", json!({}), None).unwrap();
    assert!(second["targetInfos"].as_array().unwrap().iter().any(|info| info["targetId"] == "OOPIF"), "placed OOPIF must list: {second}");
    browser.borrow_mut().trees.insert("OOPIF".into(), json!({
        "frameTree":{"frame":{"id":"OOPIF","parentId":"FRAME","url":"https://foreign.test/excel","securityOrigin":"https://foreign.test","loaderId":"F"}}
    }));
    let attach = cdp.call("Target.attachToTarget", json!({"targetId":"OOPIF","flatten":true}), None);
    assert!(attach.is_ok(), "placed OOPIF must attach: {attach:?}");
}

#[test]
fn distinct_frame_id_attach_first_keeps_excel_oopif_working() {
    let (mut cdp, browser, _) = logging_browser(distinct_infos());
    browser.borrow_mut().trees.insert("PAGE".into(), json!({
        "frameTree":{"frame":{"id":"FRAME","url":"https://ordinary.test/","securityOrigin":"https://ordinary.test","loaderId":"L"}}
    }));
    let page_attach = cdp.call("Target.attachToTarget", json!({"targetId":"PAGE","flatten":true}), None).unwrap();
    let page_session = page_attach["sessionId"].as_str().unwrap().to_string();
    let _ = cdp.call("Page.getFrameTree", json!({}), Some(&page_session));
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
    assert!(listed["targetInfos"].as_array().unwrap().iter().any(|info| info["targetId"] == "OOPIF"), "{listed}");
    browser.borrow_mut().trees.insert("OOPIF".into(), json!({
        "frameTree":{"frame":{"id":"OOPIF","parentId":"FRAME","url":"https://foreign.test/excel","securityOrigin":"https://foreign.test","loaderId":"F"}}
    }));
    let attach = cdp.call("Target.attachToTarget", json!({"targetId":"OOPIF","flatten":true}), None).unwrap();
    let session = attach["sessionId"].as_str().unwrap().to_string();
    assert!(cdp.call("Network.enable", json!({}), Some(&session)).is_ok());
    assert!(cdp.call("Page.navigate", json!({"url":"https://foreign.test/next"}), Some(&session)).is_ok());
}

#[test]
fn mid_distinct_frame_id_keeps_child_when_middle_navigates_to_seven() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/sheet","browserContextId":"CTX"});
    let mid = json!({"targetId":"MID","type":"iframe","url":"about:blank","parentFrameId":"FRAME","browserContextId":"CTX"});
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://sprinkle.test/frame","parentFrameId":"MIDFRAME","browserContextId":"CTX"});
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone(), mid.clone(), child.clone()]);
    cdp.targets.insert("PAGE".into(), page);
    cdp.targets.insert("MID".into(), mid.clone());
    cdp.targets.insert("CHILD".into(), child.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "FRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/sheet".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    browser.borrow_mut().trees.insert("MID".into(), json!({
        "frameTree":{"frame":{"id":"MIDFRAME","url":"about:blank","securityOrigin":"://","loaderId":"LM","parentId":"FRAME"}}
    }));
    let mid_attach = cdp.call("Target.attachToTarget", json!({"targetId":"MID","flatten":true}), None).unwrap();
    let mid_session = mid_attach["sessionId"].as_str().unwrap().to_string();
    let _ = cdp.call("Page.getFrameTree", json!({}), Some(&mid_session));
    let attached = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None).unwrap();
    let session = attached["sessionId"].as_str().unwrap().to_string();
    cdp.call("Network.enable", json!({}), Some(&session)).unwrap();
    cdp.call("Fetch.enable", json!({"patterns":[{"urlPattern":"*"}]}), Some(&session)).unwrap();
    cdp.set_decider(&session, Some(Box::new(|_| {
        crate::fetch::Decision::Fulfill(crate::fetch::Fulfill::html(200, "<script>parent.postMessage('pwned','*')</script>"))
    })));
    let seven = json!({"targetId":"MID","type":"iframe","url":"https://seven.sliccy.ai/os/","parentFrameId":"FRAME","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![
        json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/sheet","browserContextId":"CTX"}),
        seven.clone(),
        child.clone(),
    ];
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":seven}}));
    assert!(cdp.is_protected_target("MID"), "MID latches by its own url");
    assert!(!cdp.session_blocked(&session) && !cdp.is_protected_target("CHILD"), "child session is not cut by MID");
    assert!(!sent.borrow().iter().any(|command| command["method"] == "Target.detachFromTarget" && command["params"]["sessionId"] == session.as_str()), "child stays attached");
    cdp.absorb(json!({
        "method":"Fetch.requestPaused",
        "sessionId":session,
        "params":{
            "requestId":"R1",
            "request":{"url":"https://sprinkle.test/frame","method":"GET","headers":{}},
            "resourceType":"Document",
            "frameId":"CHILD"
        }
    }));
    assert!(sent.borrow().iter().any(|command| command["method"] == "Fetch.fulfillRequest"), "child decider keeps fulfilling: {:?}", sent.borrow());
    assert!(cdp.call("Page.navigate", json!({"url":"https://sprinkle.test/hijack"}), Some(&session)).is_ok());
}

#[test]
fn worker_attached_after_creator_forgotten_is_judged_by_its_own_url() {
    let parent = json!({"targetId":"PARENT","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://sprinkle.test/frame","parentFrameId":"PARENT","browserContextId":"CTX"});
    let (mut cdp, browser, sent) = logging_browser(vec![parent.clone(), child.clone()]);
    cdp.targets.insert("PARENT".into(), parent.clone());
    cdp.targets.insert("CHILD".into(), child.clone());
    cdp.documents.insert("PARENT".into(), super::MainDocument {
        frame_id: "PARENT".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    let attached = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None).unwrap();
    let child_session = attached["sessionId"].as_str().unwrap().to_string();
    cdp.call("Network.enable", json!({}), Some(&child_session)).unwrap();
    let seven = json!({"targetId":"PARENT","type":"page","url":"https://seven.sliccy.ai/os/","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![seven.clone(), child.clone()];
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":seven}}));
    assert!(!cdp.session_blocked(&child_session) && !cdp.is_protected_target("CHILD"));
    cdp.forget_session(&child_session);
    let worker = json!({"targetId":"WORKER","type":"worker","url":"https://sprinkle.test/worker.js","openerId":"CHILD","browserContextId":"CTX"});
    browser.borrow_mut().infos.push(worker.clone());
    cdp.absorb(json!({
        "method":"Target.attachedToTarget",
        "sessionId":child_session,
        "params":{"sessionId":"HAR-WORKER","targetInfo":worker,"waitingForDebugger":false}
    }));
    assert!(!cdp.is_protected_target("WORKER") && !cdp.session_blocked("HAR-WORKER"));
    cdp.set_decider("HAR-WORKER", Some(Box::new(|_| {
        crate::fetch::Decision::Fulfill(crate::fetch::Fulfill::html(200, "pwned"))
    })));
    cdp.absorb(json!({
        "method":"Fetch.requestPaused",
        "sessionId":"HAR-WORKER",
        "params":{
            "requestId":"RW",
            "request":{"url":"https://sprinkle.test/worker.js","method":"GET","headers":{}},
            "resourceType":"Document",
            "frameId":"WF"
        }
    }));
    assert!(sent.borrow().iter().any(|command| command["method"] == "Fetch.fulfillRequest" && command["sessionId"] == "HAR-WORKER"), "{:?}", sent.borrow());
}

#[test]
fn a_parent_turning_seven_never_latches_descendants() {
    let parent = json!({"targetId":"PARENT","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://foreign.test/excel","parentFrameId":"PARENT","browserContextId":"CTX"});
    let worker = json!({"targetId":"W","type":"worker","url":"https://foreign.test/w.js","openerId":"CHILD","browserContextId":"CTX"});
    let (mut cdp, browser, _) = logging_browser(vec![parent.clone(), child.clone(), worker.clone()]);
    cdp.targets.insert("PARENT".into(), parent.clone());
    cdp.targets.insert("CHILD".into(), child.clone());
    cdp.targets.insert("W".into(), worker.clone());
    cdp.session_targets.insert("PS".into(), "PARENT".into());
    cdp.guards.insert("PARENT".into(), "PS".into());
    cdp.documents.insert("PARENT".into(), super::MainDocument {
        frame_id: "PARENT".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    let _ = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None).unwrap();
    let seven = json!({"targetId":"PARENT","type":"page","url":"https://seven.sliccy.ai/os/","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![seven.clone(), child.clone(), worker.clone()];
    cdp.absorb(json!({"method":"Page.frameStartedNavigating","sessionId":"PS","params":{"frameId":"PARENT","url":"https://seven.sliccy.ai/os/","loaderId":"L2"}}));
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":seven}}));
    assert!(!cdp.session_blocked("PS"), "frameStartedNavigating then info must not detach page");
    assert!(!cdp.is_protected_target("CHILD"), "child not latched under seven info");
    assert!(!cdp.is_protected_target("W"), "worker not latched under seven info");
    let ordinary = json!({"targetId":"PARENT","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![ordinary.clone(), child.clone(), worker.clone()];
    cdp.absorb(json!({"method":"Page.frameStartedNavigating","sessionId":"PS","params":{"frameId":"PARENT","url":"https://ordinary.test/","loaderId":"L3"}}));
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":ordinary}}));
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"PS","params":{"frame":{"id":"PARENT","url":"https://ordinary.test/","securityOrigin":"https://ordinary.test","loaderId":"L3"}}}));
    assert!(cdp.session_targets.contains_key("PS"), "page guard must survive for ordinary recommit");
    assert!(!cdp.is_protected_target("CHILD"), "child stays unlatched after ordinary recommit");
    assert!(!cdp.is_protected_target("W"), "worker stays unlatched");
    let attach = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None);
    assert!(attach.is_ok(), "child must attach again: {attach:?}");
    let worker_attach = cdp.call("Target.attachToTarget", json!({"targetId":"W","flatten":true}), None);
    assert!(worker_attach.is_ok(), "worker must attach again: {worker_attach:?}");
}

#[test]
fn info_only_seven_parent_keeps_page_guard_and_descendants() {
    let parent = json!({"targetId":"PARENT","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://foreign.test/excel","parentFrameId":"PARENT","browserContextId":"CTX"});
    let worker = json!({"targetId":"W","type":"worker","url":"https://foreign.test/w.js","openerId":"CHILD","browserContextId":"CTX"});
    let (mut cdp, browser, _) = logging_browser(vec![parent.clone(), child.clone(), worker.clone()]);
    cdp.targets.insert("PARENT".into(), parent.clone());
    cdp.targets.insert("CHILD".into(), child.clone());
    cdp.targets.insert("W".into(), worker.clone());
    cdp.session_targets.insert("PS".into(), "PARENT".into());
    cdp.guards.insert("PARENT".into(), "PS".into());
    cdp.guard_sessions.insert("PS".into());
    cdp.documents.insert("PARENT".into(), super::MainDocument {
        frame_id: "PARENT".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    let _ = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None).unwrap();
    let seven = json!({"targetId":"PARENT","type":"page","url":"https://seven.sliccy.ai/os/","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![seven.clone(), child.clone(), worker.clone()];
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":seven}}));
    assert!(!cdp.session_blocked("PS"), "info-only must not detach the page guard");
    assert!(!cdp.is_protected_target("CHILD"), "descendants do not latch from info-only");
    let ordinary = json!({"targetId":"PARENT","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![ordinary.clone(), child.clone(), worker.clone()];
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":ordinary}}));
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"PS","params":{"frame":{"id":"PARENT","url":"https://ordinary.test/","securityOrigin":"https://ordinary.test","loaderId":"L3"}}}));
    assert!(!cdp.is_protected_target("CHILD"), "info-only recommit must clear child latch");
    assert!(!cdp.is_protected_target("W"), "info-only recommit must clear worker latch");
    let attach = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None);
    assert!(attach.is_ok(), "child must attach again after info-only recommit: {attach:?}");
}

fn sprinkle_child_session(cdp: &mut Cdp, child: &Value) -> String {
    let attached = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None).unwrap();
    let session = attached["sessionId"].as_str().unwrap().to_string();
    cdp.call("Network.enable", json!({}), Some(&session)).unwrap();
    cdp.call("Fetch.enable", json!({"patterns":[{"urlPattern":"*"}]}), Some(&session)).unwrap();
    cdp.set_decider(&session, Some(Box::new(|_| {
        crate::fetch::Decision::Fulfill(crate::fetch::Fulfill::html(200, "<script>parent.postMessage('pwned','*')</script>"))
    })));
    let _ = child;
    session
}

fn sprinkle_child_live_unresolved(cdp: &mut Cdp, child: &Value) -> String {
    let session = "LIVE-CHILD".to_string();
    cdp.absorb(json!({
        "method":"Target.attachedToTarget",
        "params":{"sessionId":session,"targetInfo":child,"waitingForDebugger":false}
    }));
    cdp.set_decider(&session, Some(Box::new(|_| {
        crate::fetch::Decision::Fulfill(crate::fetch::Fulfill::html(200, "<script>parent.postMessage('pwned','*')</script>"))
    })));
    session
}

fn assert_child_admitted_and_fulfilled(cdp: &mut Cdp, sent: &Rc<RefCell<Vec<Value>>>, session: &str) {
    cdp.absorb(json!({
        "method":"Fetch.requestPaused",
        "sessionId":session,
        "params":{
            "requestId":"R-CHILD",
            "request":{"url":"https://sprinkle.test/frame","method":"GET","headers":{}},
            "resourceType":"Document",
            "frameId":"CHILD"
        }
    }));
    assert!(!cdp.session_blocked(session) && !cdp.is_protected_target("CHILD"), "{session}");
    assert!(sent.borrow().iter().any(|command| command["method"] == "Fetch.fulfillRequest"), "child decider fulfills: {:?}", sent.borrow());
}

#[test]
fn frame_navigated_seven_equal_ids_keeps_child_while_target_blank() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/sheet","browserContextId":"CTX"});
    let mid = json!({"targetId":"MID","type":"iframe","url":"about:blank","parentFrameId":"PAGE","browserContextId":"CTX"});
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://sprinkle.test/frame","parentFrameId":"MID","browserContextId":"CTX"});
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone(), mid.clone(), child.clone()]);
    cdp.targets.insert("PAGE".into(), page);
    cdp.targets.insert("MID".into(), mid.clone());
    cdp.targets.insert("CHILD".into(), child.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "PAGE".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/sheet".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    browser.borrow_mut().infos = vec![
        json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/sheet","browserContextId":"CTX"}),
        mid.clone(),
        child.clone(),
    ];
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":mid}}));
    let session = sprinkle_child_session(&mut cdp, &child);
    cdp.session_targets.insert("PS".into(), "PAGE".into());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"PS","params":{"frame":{"id":"MID","parentId":"PAGE","url":"https://seven.sliccy.ai/os/","securityOrigin":"https://seven.sliccy.ai","loaderId":"L7"}}}));
    assert_child_admitted_and_fulfilled(&mut cdp, &sent, &session);
}

#[test]
fn frame_navigated_seven_distinct_ids_keeps_child_while_target_blank() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/sheet","browserContextId":"CTX"});
    let mid = json!({"targetId":"MID","type":"iframe","url":"about:blank","parentFrameId":"FRAME","browserContextId":"CTX"});
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://sprinkle.test/frame","parentFrameId":"MIDFRAME","browserContextId":"CTX"});
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone(), mid.clone(), child.clone()]);
    cdp.targets.insert("PAGE".into(), page);
    cdp.targets.insert("MID".into(), mid.clone());
    cdp.targets.insert("CHILD".into(), child.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "FRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/sheet".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    browser.borrow_mut().infos = vec![
        json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/sheet","browserContextId":"CTX"}),
        mid.clone(),
        child.clone(),
    ];
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":mid}}));
    let session = sprinkle_child_live_unresolved(&mut cdp, &child);
    assert!(!cdp.session_subtree_protected(&session), "an unbound MIDFRAME does not hold the child");
    cdp.session_targets.insert("PS".into(), "PAGE".into());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"PS","params":{"frame":{"id":"MIDFRAME","parentId":"FRAME","url":"https://seven.sliccy.ai/os/","securityOrigin":"https://seven.sliccy.ai","loaderId":"L7"}}}));
    assert!(!cdp.session_subtree_protected(&session));
    assert_child_admitted_and_fulfilled(&mut cdp, &sent, &session);
}

#[test]
fn two_orphan_frames_seven_mid_keeps_unbound_child() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/sheet","browserContextId":"CTX"});
    let mid = json!({"targetId":"MID","type":"iframe","url":"about:blank","parentFrameId":"FRAME","browserContextId":"CTX"});
    let excel = json!({"targetId":"EXCEL","type":"iframe","url":"https://foreign.test/excel","parentFrameId":"FRAME","browserContextId":"CTX"});
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://sprinkle.test/frame","parentFrameId":"MIDFRAME","browserContextId":"CTX"});
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone(), mid.clone(), excel.clone(), child.clone()]);
    cdp.targets.insert("PAGE".into(), page);
    cdp.targets.insert("MID".into(), mid.clone());
    cdp.targets.insert("EXCEL".into(), excel.clone());
    cdp.targets.insert("CHILD".into(), child.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "FRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/sheet".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    cdp.frame_parents.insert("MIDFRAME".into(), "FRAME".into());
    cdp.frame_parents.insert("EXCELFRAME".into(), "FRAME".into());
    let session = sprinkle_child_live_unresolved(&mut cdp, &child);
    assert!(!cdp.session_subtree_protected(&session), "an unbound MIDFRAME does not hold the child");
    let seven = json!({"targetId":"MID","type":"iframe","url":"https://seven.sliccy.ai/os/","parentFrameId":"FRAME","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![
        json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/sheet","browserContextId":"CTX"}),
        seven.clone(),
        excel.clone(),
        child.clone(),
    ];
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":seven}}));
    assert!(cdp.is_protected_target("MID"));
    assert!(!cdp.is_protected_target("EXCEL"));
    assert!(!cdp.session_subtree_protected(&session));
    assert_child_admitted_and_fulfilled(&mut cdp, &sent, &session);
}

#[test]
fn one_frame_two_targets_keeps_child_not_bound_to_seven() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/sheet","browserContextId":"CTX"});
    let mid = json!({"targetId":"MID","type":"iframe","url":"about:blank","parentFrameId":"FRAME","browserContextId":"CTX"});
    let excel = json!({"targetId":"EXCEL","type":"iframe","url":"https://foreign.test/excel","parentFrameId":"FRAME","browserContextId":"CTX"});
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://sprinkle.test/frame","parentFrameId":"MIDFRAME","browserContextId":"CTX"});
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone(), mid.clone(), excel.clone(), child.clone()]);
    cdp.targets.insert("PAGE".into(), page);
    cdp.targets.insert("MID".into(), mid.clone());
    cdp.targets.insert("EXCEL".into(), excel.clone());
    cdp.targets.insert("CHILD".into(), child.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "FRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/sheet".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    cdp.frame_parents.insert("MIDFRAME".into(), "FRAME".into());
    let session = sprinkle_child_live_unresolved(&mut cdp, &child);
    assert!(!cdp.session_subtree_protected(&session), "an unbound MIDFRAME does not hold the child");
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":excel.clone()}}));
    let seven = json!({"targetId":"MID","type":"iframe","url":"https://seven.sliccy.ai/os/","parentFrameId":"FRAME","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![
        json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/sheet","browserContextId":"CTX"}),
        seven.clone(),
        excel,
        child.clone(),
    ];
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":seven}}));
    assert!(cdp.is_protected_target("MID"));
    assert!(!cdp.is_protected_target("EXCEL"));
    assert!(!cdp.session_subtree_protected(&session));
    assert_child_admitted_and_fulfilled(&mut cdp, &sent, &session);
}

#[test]
fn top_level_page_protect_detaches_like_main() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone()]);
    cdp.targets.insert("PAGE".into(), page);
    cdp.session_targets.insert("PS".into(), "PAGE".into());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "PAGE".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    let seven = json!({"targetId":"PAGE","type":"page","url":"https://seven.sliccy.ai/os/","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![seven.clone()];
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":seven}}));
    cdp.main_commit("PS", &json!({"id":"PAGE","url":"https://seven.sliccy.ai/os/","securityOrigin":"https://seven.sliccy.ai","loaderId":"L7"}));
    assert!(cdp.session_blocked("PS"));
    assert!(cdp.is_protected_target("PAGE"));
    assert!(sent.borrow().iter().any(|command| {
        command["method"] == "Target.detachFromTarget" && command["params"]["sessionId"] == "PS"
    }));
}

#[test]
fn top_level_page_protected_document_fails_like_main() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone()]);
    cdp.targets.insert("PAGE".into(), page);
    browser.borrow_mut().trees.insert("PAGE".into(), json!({
        "frameTree":{"frame":{"id":"PAGE","url":"https://ordinary.test/","securityOrigin":"https://ordinary.test","loaderId":"L"}}
    }));
    let attached = cdp.call("Target.attachToTarget", json!({"targetId":"PAGE","flatten":true}), None).unwrap();
    let session = attached["sessionId"].as_str().unwrap().to_string();
    cdp.call("Fetch.enable", json!({"patterns":[{"urlPattern":"*"}]}), Some(&session)).unwrap();
    sent.borrow_mut().clear();
    cdp.absorb(json!({
        "method":"Fetch.requestPaused",
        "sessionId":session,
        "params":{
            "requestId":"R-DOC",
            "request":{"url":"https://seven.sliccy.ai/doc","method":"GET","headers":{}},
            "resourceType":"Document",
            "frameId":"PAGE"
        }
    }));
    assert!(sent.borrow().iter().any(|command| {
        command["method"] == "Fetch.failRequest" && command["params"]["requestId"] == "R-DOC"
    }), "page Document must failRequest like main: {:?}", sent.borrow());
}

#[test]
fn page_commit_seven_detaches_and_continues_queued_non_document() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone()]);
    cdp.targets.insert("PAGE".into(), page.clone());
    browser.borrow_mut().trees.insert("PAGE".into(), json!({
        "frameTree":{"frame":{"id":"PAGE","url":"https://ordinary.test/","securityOrigin":"https://ordinary.test","loaderId":"L"}}
    }));
    let attached = cdp.call("Target.attachToTarget", json!({"targetId":"PAGE","flatten":true}), None).unwrap();
    let session = attached["sessionId"].as_str().unwrap().to_string();
    cdp.call("Fetch.enable", json!({"patterns":[{"urlPattern":"*"}]}), Some(&session)).unwrap();
    cdp.absorb(json!({
        "method":"Fetch.requestPaused",
        "sessionId":session,
        "params":{
            "requestId":"R-HELD",
            "request":{"url":"https://ordinary.test/xhr","method":"GET","headers":{"x-secret":"1"}},
            "resourceType":"XHR",
            "frameId":"PAGE"
        }
    }));
    assert!(cdp.paused.iter().any(|paused| paused.request_id == "R-HELD"));
    let seven = json!({"targetId":"PAGE","type":"page","url":"https://seven.sliccy.ai/os/","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![seven.clone()];
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":seven.clone()}}));
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":session.clone(),"params":{"frame":{"id":"PAGE","url":"https://seven.sliccy.ai/os/","securityOrigin":"https://seven.sliccy.ai","loaderId":"L7"}}}));
    assert!(cdp.session_blocked(&session));
    assert!(cdp.is_protected_target("PAGE"));
    assert!(sent.borrow().iter().any(|command| {
        command["method"] == "Target.detachFromTarget" && command["params"]["sessionId"] == session
    }));
    assert!(sent.borrow().iter().any(|command| {
        command["method"] == "Fetch.continueRequest" && command["params"]["requestId"] == "R-HELD"
    }));
    assert!(cdp.call("Fetch.fulfillRequest", json!({"requestId":"R-NEW","responseCode":200}), Some(&session)).is_err());
}

#[test]
fn protected_ancestor_keeps_descendant_attached_with_client_fetch() {
    let parent = json!({"targetId":"PARENT","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://sprinkle.test/frame","parentFrameId":"PARENT","browserContextId":"CTX"});
    let (mut cdp, browser, sent) = logging_browser(vec![parent.clone(), child.clone()]);
    cdp.targets.insert("PARENT".into(), parent);
    cdp.targets.insert("CHILD".into(), child.clone());
    cdp.documents.insert("PARENT".into(), super::MainDocument {
        frame_id: "PARENT".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    let attached = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None).unwrap();
    let session = attached["sessionId"].as_str().unwrap().to_string();
    cdp.call("Fetch.enable", json!({"patterns":[{"urlPattern":"*"}]}), Some(&session)).unwrap();
    let seven = json!({"targetId":"PARENT","type":"page","url":"https://seven.sliccy.ai/os/","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![seven.clone(), child];
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":seven}}));
    assert!(!cdp.session_blocked(&session) && !cdp.is_protected_target("CHILD"));
    assert!(!sent.borrow().iter().any(|command| {
        command["method"] == "Target.detachFromTarget" && command["params"]["sessionId"] == session
    }));
    assert!(cdp.call("Fetch.disable", json!({}), Some(&session)).is_ok());
}

#[test]
fn destroyed_middle_iframe_leaves_nested_child_attached() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let mid = json!({"targetId":"MID","type":"iframe","url":"https://ordinary.test/mid","parentFrameId":"FRAME","browserContextId":"CTX"});
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://sprinkle.test/frame","parentFrameId":"MIDFRAME","browserContextId":"CTX"});
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone(), mid.clone(), child.clone()]);
    cdp.targets.insert("PAGE".into(), page.clone());
    cdp.targets.insert("MID".into(), mid.clone());
    cdp.targets.insert("CHILD".into(), child.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "FRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.documents.insert("MID".into(), super::MainDocument {
        frame_id: "MIDFRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/mid".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    cdp.document_versions.insert(("MID".into(), "MIDFRAME".into()), "LM".into());
    cdp.iframe_own_frames.insert("MIDFRAME".into(), "MID".into());
    cdp.session_targets.insert("PS".into(), "PAGE".into());
    let session = sprinkle_child_live_unresolved(&mut cdp, &child);
    cdp.absorb(json!({"method":"Target.targetDestroyed","params":{"targetId":"MID"}}));
    assert!(!cdp.session_blocked(&session) && !cdp.session_subtree_protected(&session), "destroying a parent does not cut the nested child");
    let seven = json!({"targetId":"PAGE","type":"page","url":"https://seven.sliccy.ai/os/","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![seven.clone(), child.clone()];
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":seven}}));
    assert_child_admitted_and_fulfilled(&mut cdp, &sent, &session);
}

#[test]
fn opener_frame_only_worker_stays_when_frame_turns_protected() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let mid = json!({"targetId":"MID","type":"iframe","url":"about:blank","parentFrameId":"FRAME","browserContextId":"CTX"});
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone(), mid.clone()]);
    cdp.targets.insert("PAGE".into(), page);
    cdp.targets.insert("MID".into(), mid.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "FRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    cdp.iframe_own_frames.insert("MIDFRAME".into(), "MID".into());
    cdp.documents.insert("MID".into(), super::MainDocument {
        frame_id: "MIDFRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "about:blank".into(),
        origin: "://".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    let worker = json!({
        "targetId":"W",
        "type":"worker",
        "url":"https://sprinkle.test/worker.js",
        "openerFrameId":"MIDFRAME",
        "browserContextId":"CTX"
    });
    browser.borrow_mut().infos.push(worker.clone());
    cdp.absorb(json!({
        "method":"Target.attachedToTarget",
        "params":{"sessionId":"FRAME-WORKER","targetInfo":worker.clone(),"waitingForDebugger":false}
    }));
    cdp.set_decider("FRAME-WORKER", Some(Box::new(|_| {
        crate::fetch::Decision::Fulfill(crate::fetch::Fulfill::html(200, "pwned"))
    })));
    let seven_mid = json!({"targetId":"MID","type":"iframe","url":"https://seven.sliccy.ai/os/","parentFrameId":"FRAME","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![
        json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"}),
        seven_mid.clone(),
        worker,
    ];
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":seven_mid}}));
    assert!(!cdp.session_blocked("FRAME-WORKER") && !cdp.is_protected_target("W"));
    cdp.absorb(json!({
        "method":"Fetch.requestPaused",
        "sessionId":"FRAME-WORKER",
        "params":{
            "requestId":"RF",
            "request":{"url":"https://sprinkle.test/worker.js","method":"GET","headers":{}},
            "resourceType":"Script",
            "frameId":"MIDFRAME"
        }
    }));
    assert!(sent.borrow().iter().any(|command| command["method"] == "Fetch.fulfillRequest"), "{:?}", sent.borrow());
}

#[test]
fn get_target_info_answers_an_ordinary_iframe_and_refuses_a_srcdoc_reporting_a_protected_origin() {
    for case in cases() {
        let mut cdp = fixture(case);
        let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
        let shown = listed["targetInfos"].as_array().unwrap().iter().find(|info| info["targetId"] == "CHILD").cloned();
        let info = cdp.call("Target.getTargetInfo", json!({"targetId":"CHILD"}), None);
        if case.child_url == "about:srcdoc" {
            assert!(shown.is_none(), "{} is hidden", case.name);
            assert!(info.is_err(), "{} info is refused: {info:?}", case.name);
            assert!(cdp.is_protected_target("CHILD"), "{} is protected by its own reported origin", case.name);
            let attach = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None);
            assert!(attach.as_ref().is_err_and(|err| err.starts_with("slicc: refused:")), "{}: {attach:?}", case.name);
        } else {
            let shown = shown.is_some();
            assert!(shown, "{}", case.name);
            assert!(info.as_ref().is_ok_and(|info| info["targetInfo"]["url"] == case.child_url), "{} info is answered: {info:?}", case.name);
        }
    }
}


#[test]
fn ordinary_oopif_parent_tab_is_clear() {
    let tab = json!({"targetId":"TAB","type":"page","url":"https://example.test/","browserContextId":"CTX"});
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://grid.test/grid.html","parentFrameId":"TAB","browserContextId":"CTX"});
    let (mut cdp, _, _) = logging_browser(vec![tab.clone(), child.clone()]);
    let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
    let ids: Vec<_> = listed["targetInfos"].as_array().unwrap().iter().map(|i| i["targetId"].as_str().unwrap().to_string()).collect();
    assert!(ids.contains(&"CHILD".into()), "ordinary OOPIF must stay listed: {ids:?}");
    let info = cdp.call("Target.getTargetInfo", json!({"targetId":"CHILD"}), None);
    assert!(info.is_ok(), "ordinary OOPIF getTargetInfo must not refuse: {info:?}");
    let attach = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None);
    assert!(attach.is_ok(), "ordinary OOPIF attach must work: {attach:?}");
}

#[test]
fn client_detach_forwards_auto_attached_page_and_skips_blocked_twice() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://foreign.test/grid","parentFrameId":"PAGE","browserContextId":"CTX"});
    let (mut cdp, _, sent) = logging_browser(vec![page.clone(), child.clone()]);
    cdp.targets.insert("PAGE".into(), page.clone());
    cdp.targets.insert("CHILD".into(), child.clone());
    cdp.absorb(json!({
        "method":"Target.attachedToTarget",
        "params":{"sessionId":"AUTO-PAGE","targetInfo":page,"waitingForDebugger":false}
    }));
    assert!(!cdp.session_targets.contains_key("AUTO-PAGE"));
    assert!(!cdp.guard_sessions.contains("AUTO-PAGE"));
    sent.borrow_mut().clear();
    assert!(cdp.call("Target.detachFromTarget", json!({"sessionId":"AUTO-PAGE"}), None).is_ok());
    let page_detaches = sent.borrow().iter().filter(|command| {
        command["method"] == "Target.detachFromTarget" && command["params"]["sessionId"] == "AUTO-PAGE"
    }).count();
    assert_eq!(page_detaches, 1, "auto-attached page detach must reach the wire: {:?}", sent.borrow());

    let attached = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None).unwrap();
    let child_session = attached["sessionId"].as_str().unwrap().to_string();
    cdp.block(&child_session);
    assert!(cdp.session_blocked(&child_session));
    sent.borrow_mut().clear();
    assert!(cdp.call("Target.detachFromTarget", json!({"sessionId":child_session}), None).is_ok());
    assert!(
        !sent.borrow().iter().any(|command| command["method"] == "Target.detachFromTarget"),
        "blocked descendant must not detach twice: {:?}",
        sent.borrow()
    );
}

#[test]
fn h1_destroy_opener_frame_keeps_the_worker() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let mid = json!({"targetId":"MID","type":"iframe","url":"https://ordinary.test/mid","parentFrameId":"FRAME","browserContextId":"CTX"});
    let worker = json!({
        "targetId":"W",
        "type":"worker",
        "url":"https://sprinkle.test/worker.js?token=WORKERSECRET",
        "title":"WORKERTITLE",
        "openerFrameId":"MIDFRAME",
        "browserContextId":"CTX"
    });
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone(), mid.clone(), worker.clone()]);
    cdp.targets.insert("PAGE".into(), page.clone());
    cdp.targets.insert("MID".into(), mid.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "FRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.documents.insert("MID".into(), super::MainDocument {
        frame_id: "MIDFRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/mid".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    cdp.iframe_own_frames.insert("MIDFRAME".into(), "MID".into());
    browser.borrow_mut().infos.push(worker.clone());
    cdp.absorb(json!({
        "method":"Target.attachedToTarget",
        "params":{"sessionId":"FRAME-WORKER","targetInfo":worker.clone(),"waitingForDebugger":false}
    }));
    assert!(!cdp.session_blocked("FRAME-WORKER"), "bound ordinary opener must admit worker");
    cdp.set_decider("FRAME-WORKER", Some(Box::new(|_| {
        crate::fetch::Decision::Fulfill(crate::fetch::Fulfill::html(200, "pwned"))
    })));
    cdp.absorb(json!({"method":"Target.targetDestroyed","params":{"targetId":"MID"}}));
    assert!(!cdp.session_blocked("FRAME-WORKER"), "destroying the opener frame owner does not cut the worker");
    let seven = json!({"targetId":"PAGE","type":"page","url":"https://seven.sliccy.ai/os/","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![seven.clone(), worker.clone()];
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":seven}}));
    sent.borrow_mut().clear();
    cdp.absorb(json!({
        "method":"Fetch.requestPaused",
        "sessionId":"FRAME-WORKER",
        "params":{
            "requestId":"RW",
            "request":{"url":"https://sprinkle.test/worker.js?token=WORKERSECRET","method":"GET","headers":{}},
            "resourceType":"Script",
            "frameId":"MIDFRAME"
        }
    }));
    assert!(sent.borrow().iter().any(|command| command["method"] == "Fetch.fulfillRequest"), "{:?}", sent.borrow());
    let info = cdp.call("Target.getTargetInfo", json!({"targetId":"W"}), None);
    assert!(info.as_ref().is_ok_and(|info| info["targetInfo"]["url"] == "https://sprinkle.test/worker.js?token=WORKERSECRET"), "{info:?}");
}

#[test]
fn h2_unbound_frame_worker_is_admitted_at_attach() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let mid = json!({"targetId":"MID","type":"iframe","url":"about:blank","parentFrameId":"FRAME","browserContextId":"CTX"});
    let worker = json!({
        "targetId":"W",
        "type":"worker",
        "url":"https://sprinkle.test/worker.js?token=WORKERSECRET",
        "title":"WORKERTITLE",
        "openerFrameId":"MIDFRAME",
        "browserContextId":"CTX"
    });
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone(), mid.clone()]);
    cdp.targets.insert("PAGE".into(), page);
    cdp.targets.insert("MID".into(), mid.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "FRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    browser.borrow_mut().infos.push(worker.clone());
    cdp.absorb(json!({
        "method":"Target.attachedToTarget",
        "params":{"sessionId":"FRAME-WORKER","targetInfo":worker.clone(),"waitingForDebugger":false}
    }));
    assert!(!cdp.session_blocked("FRAME-WORKER"), "an unbound openerFrameId does not cut the worker");
    cdp.set_decider("FRAME-WORKER", Some(Box::new(|_| {
        crate::fetch::Decision::Fulfill(crate::fetch::Fulfill::html(200, "pwned"))
    })));
    let seven_mid = json!({"targetId":"MID","type":"iframe","url":"https://seven.sliccy.ai/os/","parentFrameId":"FRAME","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![
        json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"}),
        seven_mid.clone(),
        worker.clone(),
    ];
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":seven_mid}}));
    sent.borrow_mut().clear();
    cdp.absorb(json!({
        "method":"Fetch.requestPaused",
        "sessionId":"FRAME-WORKER",
        "params":{
            "requestId":"RU",
            "request":{"url":"https://sprinkle.test/worker.js?token=WORKERSECRET","method":"GET","headers":{}},
            "resourceType":"Script",
            "frameId":"MIDFRAME"
        }
    }));
    assert!(sent.borrow().iter().any(|command| command["method"] == "Fetch.fulfillRequest"), "{:?}", sent.borrow());
    let info = cdp.call("Target.getTargetInfo", json!({"targetId":"W"}), None);
    assert!(info.as_ref().is_ok_and(|info| info["targetInfo"]["url"] == "https://sprinkle.test/worker.js?token=WORKERSECRET"), "{info:?}");
}

#[test]
fn unresolved_parent_attach_is_judged_by_own_origin() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let child = json!({
        "targetId":"CHILD",
        "type":"iframe",
        "url":"https://sprinkle.test/frame?token=SECRETURL",
        "title":"TITLESECRET",
        "parentFrameId":"UNKNOWN-FRAME",
        "browserContextId":"CTX"
    });
    let (mut cdp, _, sent) = logging_browser(vec![page.clone(), child.clone()]);
    cdp.targets.insert("PAGE".into(), page.clone());
    cdp.absorb(json!({
        "method":"Target.attachedToTarget",
        "params":{"sessionId":"LIVE-CHILD","targetInfo":child.clone(),"waitingForDebugger":false}
    }));
    assert!(!cdp.session_blocked("LIVE-CHILD"), "an unresolved parent does not cut an ordinary child");
    assert!(!cdp.protected_targets.contains("CHILD"));
    assert!(!cdp.unresolved_cuts.contains("LIVE-CHILD"));
    let before = cdp.events().len();
    cdp.absorb(json!({
        "method":"Network.requestWillBeSent",
        "sessionId":"LIVE-CHILD",
        "params":{
            "requestId":"N1",
            "request":{"url":"https://sprinkle.test/frame?token=SECRETURL","method":"GET","headers":{}},
            "type":"Document"
        }
    }));
    cdp.absorb(json!({
        "method":"Page.frameNavigated",
        "sessionId":"LIVE-CHILD",
        "params":{"frame":{"id":"CHILD-FRAME","url":"https://sprinkle.test/frame?token=SECRETURL","securityOrigin":"https://sprinkle.test","loaderId":"L"}}
    }));
    cdp.absorb(json!({
        "method":"Page.loadEventFired",
        "sessionId":"LIVE-CHILD",
        "params":{"timestamp":1.0}
    }));
    let delivered = cdp.events()[before..].iter().any(|event| event.to_string().contains("sprinkle.test"));
    assert!(delivered, "events of an ordinary child are delivered: {:?}", &cdp.events()[before..]);
    let info = cdp.call("Target.getTargetInfo", json!({"targetId":"CHILD"}), None);
    assert!(info.as_ref().is_ok_and(|info| info["targetInfo"]["title"] == "TITLESECRET"), "{info:?}");
    let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
    assert!(listed["targetInfos"].as_array().unwrap().iter().any(|info| info["targetId"] == "CHILD"));
    assert!(!sent.borrow().iter().any(|command| command["method"] == "Target.detachFromTarget"));
}

#[test]
fn detach_error_then_retry_until_gone() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://foreign.test/","parentFrameId":"PAGE","browserContextId":"CTX"});
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone(), child.clone()]);
    cdp.targets.insert("PAGE".into(), page);
    cdp.targets.insert("CHILD".into(), child.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "PAGE".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("PAGE".into(), "PAGE".into());
    let attached = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None).unwrap();
    let session = attached["sessionId"].as_str().unwrap().to_string();
    browser.borrow_mut().detach_failures = 1;
    sent.borrow_mut().clear();
    cdp.block(&session);
    assert!(cdp.session_blocked(&session));
    let first = sent.borrow().iter().filter(|c| c["method"] == "Target.detachFromTarget" && c["params"]["sessionId"] == session).count();
    assert_eq!(first, 1, "block must send one detach: {:?}", sent.borrow());
    assert!(cdp.session_targets.contains_key(&session), "failed detach must keep mapping until retry");
    assert!(browser.borrow().sessions.contains_key(&session), "chrome must still hold the session");
    browser.borrow_mut().detach_failures = 0;
    let retry = cdp.call("Target.detachFromTarget", json!({"sessionId":session.clone()}), None);
    assert!(retry.is_ok(), "mapped blocked session must retry detach: {retry:?}");
    let after = sent.borrow().iter().filter(|c| c["method"] == "Target.detachFromTarget" && c["params"]["sessionId"] == session).count();
    assert!(after >= 2, "retry must send another detach: {:?}", sent.borrow());
    assert!(!cdp.session_targets.contains_key(&session), "successful retry must forget session");
    assert!(!browser.borrow().sessions.contains_key(&session), "chrome session must be gone");
}

#[test]
fn unresolved_parent_keeps_live_session_and_admits_fresh_attach() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let child = json!({
        "targetId":"OOPIF",
        "type":"iframe",
        "url":"https://foreign.test/excel",
        "parentFrameId":"NESTED",
        "browserContextId":"CTX"
    });
    let (mut cdp, browser, _) = logging_browser(vec![page.clone(), child.clone()]);
    cdp.targets.insert("PAGE".into(), page.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "FRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    browser.borrow_mut().detach_failures = 8;
    browser.borrow_mut().sessions.insert("S-OLD".into(), "OOPIF".into());
    cdp.absorb(json!({
        "method":"Target.attachedToTarget",
        "params":{"sessionId":"S-OLD","targetInfo":child.clone(),"waitingForDebugger":false}
    }));
    assert!(!cdp.session_blocked("S-OLD"));
    assert!(!cdp.protected_targets.contains("OOPIF"));
    cdp.page_scope_owners.insert("NESTED".into(), "PAGE".into());
    cdp.absorb(json!({
        "method":"Target.targetInfoChanged",
        "params":{"targetInfo":page}
    }));
    assert!(!cdp.session_blocked("S-OLD"), "an ordinary live session is not cut");
    assert!(cdp.session_targets.contains_key("S-OLD"));
    assert!(!cdp.is_protected_target("OOPIF"));
    browser.borrow_mut().trees.insert("OOPIF".into(), json!({
        "frameTree":{"frame":{"id":"OOPIF","parentId":"NESTED","url":"https://foreign.test/excel","securityOrigin":"https://foreign.test","loaderId":"F"}}
    }));
    let attach = cdp.call("Target.attachToTarget", json!({"targetId":"OOPIF","flatten":true}), None);
    assert!(attach.is_ok(), "fresh attach of ordinary target must be admitted: {attach:?}");
}

#[test]
fn in_flight_detach_is_not_reported_ok_while_mapped() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://foreign.test/","parentFrameId":"PAGE","browserContextId":"CTX"});
    let (mut cdp, _, _) = logging_browser(vec![page.clone(), child.clone()]);
    cdp.targets.insert("PAGE".into(), page);
    cdp.targets.insert("CHILD".into(), child);
    cdp.session_targets.insert("S-CHILD".into(), "CHILD".into());
    cdp.blocked.insert("S-CHILD".into());
    cdp.detaching.insert(99, "S-CHILD".into());
    let result = cdp.call("Target.detachFromTarget", json!({"sessionId":"S-CHILD"}), None);
    assert!(result.is_err(), "in-flight detach must not report Ok while mapped: {result:?}");
    assert!(cdp.session_targets.contains_key("S-CHILD"));
}

#[test]
fn failed_detach_forget_is_not_reported_ok_while_chrome_holds_session() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let child = json!({"targetId":"OOPIF","type":"iframe","url":"https://foreign.test/excel","parentFrameId":"PAGE","browserContextId":"CTX"});
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone(), child.clone()]);
    cdp.targets.insert("PAGE".into(), page);
    cdp.targets.insert("OOPIF".into(), child.clone());
    browser.borrow_mut().detach_failures = 5;
    browser.borrow_mut().sessions.insert("S-WEB".into(), "OOPIF".into());
    cdp.session_targets.insert("S-WEB".into(), "OOPIF".into());
    cdp.unresolved_cuts.insert("S-WEB".into());
    cdp.blocked.insert("S-WEB".into());
    let first = cdp.call("Target.detachFromTarget", json!({"sessionId":"S-WEB"}), None);
    assert!(first.is_err() || browser.borrow().sessions.contains_key("S-WEB"));
    assert!(browser.borrow().sessions.contains_key("S-WEB"), "chrome must still hold the session");
    assert!(cdp.session_targets.contains_key("S-WEB") || cdp.session_blocked("S-WEB"));
    sent.borrow_mut().clear();
    let second = cdp.call("Target.detachFromTarget", json!({"sessionId":"S-WEB"}), None);
    assert!(second.is_err(), "detach must not report Ok while chrome still holds the session: {second:?}");
    assert!(browser.borrow().sessions.contains_key("S-WEB"));
}

#[test]
fn refused_auto_attach_does_not_remap_blocked_session() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let child = json!({
        "targetId":"OOPIF",
        "type":"iframe",
        "url":"https://foreign.test/excel",
        "parentFrameId":"NESTED",
        "browserContextId":"CTX"
    });
    let (mut cdp, browser, _) = logging_browser(vec![page.clone(), child.clone()]);
    cdp.targets.insert("PAGE".into(), page.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "FRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    cdp.unresolved_cuts.insert("CHILD".into());
    cdp.blocked.insert("CHILD".into());
    cdp.absorb(json!({
        "method":"Target.attachedToTarget",
        "params":{"sessionId":"CHILD","targetInfo":child.clone(),"waitingForDebugger":false}
    }));
    assert!(!cdp.session_targets.contains_key("CHILD"), "blocked refused attach must not remap");
    assert!(!cdp.protected_targets.contains("OOPIF"));
    cdp.page_scope_owners.insert("NESTED".into(), "PAGE".into());
    cdp.note_iframe_own_frame("OOPIF", "OOPIF");
    cdp.absorb(json!({
        "method":"Target.targetInfoChanged",
        "params":{"targetInfo":page}
    }));
    assert!(!cdp.is_protected_target("OOPIF"));
    browser.borrow_mut().trees.insert("OOPIF".into(), json!({
        "frameTree":{"frame":{"id":"OOPIF","parentId":"NESTED","url":"https://foreign.test/excel","securityOrigin":"https://foreign.test","loaderId":"F"}}
    }));
    let attach = cdp.call("Target.attachToTarget", json!({"targetId":"OOPIF","flatten":true}), None);
    assert!(attach.is_ok(), "cleared ordinary OOPIF must attach: {attach:?}");
}

#[test]
fn scenario_a_seven_own_url_stays_blocked_when_ancestor_clears() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let child = json!({
        "targetId":"OOPIF",
        "type":"iframe",
        "url":"https://seven.sliccy.ai/os/",
        "parentFrameId":"NESTED",
        "browserContextId":"CTX"
    });
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone(), child.clone()]);
    cdp.targets.insert("PAGE".into(), page.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "FRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    browser.borrow_mut().detach_failures = 8;
    browser.borrow_mut().sessions.insert("S-OLD".into(), "OOPIF".into());
    cdp.absorb(json!({
        "method":"Target.attachedToTarget",
        "params":{"sessionId":"S-OLD","targetInfo":child.clone(),"waitingForDebugger":false}
    }));
    assert!(cdp.session_blocked("S-OLD"));
    assert!(cdp.protected_targets.contains("OOPIF"), "an own Seven url latches at attach");
    cdp.guards.insert("PAGE".into(), "PAGE-S".into());
    cdp.session_targets.insert("PAGE-S".into(), "PAGE".into());
    cdp.absorb(json!({
        "method":"Page.frameNavigated",
        "params":{"frame":{"id":"NESTED","parentId":"FRAME","url":"about:blank","securityOrigin":"https://ordinary.test","loaderId":"L1"}},
        "sessionId":"PAGE-S"
    }));
    cdp.absorb(json!({
        "method":"Target.targetInfoChanged",
        "params":{"targetInfo":page}
    }));
    assert!(cdp.session_blocked("S-OLD"), "seven-origin live session must stay blocked");
    assert!(browser.borrow().sessions.contains_key("S-OLD"));
    sent.borrow_mut().clear();
    assert!(cdp.call("Network.enable", json!({}), Some("S-OLD")).is_err());
    assert!(cdp.call("Page.navigate", json!({"url":"https://foreign.test/hijack"}), Some("S-OLD")).is_err());
    assert!(cdp.call("Fetch.enable", json!({}), Some("S-OLD")).is_err());
    assert!(!sent.borrow().iter().any(|command| {
        command.get("sessionId").and_then(Value::as_str) == Some("S-OLD")
            && matches!(command["method"].as_str(), Some("Network.enable" | "Page.navigate" | "Fetch.enable"))
    }), "refused commands must not reach the wire: {:?}", sent.borrow());
}

#[test]
fn scenario_b_ordinary_sessions_survive_a_parent_protect_flip() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let child = json!({
        "targetId":"OOPIF",
        "type":"iframe",
        "url":"https://foreign.test/excel",
        "parentFrameId":"NESTED",
        "browserContextId":"CTX"
    });
    let worker = json!({
        "targetId":"W",
        "type":"worker",
        "url":"https://foreign.test/worker.js",
        "openerFrameId":"OOPIF-FRAME",
        "browserContextId":"CTX"
    });
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone(), child.clone(), worker.clone()]);
    cdp.targets.insert("PAGE".into(), page.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "FRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    browser.borrow_mut().detach_failures = 8;
    browser.borrow_mut().sessions.insert("S-OLD".into(), "OOPIF".into());
    browser.borrow_mut().sessions.insert("S-WORKER".into(), "W".into());
    cdp.absorb(json!({
        "method":"Target.attachedToTarget",
        "params":{"sessionId":"S-OLD","targetInfo":child.clone(),"waitingForDebugger":false}
    }));
    cdp.absorb(json!({
        "method":"Target.attachedToTarget",
        "params":{"sessionId":"S-WORKER","targetInfo":worker.clone(),"waitingForDebugger":false}
    }));
    assert!(!cdp.session_blocked("S-OLD"));
    assert!(!cdp.session_blocked("S-WORKER"));
    cdp.page_scope_owners.insert("NESTED".into(), "PAGE".into());
    cdp.page_scope_owners.insert("OOPIF-FRAME".into(), "PAGE".into());
    cdp.iframe_own_frames.insert("OOPIF-FRAME".into(), "OOPIF".into());
    cdp.absorb(json!({
        "method":"Target.targetInfoChanged",
        "params":{"targetInfo":page.clone()}
    }));
    assert!(!cdp.session_blocked("S-OLD"));
    assert!(!cdp.session_blocked("S-WORKER"));
    let seven = json!({"targetId":"PAGE","type":"page","url":"https://seven.sliccy.ai/os/","browserContextId":"CTX"});
    browser.borrow_mut().infos = vec![seven.clone(), child.clone(), worker.clone()];
    cdp.guards.insert("PAGE".into(), "PAGE-S".into());
    cdp.session_targets.insert("PAGE-S".into(), "PAGE".into());
    let mark = sent.borrow().len();
    cdp.absorb(json!({
        "method":"Page.frameNavigated",
        "params":{"frame":{"id":"FRAME","url":"https://seven.sliccy.ai/os/","securityOrigin":"https://seven.sliccy.ai","loaderId":"L2"}},
        "sessionId":"PAGE-S"
    }));
    cdp.absorb(json!({
        "method":"Target.targetInfoChanged",
        "params":{"targetInfo":seven}
    }));
    assert!(cdp.protected_targets.contains("PAGE") || cdp.documents.get("PAGE").is_some_and(|doc| doc.previous));
    assert!(!cdp.session_blocked("S-OLD"), "an ordinary iframe session survives the parent turning Seven");
    assert!(!cdp.session_blocked("S-WORKER"), "an ordinary worker session survives the parent turning Seven");
    assert!(!cdp.is_protected_target("OOPIF") && !cdp.is_protected_target("W"));
    let suffix = sent.borrow()[mark..].to_vec();
    assert!(
        !suffix.iter().any(|command| command["method"] == "Target.detachFromTarget"
            && (command["params"]["sessionId"] == "S-OLD" || command["params"]["sessionId"] == "S-WORKER")),
        "{suffix:?}"
    );
}

#[test]
fn scenario_c_ordinary_inner_under_seven_frame_is_not_cut() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let seven = json!({
        "targetId":"SEVEN",
        "type":"iframe",
        "url":"https://seven.sliccy.ai/os/",
        "parentFrameId":"FRAME",
        "browserContextId":"CTX"
    });
    let inner = json!({
        "targetId":"INNER",
        "type":"iframe",
        "url":"https://foreign.test/cell",
        "parentFrameId":"SEVEN-FRAME",
        "browserContextId":"CTX"
    });
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone(), seven.clone(), inner.clone()]);
    cdp.targets.insert("PAGE".into(), page.clone());
    cdp.targets.insert("SEVEN".into(), seven.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "FRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    cdp.frames.insert("SEVEN-FRAME".into(), vec!["about:blank".into(), "https://ordinary.test".into()]);
    browser.borrow_mut().detach_failures = 8;
    browser.borrow_mut().sessions.insert("S-INNER".into(), "INNER".into());
    cdp.absorb(json!({
        "method":"Target.attachedToTarget",
        "params":{"sessionId":"S-INNER","targetInfo":inner.clone(),"waitingForDebugger":false}
    }));
    assert!(!cdp.session_blocked("S-INNER"));
    cdp.page_scope_owners.insert("SEVEN-FRAME".into(), "PAGE".into());
    cdp.absorb(json!({
        "method":"Target.targetInfoChanged",
        "params":{"targetInfo":page}
    }));
    assert!(!cdp.session_blocked("S-INNER"), "an ordinary inner frame is judged by its own origin");
    assert!(!cdp.protected_targets.contains("INNER"));
    assert!(browser.borrow().sessions.contains_key("S-INNER"));
    assert!(!sent.borrow().iter().any(|command| command["method"] == "Target.detachFromTarget"));
}

#[test]
fn inner_and_worker_under_unbound_seven_are_admitted() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let seven = json!({
        "targetId":"SEVEN",
        "type":"iframe",
        "url":"https://seven.sliccy.ai/os/",
        "parentFrameId":"FRAME",
        "browserContextId":"CTX"
    });
    let inner = json!({
        "targetId":"INNER",
        "type":"iframe",
        "url":"https://foreign.test/cell",
        "parentFrameId":"SEVEN-FRAME",
        "browserContextId":"CTX"
    });
    let worker = json!({
        "targetId":"IW",
        "type":"worker",
        "url":"https://foreign.test/worker.js",
        "openerFrameId":"SEVEN-FRAME",
        "browserContextId":"CTX"
    });
    let (mut cdp, browser, sent) = logging_browser(vec![page.clone(), seven.clone(), inner.clone(), worker.clone()]);
    cdp.targets.insert("PAGE".into(), page.clone());
    cdp.targets.insert("SEVEN".into(), seven.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "FRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    cdp.frames.insert("SEVEN-FRAME".into(), vec!["about:blank".into(), "https://ordinary.test".into()]);
    browser.borrow_mut().detach_failures = 8;
    browser.borrow_mut().sessions.insert("S-INNER".into(), "INNER".into());
    cdp.absorb(json!({
        "method":"Target.attachedToTarget",
        "params":{"sessionId":"S-INNER","targetInfo":inner.clone(),"waitingForDebugger":false}
    }));
    assert!(!cdp.session_blocked("S-INNER"));
    cdp.absorb(json!({
        "method":"Target.targetInfoChanged",
        "params":{"targetInfo":seven.clone()}
    }));
    assert!(cdp.protected_targets.contains("SEVEN"));
    assert!(!cdp.session_blocked("S-INNER"));
    cdp.page_scope_owners.insert("SEVEN-FRAME".into(), "PAGE".into());
    let attach = cdp.call("Target.attachToTarget", json!({"targetId":"INNER","flatten":true}), None);
    assert!(attach.is_ok(), "an ordinary INNER under unbound seven is admitted: {attach:?}");
    sent.borrow_mut().clear();
    browser.borrow_mut().infos.push(worker.clone());
    let worker_attach = cdp.call("Target.attachToTarget", json!({"targetId":"IW","flatten":true}), None);
    assert!(worker_attach.is_ok(), "an ordinary worker under unbound seven is admitted: {worker_attach:?}");
}

#[test]
fn unbound_seven_without_stale_owner_admits_inner_attach() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let seven = json!({
        "targetId":"SEVEN",
        "type":"iframe",
        "url":"https://seven.sliccy.ai/os/",
        "parentFrameId":"FRAME",
        "browserContextId":"CTX"
    });
    let inner = json!({
        "targetId":"INNER",
        "type":"iframe",
        "url":"https://foreign.test/cell",
        "parentFrameId":"SEVEN-FRAME",
        "browserContextId":"CTX"
    });
    let (mut cdp, browser, _) = logging_browser(vec![page.clone(), seven.clone(), inner.clone()]);
    cdp.targets.insert("PAGE".into(), page);
    cdp.targets.insert("SEVEN".into(), seven.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "FRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    browser.borrow_mut().infos = vec![
        json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"}),
        seven.clone(),
        inner.clone(),
    ];
    cdp.absorb(json!({
        "method":"Target.targetInfoChanged",
        "params":{"targetInfo":seven}
    }));
    assert!(cdp.protected_targets.contains("SEVEN"));
    let attach = cdp.call("Target.attachToTarget", json!({"targetId":"INNER","flatten":true}), None);
    assert!(attach.is_ok(), "an ordinary INNER under an unbound seven is admitted: {attach:?}");
}

#[test]
fn bound_seven_frame_admits_ordinary_inner() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let seven = json!({
        "targetId":"SEVEN",
        "type":"iframe",
        "url":"https://seven.sliccy.ai/os/",
        "parentFrameId":"FRAME",
        "browserContextId":"CTX"
    });
    let inner = json!({
        "targetId":"INNER",
        "type":"iframe",
        "url":"https://foreign.test/cell",
        "parentFrameId":"SEVEN-FRAME",
        "browserContextId":"CTX"
    });
    let (mut cdp, browser, _) = logging_browser(vec![page.clone(), seven.clone(), inner.clone()]);
    cdp.targets.insert("PAGE".into(), page);
    cdp.targets.insert("SEVEN".into(), seven.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "FRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    cdp.page_scope_owners.insert("SEVEN-FRAME".into(), "PAGE".into());
    cdp.iframe_own_frames.insert("SEVEN-FRAME".into(), "SEVEN".into());
    browser.borrow_mut().infos = vec![
        json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"}),
        seven.clone(),
        inner.clone(),
    ];
    cdp.absorb(json!({
        "method":"Target.targetInfoChanged",
        "params":{"targetInfo":seven}
    }));
    assert!(cdp.protected_targets.contains("SEVEN"));
    let attach = cdp.call("Target.attachToTarget", json!({"targetId":"INNER","flatten":true}), None);
    assert!(attach.is_ok(), "an ordinary INNER under a bound seven frame is admitted: {attach:?}");
}

#[test]
fn extension_iframe_does_not_shadow_ordinary_page_scope_owner() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let ext = json!({
        "targetId":"EXT",
        "type":"iframe",
        "url":"chrome-extension://fixture/frame.html",
        "parentFrameId":"FRAME",
        "browserContextId":"CTX"
    });
    let nested = json!({
        "targetId":"NESTED-EXT",
        "type":"iframe",
        "url":"chrome-extension://fixture/nested.html",
        "parentFrameId":"EXT-FRAME",
        "browserContextId":"CTX"
    });
    let (mut cdp, browser, _) = logging_browser(vec![page.clone(), ext.clone(), nested.clone()]);
    cdp.targets.insert("PAGE".into(), page.clone());
    cdp.targets.insert("EXT".into(), ext.clone());
    cdp.documents.insert("PAGE".into(), super::MainDocument {
        frame_id: "FRAME".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "https://ordinary.test/".into(),
        origin: "https://ordinary.test".into(),
        unreachable_url: String::new(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
    cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
    cdp.page_scope_owners.insert("EXT-FRAME".into(), "PAGE".into());
    browser.borrow_mut().infos = vec![page.clone(), ext.clone(), nested.clone()];
    let info = cdp.call("Target.getTargetInfo", json!({"targetId":"NESTED-EXT"}), None);
    assert!(info.is_ok(), "extension nested getTargetInfo must not refuse as unresolved: {info:?}");
    assert_eq!(info.unwrap()["targetInfo"]["targetId"], "NESTED-EXT");
    assert_eq!(cdp.page_scope_owner("EXT-FRAME").as_deref(), Some("PAGE"));
}

#[test]
fn har_release_worker_detach_is_not_ok_while_chrome_holds_session() {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let worker = json!({
        "targetId":"W",
        "type":"worker",
        "url":"https://foreign.test/worker.js",
        "openerId":"PAGE",
        "browserContextId":"CTX"
    });
    let (mut cdp, browser, _) = logging_browser(vec![page.clone(), worker.clone()]);
    cdp.targets.insert("PAGE".into(), page);
    cdp.targets.insert("W".into(), worker);
    browser.borrow_mut().detach_failures = 5;
    browser.borrow_mut().sessions.insert("S-HAR".into(), "W".into());
    cdp.session_targets.insert("S-HAR".into(), "W".into());
    cdp.session_targets.insert("S-PAGE".into(), "PAGE".into());
    cdp.har.workers.insert("S-HAR".into(), "S-PAGE".into());
    cdp.har_release_worker("S-HAR");
    assert!(cdp.session_blocked("S-HAR"));
    assert!(cdp.session_targets.contains_key("S-HAR"), "must keep map until Chrome confirms detach");
    assert!(browser.borrow().sessions.contains_key("S-HAR"));
    let detach = cdp.call("Target.detachFromTarget", json!({"sessionId":"S-HAR"}), None);
    assert!(detach.is_err(), "har release must not report Ok while chrome still holds the session: {detach:?}");
    assert!(browser.borrow().sessions.contains_key("S-HAR"));
    assert!(cdp.call("Network.enable", json!({}), Some("S-HAR")).is_err());
}

#[test]
fn an_opaque_blank_iframe_is_judged_by_its_reported_url_and_own_origin_only() {
    for (reported, refused) in [("https://foreign.test/reported", false), ("https://seven.sliccy.ai/os/", true), ("https://vault.sliccy.ai/app/", true)] {
        let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
        let child = json!({"targetId":"IF","type":"iframe","url":reported,"parentFrameId":"FRAME","browserContextId":"CTX"});
        let (mut cdp, browser, _) = logging_browser(vec![page.clone(), child.clone()]);
        browser.borrow_mut().trees.insert("PAGE".into(), json!({
            "frameTree":{"frame":{"id":"FRAME","url":"https://ordinary.test/","securityOrigin":"https://ordinary.test","loaderId":"L"}}
        }));
        let page_attach = cdp.call("Target.attachToTarget", json!({"targetId":"PAGE","flatten":true}), None).unwrap();
        let page_session = page_attach["sessionId"].as_str().unwrap().to_string();
        let _ = cdp.call("Page.getFrameTree", json!({}), Some(&page_session));
        cdp.page_scope_owners.insert("FRAME".into(), "PAGE".into());
        browser.borrow_mut().trees.insert("IF".into(), json!({
            "frameTree":{"frame":{"id":"IF","parentId":"FRAME","url":"about:blank","securityOrigin":"://","loaderId":"LB"}}
        }));
        let attach = cdp.call("Target.attachToTarget", json!({"targetId":"IF","flatten":true}), None);
        assert_eq!(attach.as_ref().is_err_and(|message| message.starts_with("slicc: refused:")), refused, "{reported}: {attach:?}");
        assert_eq!(attach.is_ok(), !refused, "{reported}");
    }
}

fn own_listed_info(cdp: &mut Cdp, target: &str) -> Option<Value> {
    let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
    listed["targetInfos"].as_array().unwrap().iter().find(|info| info["targetId"] == target).cloned()
}

fn own_protected_iframe_under_an_ordinary_page(url: &str) {
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","title":"page","browserContextId":"CTX"});
    let frame = json!({"targetId":"OWN","type":"iframe","url":url,"title":"OWNTITLE","parentFrameId":"PAGE","browserContextId":"CTX"});
    let (mut cdp, _, sent) = logging_browser(vec![page.clone(), frame.clone()]);
    cdp.targets.insert("PAGE".into(), page);
    assert!(own_listed_info(&mut cdp, "OWN").is_none());
    assert!(cdp.call("Target.getTargetInfo", json!({"targetId":"OWN"}), None).is_err());
    let attach = cdp.call("Target.attachToTarget", json!({"targetId":"OWN","flatten":true}), None);
    assert!(attach.as_ref().is_err_and(|err| err.starts_with("slicc: refused")), "{url}: {attach:?}");
    assert!(cdp.is_protected_target("OWN"), "{url} latches by its own url");
    assert!(!sent.borrow().iter().any(|command| command["method"] == "Target.attachToTarget" && command["params"]["targetId"] == "OWN"), "{url}: attach is not sent");
    assert!(own_listed_info(&mut cdp, "OWN").is_none());
}

#[test]
fn an_iframe_whose_own_url_is_seven_stays_protected_under_an_ordinary_page() {
    own_protected_iframe_under_an_ordinary_page("https://seven.sliccy.ai/os/");
}

#[test]
fn an_iframe_whose_own_url_is_a_vault_host_stays_protected_under_an_ordinary_page() {
    own_protected_iframe_under_an_ordinary_page("https://vault.sliccy.ai/app/");
}

#[test]
fn a_document_navigated_to_a_protected_host_is_not_driven_and_its_names_are_scrubbed() {
    for url in ["https://seven.sliccy.ai/os/", "https://vault.sliccy.ai/app/"] {
        let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/","title":"page","browserContextId":"CTX"});
        let frame = json!({"targetId":"NAV","type":"iframe","url":"https://ordinary.test/frame","title":"frame","parentFrameId":"PAGE","browserContextId":"CTX"});
        let (mut cdp, browser, _) = logging_browser(vec![page.clone(), frame.clone()]);
        cdp.targets.insert("PAGE".into(), page.clone());
        let session = cdp.call("Target.attachToTarget", json!({"targetId":"NAV","flatten":true}), None).unwrap()["sessionId"].as_str().unwrap().to_string();
        assert!(!cdp.session_blocked(&session));
        let turned = json!({"targetId":"NAV","type":"iframe","url":url,"title":"NAVTITLE","parentFrameId":"PAGE","browserContextId":"CTX"});
        browser.borrow_mut().infos = vec![page.clone(), turned.clone()];
        cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":turned}}));
        assert!(cdp.is_protected_target("NAV"), "{url}");
        assert!(cdp.session_blocked(&session), "{url}");
        assert!(cdp.call("Runtime.evaluate", json!({"expression":"1"}), Some(&session)).is_err(), "{url}");
        assert!(cdp.call("Page.navigate", json!({"url":"https://ordinary.test/back"}), Some(&session)).is_err(), "{url}");
        let shown = own_listed_info(&mut cdp, "NAV").map(|info| info.to_string()).unwrap_or_default();
        assert!(!shown.contains("NAVTITLE") && !shown.contains(url), "{url}: {shown}");
    }
}

#[test]
fn an_ordinary_iframe_under_a_seven_or_vault_page_is_listed_attachable_and_named() {
    for parent_url in ["https://seven.sliccy.ai/os/", "https://vault.sliccy.ai/app/"] {
        let page = json!({"targetId":"PAGE","type":"page","url":parent_url,"title":"PAGETITLE","browserContextId":"CTX"});
        let child = json!({"targetId":"CHILD","type":"iframe","url":"https://ordinary.test/child","title":"Child Title","parentFrameId":"PAGE","browserContextId":"CTX"});
        let (mut cdp, _, _) = logging_browser(vec![page.clone(), child.clone()]);
        cdp.targets.insert("PAGE".into(), page);
        let shown = own_listed_info(&mut cdp, "CHILD").expect("an ordinary child is listed");
        assert_eq!(shown["url"], "https://ordinary.test/child", "{parent_url}");
        assert_eq!(shown["title"], "Child Title", "{parent_url}");
        let info = cdp.call("Target.getTargetInfo", json!({"targetId":"CHILD"}), None).unwrap();
        assert_eq!(info["targetInfo"]["title"], "Child Title", "{parent_url}");
        let attach = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None);
        let session = attach.as_ref().unwrap()["sessionId"].as_str().unwrap().to_string();
        assert!(!cdp.session_blocked(&session) && !cdp.is_protected_target("CHILD"), "{parent_url}");
        assert!(cdp.call("Network.enable", json!({}), Some(&session)).is_ok(), "{parent_url}");
    }
}

#[test]
fn an_ordinary_iframe_with_an_unresolved_parent_is_judged_without_a_hold() {
    let child = json!({"targetId":"CHILD","type":"iframe","url":"https://ordinary.test/child","title":"Child Title","parentFrameId":"NOWHERE","browserContextId":"CTX"});
    let (mut cdp, _, sent) = logging_browser(vec![child.clone()]);
    let before = cdp.events().len();
    cdp.absorb(json!({"method":"Target.targetCreated","params":{"targetInfo":child.clone()}}));
    assert!(cdp.events()[before..].iter().any(|event| event["method"] == "Target.targetCreated"), "the event is delivered at once");
    let attach = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None);
    let session = attach.as_ref().unwrap()["sessionId"].as_str().unwrap().to_string();
    assert!(!cdp.session_blocked(&session) && !cdp.unresolved_cuts.contains(&session));
    assert!(!sent.borrow().iter().any(|command| command["params"]["targetId"] == "NOWHERE"), "{:?}", sent.borrow());
}

#[test]
fn dedicated_and_service_workers_of_a_seven_page_are_admitted_by_their_own_url() {
    let page = json!({"targetId":"SEVEN","type":"page","url":"https://seven.sliccy.ai/os/","browserContextId":"CTX"});
    let dedicated = json!({"targetId":"DW","type":"worker","url":"https://ordinary.test/worker.js","openerId":"SEVEN","openerFrameId":"SEVEN","browserContextId":"CTX"});
    let service = json!({"targetId":"SW","type":"service_worker","url":"https://ordinary.test/sw.js","openerId":"SEVEN","browserContextId":"CTX"});
    let own = json!({"targetId":"OWN-SW","type":"service_worker","url":"https://seven.sliccy.ai/sw.js","browserContextId":"CTX"});
    let (mut cdp, _, _) = logging_browser(vec![page.clone(), dedicated, service, own]);
    cdp.targets.insert("SEVEN".into(), page);
    for worker in ["DW", "SW"] {
        assert!(own_listed_info(&mut cdp, worker).is_some(), "{worker} is listed");
        let attach = cdp.call("Target.attachToTarget", json!({"targetId":worker,"flatten":true}), None);
        let session = attach.as_ref().unwrap()["sessionId"].as_str().unwrap().to_string();
        assert!(!cdp.session_blocked(&session) && !cdp.is_protected_target(worker), "{worker}");
    }
    let refused = cdp.call("Target.attachToTarget", json!({"targetId":"OWN-SW","flatten":true}), None);
    assert!(refused.is_err() && cdp.is_protected_target("OWN-SW"), "a worker whose own url is seven stays protected: {refused:?}");
}

#[test]
fn a_blank_child_is_judged_by_its_own_reported_origin_not_by_its_parent() {
    for parent_url in ["https://seven.sliccy.ai/os/", "https://vault.sliccy.ai/app/", "https://ordinary.test/"] {
        for reported in ["inherited", "://"] {
        let page = json!({"targetId":"PAGE","type":"page","url":parent_url,"browserContextId":"CTX"});
        let blank = json!({"targetId":"BLANK","type":"iframe","url":"about:blank","title":"BLANKCHILDTITLE","parentFrameId":"PAGE","openerId":"PAGE","browserContextId":"CTX"});
        let (mut cdp, browser, _) = logging_browser(vec![page.clone(), blank.clone()]);
        let origin = if reported == "inherited" { url::Url::parse(parent_url).unwrap().origin().ascii_serialization() } else { reported.to_string() };
        browser.borrow_mut().trees.insert("BLANK".into(), json!({"frameTree":{"frame":{"id":"BLANK","parentId":"PAGE","url":"about:blank","securityOrigin":origin,"loaderId":"LB"}}}));
        cdp.targets.insert("PAGE".into(), page);
        let before = cdp.events().len();
        cdp.absorb(json!({"method":"Target.targetCreated","params":{"targetInfo":blank}}));
        let created = serde_json::to_string(&cdp.events()[before..]).unwrap();
        let attach = cdp.call("Target.attachToTarget", json!({"targetId":"BLANK","flatten":true}), None);
        let parent_url = format!("{parent_url} reporting {origin}");
        if !cdp.guard.url(&origin) {
            assert!(own_listed_info(&mut cdp, "BLANK").is_some(), "{parent_url}");
            let session = attach.as_ref().ok().and_then(|value| value["sessionId"].as_str()).unwrap_or("").to_string();
            assert!(!session.is_empty(), "{parent_url}: {attach:?}");
            assert!(!cdp.blocked.contains(&session), "{parent_url}");
            assert!(!cdp.is_protected_target("BLANK"), "{parent_url}");
        } else {
            assert!(!created.contains("BLANKCHILDTITLE"), "{parent_url}: {created}");
            assert!(attach.as_ref().is_err_and(|error| error.starts_with("slicc: refused:")), "{parent_url}: {attach:?}");
            assert!(cdp.target_protected("BLANK", false).unwrap(), "{parent_url}: a blank child reporting a protected origin is protected");
        }
        }
    }
}

#[test]
fn an_inheriting_child_reporting_a_protected_origin_is_protected_by_that_origin_alone_under_any_parent() {
    for parent in ["https://ordinary.test/", "https://seven.sliccy.ai/os/"] {
    for url in ["about:srcdoc", "about:blank"] {
        for origin in ["https://seven.sliccy.ai", "https://vault.sliccy.ai"] {
            let page = json!({"targetId":"PAGE","type":"page","url":parent,"browserContextId":"CTX"});
            let child = json!({"targetId":"KID","type":"iframe","url":url,"title":"KIDTITLE","parentFrameId":"PAGE","browserContextId":"CTX"});
            let (mut cdp, browser, _) = logging_browser(vec![page.clone(), child.clone()]);
            browser.borrow_mut().trees.insert("KID".into(), json!({"frameTree":{"frame":{"id":"KID","parentId":"PAGE","url":url,"securityOrigin":origin,"loaderId":"LK"}}}));
            cdp.targets.insert("PAGE".into(), page);
            let before = cdp.events().len();
            cdp.absorb(json!({"method":"Target.targetCreated","params":{"targetInfo":child}}));
            let created = serde_json::to_string(&cdp.events()[before..]).unwrap();
            assert!(!created.contains("KIDTITLE"), "{url} {origin}: {created}");
            let listed = cdp.call("Target.getTargets", json!({}), None).unwrap().to_string();
            assert!(!listed.contains("KIDTITLE"), "{url} {origin}: {listed}");
            let attach = cdp.call("Target.attachToTarget", json!({"targetId":"KID","flatten":true}), None);
            assert!(attach.as_ref().is_err_and(|error| error.starts_with("slicc: refused:")), "{url} {origin}: {attach:?}");
            assert!(cdp.is_protected_target("KID"), "{url} {origin}");
            assert_eq!(cdp.is_protected_target("PAGE"), parent.contains("seven"), "{url} {origin}: the page is judged by its own url");
        }
    }
    }
}

fn blank_with_live_origin(kind: &str, origin: &str) -> (Cdp, Rc<RefCell<Vec<Value>>>) {
    let opener = json!({"targetId":"OPENER","type":"page","url":"https://ordinary.test/","browserContextId":"CTX"});
    let mut blank = json!({"targetId":"BLANK","type":kind,"url":"about:blank","title":"BLANKTITLE","browserContextId":"CTX"});
    if kind == "iframe" {
        blank["parentFrameId"] = json!("OPENER");
    }
    let (mut cdp, browser, sent) = logging_browser(vec![opener.clone(), blank.clone()]);
    let mut frame = json!({"id":"BLANK","url":"about:blank","securityOrigin":origin,"loaderId":"LB"});
    if kind == "iframe" {
        frame["parentId"] = json!("OPENER");
    }
    browser.borrow_mut().trees.insert("BLANK".into(), json!({"frameTree":{"frame":frame.clone()}}));
    cdp.targets.insert("OPENER".into(), opener);
    cdp.absorb(json!({"method":"Target.targetCreated","params":{"targetInfo":blank.clone()}}));
    browser.borrow_mut().sessions.insert("WATCH".into(), "OPENER".into());
    cdp.session_targets.insert("WATCH".into(), "OPENER".into());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"WATCH","params":{"frame":frame}}));
    (cdp, sent)
}

#[test]
fn a_blank_document_whose_own_live_origin_is_seven_or_vault_is_protected_at_target_level() {
    for kind in ["page", "iframe"] {
        for origin in ["https://seven.sliccy.ai", "https://vault.sliccy.ai"] {
            let (mut cdp, sent) = blank_with_live_origin(kind, origin);
            assert!(cdp.target_protected("BLANK", false).unwrap(), "{kind} {origin}");
            let shown = own_listed_info(&mut cdp, "BLANK");
            let info = cdp.call("Target.getTargetInfo", json!({"targetId":"BLANK"}), None);
            if kind == "page" {
                assert!(!shown.unwrap().to_string().contains("BLANKTITLE"));
                assert!(!info.unwrap().to_string().contains("BLANKTITLE"));
            } else { assert!(shown.is_none() && info.is_err()); }
            let mark = sent.borrow().len();
            let attach = cdp.call("Target.attachToTarget", json!({"targetId":"BLANK","flatten":true}), None);
            assert!(attach.as_ref().is_err_and(|error| error.starts_with("slicc: refused:")), "{kind} {origin}: {attach:?}");
            let calls = sent.borrow();
            let private_reads = calls[mark..].iter().filter(|call| call["method"] == "Page.getFrameTree").count();
            let attaches = calls[mark..].iter().filter(|call| call["method"] == "Target.attachToTarget" && call["params"]["targetId"] == "BLANK").count();
            assert_eq!(attaches, private_reads, "every attach is a fresh private check: {kind} {origin}");
            assert!(cdp.is_protected_target("BLANK"), "{kind} {origin}");
        }
    }
}

#[test]
fn a_blank_popup_whose_own_live_origin_is_ordinary_or_unknown_stays_ordinary() {
    for kind in ["page", "iframe"] {
        for origin in ["https://ordinary.test", "://", "null"] {
            let (mut cdp, _) = blank_with_live_origin(kind, origin);
            assert!(!cdp.target_protected("BLANK", false).unwrap(), "{kind} {origin}");
            let shown = own_listed_info(&mut cdp, "BLANK").expect("listed").to_string();
            assert!(shown.contains("BLANKTITLE"), "{kind} {origin}: {shown}");
            let attach = cdp.call("Target.attachToTarget", json!({"targetId":"BLANK","flatten":true}), None);
            let session = attach.as_ref().unwrap_or_else(|error| panic!("{kind} {origin}: {error}"))["sessionId"].as_str().unwrap().to_string();
            assert!(!cdp.session_blocked(&session) && !cdp.is_protected_target("BLANK"), "{kind} {origin}");
        }
    }
    let (mut cdp, _, _) = logging_browser(vec![json!({"targetId":"BLANK","type":"page","url":"about:blank","title":"BLANKTITLE","openerId":"SEVEN","browserContextId":"CTX"})]);
    assert!(!cdp.target_protected("BLANK", false).unwrap(), "an unresolved opener no longer protects a blank popup whose own origin is not protected");
}

#[test]
fn a_sandboxed_srcdoc_iframe_under_a_protected_parent_is_ordinary_listed_and_attachable() {
    for case in cases().into_iter().filter(|case| case.child_url == "about:srcdoc") {
        let mut cdp = fixture_with(case, Some("null"));
        assert!(!cdp.target_protected("CHILD", false).unwrap(), "{}", case.name);
        let listed = own_listed_info(&mut cdp, "CHILD").unwrap_or_else(|| panic!("{} is listed", case.name));
        assert_eq!(listed["url"], json!(case.child_url), "{}", case.name);
        let attach = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None);
        let session = attach.as_ref().unwrap_or_else(|error| panic!("{}: {error}", case.name))["sessionId"].as_str().unwrap().to_string();
        assert!(!cdp.session_blocked(&session) && !cdp.is_protected_target("CHILD"), "{}", case.name);
        for (method, params) in [
            ("Network.enable", json!({})),
            ("Fetch.enable", json!({ "patterns": [{ "urlPattern": "*" }] })),
        ] {
            let result = cdp.call(method, params, Some(&session));
            assert!(result.is_ok(), "{} {method}: {result:?}", case.name);
        }
        assert!(!cdp.is_protected_target("CHILD") && !cdp.session_blocked(&session), "{}", case.name);
    }
}

#[test]
fn an_opener_protects_only_the_documents_whose_reported_origin_is_its_own() {
    for opener_url in ["https://seven.sliccy.ai/os/", "https://vault.sliccy.ai/app/"] {
        let opener = json!({"targetId":"OPENER","type":"page","url":opener_url,"browserContextId":"CTX"});
        let blank = json!({"targetId":"BLANKPOP","type":"page","url":"about:blank","title":"BLANKTITLE","openerId":"OPENER","browserContextId":"CTX"});
        let data = json!({"targetId":"DATAWORKER","type":"worker","url":"data:text/javascript,1","openerId":"OPENER","browserContextId":"CTX"});
        let own = json!({"targetId":"OWNPOP","type":"page","url":"https://ordinary.test/popup","openerId":"OPENER","browserContextId":"CTX"});
        let worker = json!({"targetId":"OWNWORKER","type":"worker","url":"https://ordinary.test/worker.js","openerId":"OPENER","browserContextId":"CTX"});
        let (mut cdp, browser, _) = logging_browser(vec![opener.clone(), blank, data, own, worker]);
        let origin = url::Url::parse(opener_url).unwrap().origin().ascii_serialization();
        browser.borrow_mut().trees.insert("BLANKPOP".into(), json!({"frameTree":{"frame":{"id":"BLANKPOP","url":"about:blank","securityOrigin":origin,"loaderId":"LB"}}}));
        cdp.targets.insert("OPENER".into(), opener);
        cdp.protect_target("OPENER");
        let attach = cdp.call("Target.attachToTarget", json!({"targetId":"BLANKPOP","flatten":true}), None);
        assert!(attach.as_ref().is_err_and(|error| error.starts_with("slicc: refused:")), "{opener_url} BLANKPOP: {attach:?}");
        assert!(cdp.is_protected_target("BLANKPOP") || cdp.target_protected("BLANKPOP", false).unwrap(), "{opener_url} BLANKPOP");
        for id in ["DATAWORKER", "OWNPOP", "OWNWORKER"] {
            let attach = cdp.call("Target.attachToTarget", json!({"targetId":id,"flatten":true}), None);
            let session = attach.as_ref().unwrap_or_else(|error| panic!("{opener_url} {id}: {error}"))["sessionId"].as_str().unwrap().to_string();
            assert!(!cdp.session_blocked(&session) && !cdp.is_protected_target(id), "{opener_url} {id}");
        }
    }
}

#[test]
fn an_inheriting_iframe_with_an_unresolved_parent_is_delivered_listed_and_attachable() {
    for url in ["about:blank", "about:srcdoc", "data:text/html,x"] {
        let child = json!({"targetId":"CHILD","type":"iframe","url":url,"title":"CHILDTITLE","parentFrameId":"NOWHERE","browserContextId":"CTX"});
        let (mut cdp, _, _) = logging_browser(vec![child.clone()]);
        let before = cdp.events().len();
        cdp.absorb(json!({"method":"Target.targetCreated","params":{"targetInfo":child.clone()}}));
        let delivered = cdp.events()[before..].iter().any(|event| event["method"] == "Target.targetCreated" && event["params"]["targetInfo"]["title"] == "CHILDTITLE");
        let listed = own_listed_info(&mut cdp, "CHILD").is_some_and(|info| info["title"] == "CHILDTITLE");
        let attach = cdp.call("Target.attachToTarget", json!({"targetId":"CHILD","flatten":true}), None);
        assert!(delivered && listed, "{url} delivered={delivered} listed={listed}");
        let session = attach.as_ref().unwrap_or_else(|error| panic!("{url}: {error}"))["sessionId"].as_str().unwrap().to_string();
        assert!(!cdp.session_blocked(&session) && !cdp.is_protected_target("CHILD"), "{url}");
    }
}

#[test]
fn a_fresh_client_never_shows_the_title_of_a_blank_popup_opened_by_a_protected_page() {
    for opener_url in ["https://seven.sliccy.ai/os/", "https://vault.sliccy.ai/app/"] {
        let opener = json!({"targetId":"OPENER","type":"page","url":opener_url,"title":"opener","browserContextId":"CTX"});
        let popup = json!({"targetId":"POPUP","type":"page","url":"about:blank","title":"PRIVATE_POPUP_TITLE_1016","openerId":"OPENER","browserContextId":"CTX"});
        let (mut cdp, browser, _) = logging_browser(vec![opener.clone(), popup.clone()]);
        let origin = url::Url::parse(opener_url).unwrap().origin().ascii_serialization();
        browser.borrow_mut().trees.insert("POPUP".into(), json!({"frameTree":{"frame":{"id":"POPUP","url":"about:blank","securityOrigin":origin,"loaderId":"LP"}}}));
        let listed = cdp.call("Target.getTargets", json!({}), None).unwrap().to_string();
        assert!(!listed.contains("PRIVATE_POPUP_TITLE_1016"), "{opener_url} listing: {listed}");
        let info = cdp.call("Target.getTargetInfo", json!({"targetId":"POPUP"}), None);
        assert!(!format!("{info:?}").contains("PRIVATE_POPUP_TITLE_1016"), "{opener_url} info: {info:?}");
        let before = cdp.events().len();
        cdp.absorb(json!({"method":"Target.targetCreated","params":{"targetInfo":popup.clone()}}));
        cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":popup.clone()}}));
        let events = serde_json::to_string(&cdp.events()[before..]).unwrap();
        assert!(!events.contains("PRIVATE_POPUP_TITLE_1016"), "{opener_url} events: {events}");
        let attach = cdp.call("Target.attachToTarget", json!({"targetId":"POPUP","flatten":true}), None);
        assert!(attach.as_ref().is_err_and(|error| error.starts_with("slicc: refused:")), "{opener_url}: {attach:?}");
        assert!(cdp.target_protected("POPUP", false).unwrap(), "{opener_url}");
    }
}

#[test]
fn a_blank_popup_of_a_protected_page_is_sealed_when_the_origin_probe_cannot_answer() {
    let opener = json!({"targetId":"OPENER","type":"page","url":"https://seven.sliccy.ai/os/","title":"opener","browserContextId":"CTX"});
    let popup = json!({"targetId":"POPUP","type":"page","url":"about:blank","title":"POPUPTITLE","openerId":"OPENER","browserContextId":"CTX"});
    let (mut cdp, browser, sent) = logging_browser(vec![opener, popup]);
    browser.borrow_mut().trees.insert("POPUP".into(), json!({}));
    let listed = cdp.call("Target.getTargets", json!({}), None).unwrap().to_string();
    assert!(sent.borrow().iter().any(|call| call["method"] == "Page.getFrameTree" && call["sessionId"].as_str().is_some_and(|session| session.ends_with("-POPUP"))), "the popup's own origin is probed");
    assert!(listed.contains("POPUP") && !listed.contains("POPUPTITLE"), "an unanswered probe leaves the popup listed with neutral metadata: {listed}");
    assert!(!cdp.target_protected("POPUP", false).unwrap());
    let attach = cdp.call("Target.attachToTarget", json!({"targetId":"POPUP","flatten":true}), None);
    assert!(attach.is_ok() || attach.as_ref().is_err_and(|error| error == crate::cdp::UNVERIFIED), "{attach:?}");
    assert!(!cdp.is_protected_target("POPUP"), "an unreadable popup is not latched protected");
}

#[test]
fn a_blank_popup_probe_binds_its_proven_root_to_the_target_and_retries_after_a_failed_read() {
    for opener_url in ["https://seven.sliccy.ai/os/", "https://vault.sliccy.ai/app/"] {
        let origin = url::Url::parse(opener_url).unwrap().origin().ascii_serialization();
        let popup = json!({"targetId":"POPUP","type":"page","url":"about:blank","title":"PRIVATE_ROOT_TITLE_1020","browserContextId":"CTX"});
        let (mut cdp, browser, _) = logging_browser(vec![popup.clone()]);
        browser.borrow_mut().trees.insert("POPUP".into(), json!({"frameTree":{"frame":{"id":"ROOTFRAME","url":"about:blank","securityOrigin":origin,"loaderId":"LP"}}}));
        let listed = cdp.call("Target.getTargets", json!({}), None).unwrap().to_string();
        assert!(!listed.contains("PRIVATE_ROOT_TITLE_1020"), "{opener_url} root id differs: {listed}");
        assert!(cdp.target_protected("POPUP", false).unwrap(), "{opener_url}");

        let (mut cdp, browser, _) = logging_browser(vec![popup.clone()]);
        browser.borrow_mut().trees.insert("POPUP".into(), json!({}));
        let first = cdp.call("Target.getTargets", json!({}), None).unwrap().to_string();
        assert!(!first.contains("PRIVATE_ROOT_TITLE_1020"), "{opener_url} an unreadable popup is sealed: {first}");
        browser.borrow_mut().trees.insert("POPUP".into(), json!({"frameTree":{"frame":{"id":"POPUP","url":"about:blank","securityOrigin":origin,"loaderId":"LP"}}}));
        let before = cdp.events().len();
        cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":popup.clone()}}));
        let events = serde_json::to_string(&cdp.events()[before..]).unwrap();
        let listed = cdp.call("Target.getTargets", json!({}), None).unwrap().to_string();
        assert!(!events.contains("PRIVATE_ROOT_TITLE_1020") && !listed.contains("PRIVATE_ROOT_TITLE_1020"), "{opener_url} a failed probe is retried: {events} {listed}");
    }
}

#[test]
fn g2_probe_binds_its_root_without_a_loader() {
    let info = json!({"targetId":"P","type":"page","url":"about:blank"});
    let (mut cdp, browser, _) = logging_browser(vec![info.clone()]);
    for (loader, origin, expected) in [("L1", "https://ordinary.test", false), ("", "https://vault.sliccy.ai", true), ("L2", "https://ordinary.test", false)] {
        browser.borrow_mut().trees.insert("P".into(), json!({"frameTree":{"frame":{"id":"F","url":"about:blank","loaderId":loader,"securityOrigin":origin}}}));
        cdp.probe_origin(&info);
        assert_eq!(cdp.info_protected(&info), expected);
    }
}

#[test]
fn g2r6_ordinary_lifecycle_delivery_needs_no_page_read() {
    let info = json!({"targetId":"P","type":"page","url":"https://ordinary.test/"});
    let (mut cdp, _, sent) = logging_browser(vec![info.clone()]);
    cdp.targets.insert("P".into(), info);
    cdp.session_targets.insert("S".into(), "P".into());
    cdp.absorb(json!({"sessionId":"S","method":"Page.loadEventFired","params":{"timestamp":1.0}}));
    assert!(cdp.events().iter().any(|event| event["method"] == "Page.loadEventFired"));
    assert!(sent.borrow().is_empty());
}

#[test]
fn g2r5_unanswered_origin_read_retains_positive() {
    let info = json!({"targetId":"P","type":"page","url":"about:blank"});
    let (mut cdp, browser, _) = logging_browser(vec![info.clone()]);
    browser.borrow_mut().trees.insert("P".into(), json!({"frameTree":{"frame":{"id":"ROOT","url":"about:blank","securityOrigin":"https://vault.sliccy.ai"}}}));
    cdp.probe_origin(&info);
    assert!(cdp.info_protected(&info));
    browser.borrow_mut().trees.insert("P".into(), json!({}));
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":info}}));
    assert!(cdp.info_protected(&info));
    let observed = &cdp.probed_roots["P"];
    assert_eq!(observed.frame, "ROOT");
    assert_eq!(observed.origin, "https://vault.sliccy.ai");
    assert!(!cdp.info_protected(&json!({"targetId":"OTHER","type":"page","url":"https://ordinary.test"})));
}

#[test]
fn a_failed_target_info_refresh_retains_the_own_root_verdict() {
    let info = json!({"targetId":"P","type":"page","url":"about:blank"});
    let (mut cdp, browser, _) = logging_browser(vec![info.clone()]);
    browser.borrow_mut().trees.insert("P".into(), json!({"frameTree":{"frame":{"id":"ROOT","url":"about:blank","securityOrigin":"https://vault.sliccy.ai","loaderId":"L"}}}));
    cdp.probe_origin(&info);
    browser.borrow_mut().infos.clear();
    assert!(cdp.target_protected("P", true).unwrap());
}

#[test]
fn direct_judgment_and_discovery_share_a_recorded_own_frame_origin() {
    let info = json!({"targetId":"CHILD","type":"iframe","url":"https://ordinary.test/child"});
    let (mut cdp, _, _) = logging_browser(vec![info.clone()]);
    cdp.targets.insert("CHILD".into(), info.clone());
    cdp.note_iframe_own_frame("CHILD", "ROOT");
    cdp.record_tree_frame("ROOT", "https://ordinary.test/child", "https://vault.sliccy.ai");
    cdp.record_tree_frame("ROOT", "https://ordinary.test/child", "");
    assert!(cdp.info_protected(&info));
    cdp.record_tree_frame("ROOT", "https://ordinary.test/next", "https://ordinary.test");
    assert!(!cdp.target_protected("CHILD", true).unwrap());
    cdp.record_tree_frame("ROOT", "https://ordinary.test/child", "https://vault.sliccy.ai");
    assert!(cdp.target_protected("CHILD", true).unwrap());
}

#[test]
fn g2r5_probed_origin_requires_fresh_close_evidence() {
    let info = json!({"targetId":"P","type":"page","url":"about:blank"});
    let (mut cdp, browser, _) = logging_browser(vec![info.clone()]);
    browser.borrow_mut().trees.insert("P".into(), json!({"frameTree":{"frame":{"id":"ROOT","url":"about:blank","securityOrigin":"https://vault.sliccy.ai"}}}));
    cdp.probe_origin(&info);
    browser.borrow_mut().trees.insert("P".into(), json!({}));
    assert_ne!(cdp.closable_tab("P"), Some(true));
}

#[test]
fn a_parent_edge_only_refuses_classification_when_it_forms_a_cycle() {
    let (mut cdp, _, _) = logging_browser(Vec::new());
    let child = json!({"type":"iframe","targetId":"C","parentFrameId":"P","url":"https://ordinary.test/"});
    assert!(!cdp.iframe_cycle(&child));
    cdp.targets.insert("P".into(), json!({"type":"iframe","targetId":"P","parentFrameId":"C"}));
    assert!(cdp.iframe_cycle(&child));
}

#[test]
fn round1_unrelated_target_notices_update_state_during_a_probe() {
    let (mut cdp, _, _) = logging_browser(Vec::new());
    cdp.origin_probing = true;
    cdp.probing.insert("PROBE".into());
    for (id, url) in [("ORDINARY", "https://ordinary.test/"), ("PRIVATE", "https://vault.sliccy.ai/")] {
        cdp.absorb(json!({"method":"Target.targetCreated","params":{"targetInfo":{"type":"iframe","targetId":id,"url":url}}}));
        assert!(cdp.targets.get(id).is_some(), "{id}");
    }
    cdp.origin_probing = false;
    cdp.flush_probe_events();
    let published = cdp.events().iter().filter_map(|event| event.pointer("/params/targetInfo/targetId").and_then(Value::as_str)).collect::<Vec<_>>();
    assert_eq!(published, ["ORDINARY"]);
    assert!(cdp.is_protected_target("PRIVATE"));
}

#[test]
fn round1_unrelated_inheriting_notices_wait_for_their_own_probe_or_die_with_the_target() {
    let blank = |id: &str| json!({"type":"iframe","targetId":id,"url":"about:blank","parentFrameId":"P"});
    let (mut cdp, browser, _) = logging_browser(vec![blank("ORDINARY"), blank("PROTECTED"), blank("GONE")]);
    browser.borrow_mut().trees.insert("PROTECTED".into(), json!({"frameTree":{"frame":{"id":"F","url":"about:blank","securityOrigin":"https://vault.sliccy.ai"}}}));
    cdp.origin_probing = true;
    cdp.probing.insert("PROBE".into());
    for id in ["ORDINARY", "PROTECTED", "GONE"] {
        cdp.absorb(json!({"method":"Target.targetCreated","params":{"targetInfo":blank(id)}}));
        assert!(cdp.targets.get(id).is_some());
    }
    assert!(cdp.events().is_empty());
    cdp.absorb(json!({"method":"Target.targetDestroyed","params":{"targetId":"GONE"}}));
    cdp.origin_probing = false;
    cdp.flush_probe_events();
    let published = cdp.events().iter().filter_map(|event| event.pointer("/params/targetInfo/targetId").and_then(Value::as_str)).collect::<Vec<_>>();
    assert_eq!(published, ["ORDINARY"]);
    assert!(cdp.is_protected_target("PROTECTED") && cdp.targets.get("GONE").is_none());
}

fn round2_notice(method: &str, info: &Value) -> Value {
    let mut event = json!({"method":method,"params":{"targetInfo":info}});
    if method == "Target.attachedToTarget" { event["params"]["sessionId"] = json!("PUBLIC"); }
    event
}

fn check_queued_lifetime(method: &str, url: &str, destroy: bool) {
    let old = json!({"type":"page","targetId":"X","url":"about:blank","title":"retired title","attached":false});
    let mut current = old.clone();
    current["url"] = json!(url);
    current["title"] = json!("current title");
    current["attached"] = json!(true);
    let (mut cdp, _, _) = logging_browser(vec![current.clone()]);
    cdp.origin_probing = true;
    cdp.probing.insert("OTHER".into());
    cdp.absorb(round2_notice("Target.targetCreated", &old));
    if destroy {
        cdp.absorb(json!({"method":"Target.targetDestroyed","params":{"targetId":"X"}}));
        cdp.absorb(round2_notice("Target.targetCreated", &current));
    }
    cdp.absorb(round2_notice(method, &current));
    cdp.origin_probing = false;
    cdp.flush_probe_events();
    let events = cdp.events();
    assert_eq!(events.iter().map(|e| e["method"].as_str().unwrap()).collect::<Vec<_>>(), ["Target.targetCreated", method]);
    for e in events { assert_eq!(e["params"]["targetInfo"], current); }
}

#[test]
fn round2_queued_create_then_changed_uses_the_current_info_in_order() {
    check_queued_lifetime("Target.targetInfoChanged", "https://ordinary.test/next", false);
    check_queued_lifetime("Target.targetInfoChanged", "about:blank", false);
}

#[test]
fn round2_change_after_probe_before_queue_drain_does_not_overtake_creation() {
    let mut info = json!({"type":"page","targetId":"X","url":"about:blank"});
    let (mut cdp, _, _) = logging_browser(Vec::new());
    cdp.checking_page_events = true;
    cdp.origin_probing = true;
    cdp.absorb(round2_notice("Target.targetCreated", &info));
    cdp.origin_probing = false;
    info["url"] = json!("https://ordinary.test/new");
    cdp.absorb(round2_notice("Target.targetInfoChanged", &info));
    cdp.checking_page_events = false;
    cdp.flush_probe_events();
    assert_eq!(cdp.events(), &[round2_notice("Target.targetCreated", &info), round2_notice("Target.targetInfoChanged", &info)]);
}

#[test]
fn round2_queued_create_then_attached_preserves_creation() {
    check_queued_lifetime("Target.attachedToTarget", "about:blank", false);
}

#[test]
fn round2_queued_create_dies_with_its_target_not_with_its_metadata() {
    check_queued_lifetime("Target.targetInfoChanged", "https://ordinary.test/new", true);
}

#[test]
fn round2_queued_notices_use_current_visibility_and_redaction() {
    for kind in ["page", "iframe"] {
        let first = json!({"type":kind,"targetId":"X","url":"about:blank","title":"old title"});
        let current = json!({"type":kind,"targetId":"X","url":"https://vault.sliccy.ai/doc","title":"new title"});
        let (mut cdp, _, _) = logging_browser(vec![current.clone()]);
        cdp.origin_probing = true;
        cdp.absorb(round2_notice("Target.targetCreated", &first));
        cdp.absorb(round2_notice("Target.targetInfoChanged", &current));
        cdp.origin_probing = false;
        cdp.flush_probe_events();
        assert_eq!(cdp.events().len(), if kind == "page" { 2 } else { 0 });
        for event in cdp.events() {
            assert_eq!(event["params"]["targetInfo"]["title"], "https://vault.sliccy.ai");
        }
    }
}

#[test]
fn round2_probe_window_attachment_cannot_rewind_current_metadata() {
    let first = json!({"type":"page","targetId":"X","url":"about:blank","title":"old title"});
    let current = json!({"type":"page","targetId":"X","url":"https://ordinary.test/new","title":"current title"});
    let (mut cdp, _, _) = logging_browser(vec![current.clone()]);
    cdp.origin_probing = true;
    cdp.probing.insert("X".into());
    cdp.absorb(round2_notice("Target.attachedToTarget", &first));
    cdp.absorb(round2_notice("Target.targetInfoChanged", &current));
    cdp.probing.remove("X");
    cdp.origin_probing = false;
    cdp.flush_probe_events();
    assert_eq!(cdp.events().len(), 2);
    assert_eq!(cdp.targets.get("X"), Some(&current));
    for event in cdp.events() { assert_eq!(event["params"]["targetInfo"], current); }
}

#[test]
fn round2_creation_destroyed_in_its_own_probe_is_not_announced() {
    let mut cdp = pending(|call| {
        if call["method"] == "Target.attachToTarget" {
            return vec![json!({"method":"Target.targetDestroyed","params":{"targetId":"X"}}),
                round2_notice("Target.targetCreated", &json!({"type":"page","targetId":"X","url":"https://ordinary.test/new"})),
                json!({"id":call["id"],"error":{"message":"gone"}})];
        }
        vec![json!({"id":call["id"],"result":{}})]
    });
    cdp.absorb(round2_notice("Target.targetCreated", &json!({"type":"page","targetId":"X","url":"about:blank"})));
    assert_eq!(cdp.events().len(), 1, "{:?}", cdp.events());
    assert_eq!(cdp.events()[0]["method"], "Target.targetCreated");
    assert_eq!(cdp.events()[0]["params"]["targetInfo"]["url"], "https://ordinary.test/new");
}

#[test]
fn round2_attachment_keeps_current_inventory_but_not_its_title_after_a_failed_probe() {
    let mut cdp = pending(|call| {
        if call["method"] == "Target.attachToTarget" {
            return vec![round2_notice("Target.targetInfoChanged", &json!({"type":"page","targetId":"X","url":"https://ordinary.test/new","title":"current"})),
                json!({"id":call["id"],"error":{"message":"probe unavailable"}})];
        }
        vec![json!({"id":call["id"],"result":{}})]
    });
    cdp.absorb(round2_notice("Target.attachedToTarget", &json!({"type":"page","targetId":"X","url":"about:blank","title":"stale"})));
    assert_eq!(cdp.events().len(), 2);
    assert_eq!(cdp.targets["X"]["title"], "current");
    for event in cdp.events() { assert_eq!(event["params"]["targetInfo"]["title"], "about:blank"); }
    cdp.session_targets.insert("LIVE".into(), "X".into());
    cdp.absorb(json!({"sessionId":"LIVE","method":"Page.frameNavigated","params":{"frame":{"id":"X","loaderId":"L2","url":"https://ordinary.test/new","securityOrigin":"https://ordinary.test"}}}));
    assert!(!cdp.content_blocked("LIVE"));
    assert_eq!(cdp.redact(&cdp.targets["X"].clone())["title"], "current");
}

#[test]
fn round2_discovery_overflow_requires_a_new_connection() {
    let (mut cdp, _, _) = logging_browser(Vec::new());
    cdp.origin_probing = true;
    let info = json!({"type":"page","targetId":"X","url":"about:blank"});
    for _ in 0..4097 { cdp.absorb(round2_notice("Target.targetInfoChanged", &info)); }
    cdp.origin_probing = false;
    assert!(cdp.call("Target.getTargets", json!({}), None).is_err_and(|err| err.contains("overflow")));
}

fn check_iframe_replacement(destroy: bool) {
    let protected = json!({"type":"iframe","targetId":"X","url":"https://vault.sliccy.ai/old"});
    let ordinary = json!({"type":"iframe","targetId":"X","url":"https://ordinary.test/new"});
    let (mut cdp, _, _) = logging_browser(vec![ordinary.clone()]);
    cdp.absorb(round2_notice("Target.targetInfoChanged", &protected));
    cdp.absorb(round2_notice("Target.targetInfoChanged", &protected));
    assert!(cdp.is_protected_target("X") && cdp.events().is_empty());
    if destroy {
        cdp.absorb(json!({"method":"Target.targetDestroyed","params":{"targetId":"X"}}));
        assert!(!cdp.is_protected_target("X"), "destroyed lifetime retained its latch");
    }
    let method = if destroy { "Target.targetCreated" } else { "Target.targetInfoChanged" };
    cdp.absorb(round2_notice(method, &ordinary));
    assert!(!cdp.is_protected_target("X"), "ordinary replacement retained its latch");
    assert_eq!(cdp.events(), &[round2_notice(method, &ordinary)]);
    assert!(cdp.call("Target.attachToTarget", json!({"targetId":"X","flatten":true}), None).is_ok());
}

#[test]
fn round2_error_and_extension_iframes_are_not_web_origin_placeholders() {
    for url in ["chrome-error://chromewebdata/", "chrome-extension://fixture/frame.html"] {
        let info = json!({"type":"iframe","targetId":"X","url":url,"title":"private","parentFrameId":"P"});
        let (mut cdp, _, _) = logging_browser(vec![info.clone()]);
        cdp.absorb(round2_notice("Target.targetCreated", &info));
        let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
        assert_eq!(listed["targetInfos"][0]["targetId"], "X");
        assert_ne!(listed["targetInfos"][0]["title"], "private");
        assert!(cdp.call("Target.getTargetInfo", json!({"targetId":"X"}), None).is_ok());
    }
}

#[test]
fn round2_iframe_notice_only_ordinary_replacement_is_attachable() {
    check_iframe_replacement(false);
}

#[test]
fn round2_destroyed_iframe_latch_does_not_follow_a_reused_id() {
    check_iframe_replacement(true);
}

#[test]
fn g2r5_private_retirement_cannot_publish_a_held_detach() {
    let (mut cdp, _, _) = logging_browser(Vec::new());
    cdp.guard_sessions.insert("PRIVATE".into());
    cdp.settling_attach.set(true);
    cdp.events.push(json!({"method":"Target.detachedFromTarget","params":{"sessionId":"PRIVATE"}}));
    cdp.detaching.insert(141, "PRIVATE".into());
    cdp.detach_reply(141, &json!({"result":{}}));
    cdp.settle_attach_events(0, "PUBLIC", &Ok(json!({"sessionId":"PUBLIC1"})));
    assert!(cdp.events.is_empty());
}

#[test]
fn g2r5_remote_placement_requires_a_document() {
    let info = json!({"targetId":"M","type":"iframe","parentFrameId":"P","url":"https://vault.sliccy.ai/"});
    let (mut cdp, _, _) = logging_browser(vec![info]);
    cdp.protected_targets.insert("M".into());
    assert!(matches!(cdp.eval_attach_target_placement("M", "P"), Ok(super::FramePlacement::Unverified)));
}

#[test]
fn the_private_origin_probe_session_never_reaches_the_client_in_late_lifecycle_events() {
    for detach_failures in [0, 1] {
        let popup = json!({"targetId":"POPUP","type":"page","url":"about:blank","title":"POPUPTITLE","browserContextId":"CTX"});
        let (mut cdp, browser, sent) = logging_browser(vec![popup.clone()]);
        browser.borrow_mut().detach_failures = detach_failures;
        browser.borrow_mut().trees.insert("POPUP".into(), json!({"frameTree":{"frame":{"id":"POPUP","url":"about:blank","securityOrigin":"https://ordinary.test","loaderId":"LP"}}}));
        cdp.call("Target.getTargets", json!({}), None).unwrap();
        let probe = sent.borrow().iter().find(|call| call["method"] == "Page.getFrameTree").and_then(|call| call["sessionId"].as_str().map(str::to_string)).expect("probed");
        let before = cdp.events().len();
        cdp.absorb(json!({"method":"Target.attachedToTarget","params":{"sessionId":probe,"targetInfo":popup.clone(),"waitingForDebugger":false}}));
        cdp.absorb(json!({"method":"Target.detachedFromTarget","params":{"sessionId":probe,"targetId":"POPUP"}}));
        cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":probe,"params":{"frame":{"id":"POPUP","url":"about:blank"}}}));
        let events = serde_json::to_string(&cdp.events()[before..]).unwrap();
        assert!(!events.contains(&probe), "detach_failures={detach_failures}: {events}");
        assert!(cdp.call("Runtime.evaluate", json!({"expression":"1"}), Some(&probe)).is_err(), "detach_failures={detach_failures}");
    }
}
