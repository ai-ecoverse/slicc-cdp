struct NestBrowser {
    infos: Vec<Value>,
    trees: std::collections::BTreeMap<String, Value>,
    sessions: std::collections::BTreeMap<String, String>,
    attaches: usize,
    once: std::collections::BTreeMap<String, Value>,
    resources: std::collections::BTreeMap<String, Value>,
}

struct NestBackend {
    inbox: VecDeque<String>,
    browser: std::rc::Rc<std::cell::RefCell<NestBrowser>>,
}

#[derive(Clone, Copy)]
struct NestLevel {
    target: &'static str,
    kind: &'static str,
    frame: &'static str,
    parent: &'static str,
    url: &'static str,
}

fn nest_origin(url: &str) -> String {
    match url.find("://") {
        Some(at) => match url[at + 3..].find('/') {
            Some(end) => url[..at + 3 + end].to_string(),
            None => url.to_string(),
        },
        None => "://".into(),
    }
}

fn nest_resource(node: &Value, extra: &std::collections::BTreeMap<String, Value>) -> Value {
    let id = node["frame"]["id"].as_str().unwrap_or("");
    let mut out = match extra.get(id) {
        Some(more) => {
            let mut out = more.clone();
            let mut frame = node["frame"].clone();
            if let (Some(frame), Some(add)) = (frame.as_object_mut(), more.get("frame").and_then(Value::as_object)) {
                frame.extend(add.clone());
            }
            out["frame"] = frame;
            out
        }
        None => json!({ "frame": node["frame"], "resources": [] }),
    };
    if let Some(children) = node.get("childFrames").and_then(Value::as_array) {
        out["childFrames"] = Value::Array(children.iter().map(|child| nest_resource(child, extra)).collect());
    }
    out
}

fn nest_context_id(browser: &NestBrowser, target: &str) -> usize {
    browser.infos.iter().position(|info| info["targetId"] == target).unwrap_or(0) + 20
}

impl Transport for NestBackend {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(text).unwrap();
        let method = call["method"].as_str().unwrap();
        let session = call["sessionId"].as_str().unwrap_or("").to_string();
        let mut browser = self.browser.borrow_mut();
        let owner = browser.sessions.get(&session).cloned().unwrap_or_default();
        let result = match method {
            "Target.getTargets" => json!({ "targetInfos": browser.infos }),
            "Target.getTargetInfo" => {
                let wanted = call["params"]["targetId"].as_str().map(str::to_string).unwrap_or(owner.clone());
                match browser.infos.iter().find(|info| info["targetId"] == wanted.as_str()).cloned() {
                    Some(info) => json!({ "targetInfo": info }),
                    None => {
                        self.inbox.push_back(json!({ "id": call["id"], "sessionId": call.get("sessionId"), "error": { "message": "No target with given id" } }).to_string());
                        return Ok(());
                    }
                }
            }
            "Target.attachToTarget" => {
                let target = call["params"]["targetId"].as_str().unwrap_or("").to_string();
                browser.attaches += 1;
                let child = format!("S{}-{target}", browser.attaches);
                browser.sessions.insert(child.clone(), target.clone());
                let info = browser.infos.iter().find(|info| info["targetId"] == target.as_str()).cloned().unwrap_or(json!({}));
                if info["url"] == "about:blank" {
                    self.inbox.push_back(json!({ "method":"Target.targetInfoChanged", "params":{"targetInfo": info} }).to_string());
                }
                self.inbox.push_back(json!({ "method": "Target.attachedToTarget", "params": { "sessionId": child, "targetInfo": info, "waitingForDebugger": false } }).to_string());
                json!({ "sessionId": child })
            }
            "Target.setAutoAttach" => {
                let root = browser.trees.get(&owner).and_then(|tree| tree["frameTree"]["frame"]["id"].as_str().map(str::to_string)).unwrap_or_default();
                let children: Vec<Value> = browser
                    .infos
                    .iter()
                    .filter(|info| info["type"] == "iframe" && info["parentFrameId"] == root.as_str())
                    .cloned()
                    .collect();
                for info in children {
                    browser.attaches += 1;
                    let target = info["targetId"].as_str().unwrap().to_string();
                    let child = format!("A{}-{target}", browser.attaches);
                    browser.sessions.insert(child.clone(), target);
                    self.inbox.push_back(json!({ "method": "Target.attachedToTarget", "sessionId": session, "params": { "sessionId": child, "targetInfo": info, "waitingForDebugger": false } }).to_string());
                }
                json!({})
            }
            "Target.detachFromTarget" => {
                if let Some(child) = call["params"]["sessionId"].as_str() {
                    browser.sessions.remove(child);
                }
                json!({})
            }
            "Page.getFrameTree" => match browser.once.remove(&owner) {
                Some(tree) => tree,
                None => browser.trees.get(&owner).cloned().unwrap_or_else(|| json!({ "frameTree": { "frame": { "id": owner, "url": "about:blank", "securityOrigin": "://", "loaderId": "L" } } })),
            },
            "Page.getResourceTree" => {
                let tree = browser.trees.get(&owner).cloned().unwrap_or(json!({ "frameTree": { "frame": {} } }));
                json!({ "frameTree": nest_resource(&tree["frameTree"], &browser.resources) })
            }
            "Runtime.enable" => {
                if let Some(frame) = browser.trees.get(&owner).map(|tree| tree["frameTree"]["frame"].clone()) {
                    let id = nest_context_id(&browser, &owner);
                    self.inbox.push_back(json!({
                        "method": "Runtime.executionContextCreated",
                        "sessionId": session,
                        "params": { "context": {
                            "id": id,
                            "uniqueId": format!("unique-{owner}"),
                            "origin": frame["securityOrigin"],
                            "name": "",
                            "auxData": { "frameId": frame["id"], "isDefault": true, "type": "default" }
                        } }
                    }).to_string());
                }
                json!({})
            }
            "Runtime.evaluate" if call["params"]["expression"] == "location.href" => json!({ "result": { "type": "string", "value": browser.trees.get(&owner).and_then(|tree| tree.pointer("/frameTree/frame/url")) } }),
            "Runtime.evaluate" => json!({ "result": { "type": "string", "value": "ok" } }),
            "DOM.getDocument" if call["params"]["pierce"] == true => {
                let tree = browser.trees.get(&owner).cloned().unwrap_or(json!({}));
                let children: Vec<Value> = tree["frameTree"]["childFrames"].as_array().cloned().unwrap_or_default().iter().enumerate().map(|(index, child)| {
                    let frame = &child["frame"];
                    json!({ "nodeId": 10 + index, "backendNodeId": 10 + index, "nodeName": "IFRAME", "frameId": frame["id"], "contentDocument": {
                        "nodeId": 100 + index, "backendNodeId": 100 + index, "nodeName": "#document", "documentURL": frame["url"],
                        "children": [{ "nodeId": 200 + index, "backendNodeId": 200 + index, "nodeName": "#text", "nodeValue": frame["name"] }] } })
                }).collect();
                json!({ "root": { "nodeId": 1, "backendNodeId": 1, "nodeName": "#document", "documentURL": tree["frameTree"]["frame"]["url"], "children": children } })
            }
            "DOM.getDocument" => json!({ "root": { "nodeId": 1, "backendNodeId": 1, "nodeName": "HTML" } }),
            "DOMSnapshot.captureSnapshot" => {
                let tree = browser.trees.get(&owner).cloned().unwrap_or(json!({}));
                let mut frames = vec![tree["frameTree"]["frame"].clone()];
                frames.extend(tree["frameTree"]["childFrames"].as_array().cloned().unwrap_or_default().iter().map(|child| child["frame"].clone()));
                let mut strings = Vec::new();
                let mut documents = Vec::new();
                for frame in frames {
                    let at = strings.len();
                    strings.extend([frame["id"].clone(), frame["url"].clone(), json!(frame["name"].as_str().unwrap_or(""))]);
                    documents.push(json!({ "frameId": at, "documentURL": at + 1, "title": at + 2, "baseURL": at + 1, "nodes": { "nodeName": [at + 2], "nodeValue": [at + 2] }, "layout": { "nodeIndex": [], "styles": [], "text": [at + 2] }, "textBoxes": {} }));
                }
                json!({ "documents": documents, "strings": strings })
            }
            "Page.captureScreenshot" => json!({ "data": "pixels" }),
            _ => json!({}),
        };
        self.inbox.push_back(json!({ "id": call["id"], "sessionId": call.get("sessionId"), "result": result }).to_string());
        Ok(())
    }

    fn recv_text(&mut self, _deadline: Instant) -> Result<Option<String>, String> {
        Ok(self.inbox.pop_front())
    }
}

const NEST_TOP: &str = "http://plain.guard.test/oopif-nest";
const NEST_MID: &str = "http://cross.other.test/oopif-mid";
const NEST_INNER: &str = "http://plain.guard.test/doc?n=inner";
const NEST_SEVEN: &str = "https://seven.sliccy.ai/os/";
const NEST_VAULT: &str = "https://vault.sliccy.ai/app/";

fn nest_level(target: &'static str, kind: &'static str, frame: &'static str, parent: &'static str, url: &'static str) -> NestLevel {
    NestLevel { target, kind, frame, parent, url }
}

fn nest_chain(top: &'static str, mid: &'static str, inner: &'static str) -> Vec<NestLevel> {
    vec![
        nest_level("TOP", "page", "TOP", "", top),
        nest_level("MID", "iframe", "MID", "TOP", mid),
        nest_level("INNER", "iframe", "INNER", "MID", inner),
    ]
}

fn nest_tree(level: &NestLevel) -> Value {
    let mut frame = json!({ "id": level.frame, "url": level.url, "securityOrigin": nest_origin(level.url), "loaderId": format!("L-{}", level.frame) });
    if !level.parent.is_empty() {
        frame["parentId"] = json!(level.parent);
    }
    json!({ "frameTree": { "frame": frame } })
}

fn nest_info(level: &NestLevel) -> Value {
    let mut info = json!({ "targetId": level.target, "type": level.kind, "url": level.url, "title": "", "attached": false, "browserContextId": "CTX" });
    if !level.parent.is_empty() {
        info["parentFrameId"] = json!(level.parent);
    }
    info
}

fn nest_browser(levels: &[NestLevel]) -> (Cdp, std::rc::Rc<std::cell::RefCell<NestBrowser>>) {
    let browser = std::rc::Rc::new(std::cell::RefCell::new(NestBrowser {
        infos: levels.iter().map(nest_info).collect(),
        trees: levels.iter().map(|level| (level.target.to_string(), nest_tree(level))).collect(),
        sessions: std::collections::BTreeMap::new(),
        attaches: 0,
        once: std::collections::BTreeMap::new(),
        resources: std::collections::BTreeMap::new(),
    }));
    let cdp = Cdp::from_transport(Box::new(NestBackend { inbox: VecDeque::new(), browser: browser.clone() }));
    (cdp, browser)
}

fn nest_pump(cdp: &mut Cdp) {
    for _ in 0..8 {
        let _ = cdp.pump(Instant::now());
    }
}

fn nest_auto_attach(cdp: &mut Cdp, session: &str) {
    let _ = cdp.call("Target.setAutoAttach", json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }), Some(session));
    nest_pump(cdp);
}

fn nest_client_sessions(cdp: &Cdp, browser: &std::rc::Rc<std::cell::RefCell<NestBrowser>>, target: &str) -> Vec<String> {
    browser
        .borrow()
        .sessions
        .iter()
        .filter(|(session, owner)| owner.as_str() == target && !cdp.guard_sessions.contains(session.as_str()))
        .map(|(session, _)| session.clone())
        .collect()
}

fn nest_attach_all(cdp: &mut Cdp, browser: &std::rc::Rc<std::cell::RefCell<NestBrowser>>, levels: &[NestLevel]) {
    for level in levels {
        let attached = cdp.call("Target.attachToTarget", json!({ "targetId": level.target, "flatten": true }), None);
        nest_pump(cdp);
        if let Ok(attached) = attached {
            let session = attached["sessionId"].as_str().unwrap_or("").to_string();
            let _ = cdp.call("Page.enable", json!({}), Some(&session));
            nest_auto_attach(cdp, &session);
        }
    }
    for level in levels {
        for session in nest_client_sessions(cdp, browser, level.target) {
            let _ = cdp.call("Page.enable", json!({}), Some(&session));
            let _ = cdp.call("Runtime.enable", json!({}), Some(&session));
        }
    }
    nest_pump(cdp);
}

struct NestUse {
    sessions: usize,
    results: Vec<(String, Result<Value, String>)>,
}

fn nest_use(cdp: &mut Cdp, browser: &std::rc::Rc<std::cell::RefCell<NestBrowser>>, target: &str) -> NestUse {
    let context = nest_context_id(&browser.borrow(), target);
    let sessions = nest_client_sessions(cdp, browser, target);
    let mut results = Vec::new();
    for session in &sessions {
        results.push(("evaluate".into(), cdp.call("Runtime.evaluate", json!({ "expression": "location.href", "returnByValue": true, "contextId": context }), Some(session))));
        results.push(("unique".into(), cdp.call("Runtime.evaluate", json!({ "expression": "location.href", "returnByValue": true, "uniqueContextId": format!("unique-{target}") }), Some(session))));
        results.push(("plain".into(), cdp.call("Runtime.evaluate", json!({ "expression": "location.href", "returnByValue": true }), Some(session))));
        results.push(("screenshot".into(), cdp.call("Page.captureScreenshot", json!({}), Some(session))));
        results.push(("input".into(), cdp.call("Input.dispatchMouseEvent", json!({ "type": "mouseMoved", "x": 1, "y": 1 }), Some(session))));
        results.push(("dom".into(), cdp.call("DOM.getDocument", json!({}), Some(session))));
    }
    NestUse { sessions: sessions.len(), results }
}

fn nest_all_refused(used: &NestUse, label: &str) {
    for (what, result) in &used.results {
        assert!(result.as_ref().is_err_and(|error| error.starts_with("slicc: refused:")), "{label}: {what} must refuse: {result:?}");
    }
}

fn nest_live_refused(used: &NestUse, label: &str) {
    assert!(used.sessions > 0, "{label}: the proof must be exercised on a live client session");
    nest_all_refused(used, label);
}

fn nest_set(browser: &std::rc::Rc<std::cell::RefCell<NestBrowser>>, level: NestLevel) {
    let mut browser = browser.borrow_mut();
    browser.trees.insert(level.target.into(), nest_tree(&level));
    let info = nest_info(&level);
    if let Some(slot) = browser.infos.iter_mut().find(|info| info["targetId"] == level.target) {
        *slot = info;
    }
}

fn nest_ordinary_attached() -> (Cdp, std::rc::Rc<std::cell::RefCell<NestBrowser>>, Vec<NestLevel>) {
    let levels = nest_chain(NEST_TOP, NEST_MID, NEST_INNER);
    let (mut cdp, browser) = nest_browser(&levels);
    nest_attach_all(&mut cdp, &browser, &levels);
    let before = nest_use(&mut cdp, &browser, "INNER");
    nest_all_admitted(&before, "ordinary chain before the change");
    (cdp, browser, levels)
}

fn nest_all_admitted(used: &NestUse, label: &str) {
    assert!(used.sessions > 0, "{label}: no client session reached the target");
    for (what, result) in &used.results {
        assert!(result.is_ok(), "{label}: {what} must work: {result:?}");
    }
}

#[test]
fn ordinary_nested_oopif_under_ordinary_page_stays_drivable() {
    let levels = nest_chain(NEST_TOP, NEST_MID, NEST_INNER);
    let (mut cdp, browser) = nest_browser(&levels);
    nest_attach_all(&mut cdp, &browser, &levels);
    let inner = nest_use(&mut cdp, &browser, "INNER");
    nest_all_admitted(&inner, "ordinary grandchild");
    let mid = nest_use(&mut cdp, &browser, "MID");
    nest_all_admitted(&mid, "ordinary mid");
}

#[test]
fn ordinary_nested_oopif_with_distinct_frame_ids_stays_drivable() {
    let levels = vec![
        nest_level("TOP", "page", "TOP", "", NEST_TOP),
        nest_level("MID", "iframe", "MIDF", "TOP", NEST_MID),
        nest_level("INNER", "iframe", "INNERF", "MIDF", NEST_INNER),
    ];
    let (mut cdp, browser) = nest_browser(&levels);
    nest_attach_all(&mut cdp, &browser, &levels);
    let inner = nest_use(&mut cdp, &browser, "INNER");
    nest_all_admitted(&inner, "distinct-id grandchild");
}

#[test]
fn nested_oopif_ordinary_three_level_oopif_chain_stays_drivable() {
    let levels = vec![
        nest_level("TOP", "page", "TOP", "", NEST_TOP),
        nest_level("MID", "iframe", "MID", "TOP", NEST_MID),
        nest_level("DEEP", "iframe", "DEEP", "MID", "http://deep.other.test/deep"),
        nest_level("INNER", "iframe", "INNER", "DEEP", NEST_INNER),
    ];
    let (mut cdp, browser) = nest_browser(&levels);
    nest_attach_all(&mut cdp, &browser, &levels);
    let inner = nest_use(&mut cdp, &browser, "INNER");
    nest_all_admitted(&inner, "three-level grandchild");
}

#[test]
fn nested_oopif_protected_mid_locks_content_but_not_the_grandchild_target() {
    for mid in [NEST_SEVEN, NEST_VAULT] {
        let levels = nest_chain(NEST_TOP, mid, NEST_INNER);
        let (mut cdp, browser) = nest_browser(&levels);
        nest_attach_all(&mut cdp, &browser, &levels);
        let inner = nest_use(&mut cdp, &browser, "INNER");
        nest_live_refused(&inner, mid);
    }
}

#[test]
fn nested_oopif_protected_grandchild_under_ordinary_mid_stays_refused() {
    for inner_url in [NEST_SEVEN, NEST_VAULT] {
        let levels = nest_chain(NEST_TOP, NEST_MID, inner_url);
        let (mut cdp, browser) = nest_browser(&levels);
        nest_attach_all(&mut cdp, &browser, &levels);
        let inner = nest_use(&mut cdp, &browser, "INNER");
        nest_all_refused(&inner, inner_url);
    }
}

#[test]
fn round1_protected_top_refuses_its_session_not_the_ordinary_child_sessions() {
    for top in [NEST_SEVEN, NEST_VAULT] {
        let levels = nest_chain(top, NEST_MID, NEST_INNER);
        let (mut cdp, browser) = nest_browser(&levels);
        if top == NEST_VAULT {
            for info in &mut browser.borrow_mut().infos[1..] {
                info["parentId"] = info.as_object_mut().unwrap().remove("parentFrameId").unwrap();
            }
        }
        nest_attach_all(&mut cdp, &browser, &levels);
        let page = nest_use(&mut cdp, &browser, "TOP");
        nest_all_refused(&page, top);
        for (target, expected) in [("MID", NEST_MID), ("INNER", NEST_INNER)] {
            let session = crate::cdp::attach(&mut cdp, target).unwrap();
            let href = cdp.call("Runtime.evaluate", json!({"expression":"location.href","returnByValue":true}), Some(&session)).unwrap();
            assert_eq!(href["result"]["value"], expected);
            nest_all_admitted(&nest_use(&mut cdp, &browser, target), top);
        }
    }
}

#[test]
fn round1_sandboxed_srcdoc_target_of_a_protected_page_has_its_own_document() {
    for origin in ["null", "://"] {
        let levels = [nest_level("TOP", "page", "TOP", "", NEST_SEVEN), nest_level("MID", "iframe", "MID", "TOP", "about:srcdoc")];
        let (mut cdp, browser) = nest_browser(&levels);
        {
            let mut state = browser.borrow_mut();
            state.infos[1]["parentId"] = json!("TOP");
            state.trees.get_mut("MID").unwrap()["frameTree"]["frame"]["securityOrigin"] = json!(origin);
        }
        let session = crate::cdp::attach(&mut cdp, "MID").unwrap();
        let result = cdp.call("Runtime.evaluate", json!({"expression":"location.href","returnByValue":true}), Some(&session));
        assert_eq!(result.unwrap_or_else(|e| panic!("{origin}: {e}"))["result"]["value"], "about:srcdoc");
    }
}

#[test]
fn round1_contradictory_parent_target_cannot_select_an_unrelated_protected_top() {
    let mut levels = nest_chain(NEST_TOP, NEST_VAULT, NEST_INNER);
    levels.push(nest_level("OTHER", "page", "OTHER", "", NEST_SEVEN));
    let (mut cdp, browser) = nest_browser(&levels);
    browser.borrow_mut().infos[2]["parentId"] = json!("OTHER");
    let session = crate::cdp::attach(&mut cdp, "INNER").unwrap();
    assert!(cdp.verify_page_scope(Some(&session)).is_err());
}

#[test]
fn round1_discover_once_can_enable_and_navigate_the_existing_blank_tab() {
    let levels = [nest_level("TOP", "page", "TOP", "", "about:blank")];
    let (mut cdp, _) = nest_browser(&levels);
    cdp.call("Target.setDiscoverTargets", json!({"discover":true}), None).unwrap();
    cdp.call("Target.getTargets", json!({}), None).unwrap();
    let session = crate::cdp::attach(&mut cdp, "TOP").unwrap();
    for method in ["Page.enable", "Network.enable", "Runtime.enable"] {
        cdp.call(method, json!({}), Some(&session)).unwrap_or_else(|e| panic!("{method}: {e}; private={} blocked={} protected={}", cdp.guard_sessions.contains(&session), cdp.blocked.contains(&session), cdp.is_protected_target("TOP")));
    }
    cdp.call("Page.navigate", json!({"url":NEST_TOP}), Some(&session)).unwrap();
}

#[test]
fn round1_target_discovery_omits_the_protected_middle_not_the_ordinary_page() {
    let levels = nest_chain(NEST_TOP, NEST_VAULT, NEST_INNER);
    let (mut cdp, _) = nest_browser(&levels);
    let list = cdp.call("Target.getTargets", json!({}), None).unwrap();
    let ids = list["targetInfos"].as_array().unwrap().iter().map(|info| info["targetId"].as_str().unwrap()).collect::<Vec<_>>();
    assert_eq!(ids, ["TOP", "INNER"]);
    assert!(cdp.call("Target.getTargetInfo", json!({"targetId":"MID"}), None).is_err());
    for method in ["Target.targetCreated", "Target.targetInfoChanged"] {
        cdp.absorb(json!({"method":method,"params":{"targetInfo":nest_info(&levels[1])}}));
        assert!(!cdp.events().iter().any(|event| event["params"]["targetInfo"]["targetId"] == "MID"));
    }
    assert!(cdp.call("Target.attachToTarget", json!({"targetId":"MID","flatten":true}), None).is_err());
}

#[test]
fn nested_oopif_unguarded_mid_leaves_the_grandchild_readable() {
    let levels = vec![
        nest_level("TOP", "page", "TOP", "", NEST_TOP),
        nest_level("MID", "iframe", "MIDF", "TOP", NEST_MID),
        nest_level("INNER", "iframe", "INNER", "MIDF", NEST_INNER),
    ];
    let (mut cdp, browser) = nest_browser(&levels);
    nest_attach_all(&mut cdp, &browser, &[levels[0], levels[2]]);
    let attached = cdp.call("Target.attachToTarget", json!({ "targetId": "INNER", "flatten": true }), None);
    nest_pump(&mut cdp);
    browser.borrow_mut().sessions.insert("LIVE-INNER".into(), "INNER".into());
    cdp.absorb(json!({ "method": "Target.attachedToTarget", "params": { "sessionId": "LIVE-INNER", "targetInfo": nest_info(&levels[2]), "waitingForDebugger": false } }));
    let _ = cdp.call("Runtime.enable", json!({}), Some("LIVE-INNER"));
    nest_pump(&mut cdp);
    assert!(!cdp.guards.contains_key("MID"), "mid must stay unguarded for this shape");
    cdp.page_scope_owners.insert("MIDF".into(), "TOP".into());
    let inner = nest_use(&mut cdp, &browser, "INNER");
    assert!(attached.is_ok(), "an unknown mid must not hold the grandchild: {attached:?}");
    nest_all_admitted(&inner, "unbound mid frame");
}

#[test]
fn nested_oopif_mid_guard_lost_with_stale_page_scope_owner_leaves_the_grandchild_readable() {
    let (mut cdp, browser, _) = nest_ordinary_attached();
    cdp.guards.remove("MID");
    cdp.page_scope_owners.insert("MID".into(), "TOP".into());
    let inner = nest_use(&mut cdp, &browser, "INNER");
    nest_all_admitted(&inner, "mid without its own guard");
}

#[test]
fn nested_oopif_mid_root_that_does_not_match_the_parent_frame_refuses() {
    let (mut cdp, browser, _) = nest_ordinary_attached();
    browser.borrow_mut().trees.insert("MID".into(), nest_tree(&nest_level("MID", "iframe", "OTHER", "TOP", NEST_MID)));
    let inner = nest_use(&mut cdp, &browser, "INNER");
    nest_live_refused(&inner, "mid root moved");
}

#[test]
fn nested_oopif_mid_root_without_parent_leaves_the_grandchild_readable() {
    let (mut cdp, browser, _) = nest_ordinary_attached();
    browser.borrow_mut().trees.insert("MID".into(), nest_tree(&nest_level("MID", "iframe", "MID", "", NEST_MID)));
    let inner = nest_use(&mut cdp, &browser, "INNER");
    nest_all_admitted(&inner, "mid root claims to be a top frame");
}

#[test]
fn nested_oopif_cyclic_iframe_ancestry_refuses() {
    let levels = vec![
        nest_level("TOP", "page", "TOP", "", NEST_TOP),
        nest_level("A", "iframe", "A", "B", NEST_MID),
        nest_level("B", "iframe", "B", "A", "http://loop.other.test/b"),
        nest_level("INNER", "iframe", "INNER", "A", NEST_INNER),
    ];
    let (mut cdp, browser) = nest_browser(&levels);
    nest_attach_all(&mut cdp, &browser, &levels);
    let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
    let listed: Vec<String> = listed["targetInfos"].as_array().unwrap().iter().map(|info| info["targetId"].as_str().unwrap_or("").to_string()).collect();
    assert!(listed.contains(&"TOP".to_string()), "{listed:?}");
    let mut refused = 0;
    for target in ["INNER", "A", "B"] {
        assert!(!listed.contains(&target.to_string()), "{target} must be hidden: {listed:?}");
        let attach = cdp.call("Target.attachToTarget", json!({ "targetId": target, "flatten": true }), None);
        assert!(attach.as_ref().is_err_and(|error| error.starts_with("slicc: refused:")), "{target}: {attach:?}");
        refused += 1;
        let info = cdp.call("Target.getTargetInfo", json!({ "targetId": target }), None);
        assert!(info.as_ref().is_err_and(|error| error.starts_with("slicc: refused:")), "{target}: {info:?}");
        refused += 1;
        let used = nest_use(&mut cdp, &browser, target);
        if target != "A" {
            assert_eq!(used.sessions, 0, "{target} must not hold a client session");
        }
        nest_all_refused(&used, target);
        refused += used.results.len();
    }
    assert!(refused >= 6, "{refused}");
    let (mut cdp, browser, _) = nest_ordinary_attached();
    nest_set(&browser, nest_level("MID", "iframe", "MID", "INNER", NEST_MID));
    for target in ["INNER", "MID"] {
        let used = nest_use(&mut cdp, &browser, target);
        nest_live_refused(&used, &format!("late cycle at {target}"));
    }
}

#[test]
fn nested_oopif_cycle_member_attached_before_its_parent_was_known_has_its_content_refused() {
    let levels = vec![
        nest_level("TOP", "page", "TOP", "", NEST_TOP),
        nest_level("A", "iframe", "A", "B", NEST_MID),
        nest_level("B", "iframe", "B", "A", "http://loop.other.test/b"),
        nest_level("INNER", "iframe", "INNER", "A", NEST_INNER),
    ];
    let (mut cdp, browser) = nest_browser(&levels);
    nest_attach_all(&mut cdp, &browser, &levels);
    let used = nest_use(&mut cdp, &browser, "A");
    nest_live_refused(&used, "attached before its parent was known");
    assert!(!used.results.is_empty());
}

#[test]
fn nested_oopif_iframe_chain_deeper_than_the_bound_refuses() {
    const IDS: [&str; 10] = ["L1", "L2", "L3", "L4", "L5", "L6", "L7", "L8", "L9", "L10"];
    let mut levels = vec![nest_level("TOP", "page", "TOP", "", NEST_TOP)];
    let mut parent = "TOP";
    for id in IDS {
        levels.push(nest_level(id, "iframe", id, parent, NEST_MID));
        parent = id;
    }
    let (mut cdp, browser) = nest_browser(&levels);
    nest_attach_all(&mut cdp, &browser, &levels);
    let within = nest_use(&mut cdp, &browser, "L7");
    nest_all_admitted(&within, "depth within bound");
    for target in ["L8", "L10"] {
        let beyond = nest_use(&mut cdp, &browser, target);
        nest_live_refused(&beyond, &format!("depth beyond bound at {target}"));
    }
}

#[test]
fn nested_oopif_level_that_turns_protected_after_the_proof_voids_only_its_own_proof() {
    for (target, kind, parent) in [("TOP", "page", ""), ("MID", "iframe", "TOP"), ("INNER", "iframe", "MID")] {
        for url in [NEST_SEVEN, NEST_VAULT, "chrome-extension://abcdefghijklmnopabcdefghijklmnop/frame.html"] {
            if target == "TOP" && url.starts_with("chrome-extension:") {
                continue;
            }
            let (mut cdp, browser, _) = nest_ordinary_attached();
            nest_set(&browser, nest_level(target, kind, target, parent, url));
            let silent = nest_use(&mut cdp, &browser, "INNER");
            if target == "TOP" {
                nest_all_admitted(&silent, &format!("ordinary grandchild of {url}"));
            } else {
                nest_live_refused(&silent, &format!("{target} silently became {url}"));
            }
        }
    }
}

#[test]
fn nested_oopif_mid_navigation_to_seven_leaves_the_grandchild_readable() {
    let (mut cdp, browser, _) = nest_ordinary_attached();
    let seven = nest_level("MID", "iframe", "MID", "TOP", NEST_SEVEN);
    nest_set(&browser, seven);
    let mid_guard = cdp.guards.get("MID").cloned().unwrap();
    cdp.absorb(json!({ "method": "Target.targetInfoChanged", "params": { "targetInfo": nest_info(&seven) } }));
    cdp.absorb(json!({ "method": "Page.frameNavigated", "sessionId": mid_guard, "params": { "frame": nest_tree(&seven)["frameTree"]["frame"], "type": "Navigation" } }));
    nest_pump(&mut cdp);
    let announced = nest_use(&mut cdp, &browser, "INNER");
    nest_live_refused(&announced, "announced late protect");
    assert!(cdp.target_protected("MID", false).unwrap(), "the mid itself stays protected");
    nest_set(&browser, nest_level("MID", "iframe", "MID", "TOP", NEST_MID));
    let back = nest_use(&mut cdp, &browser, "INNER");
    nest_live_refused(&back, "the latched mid keeps the pixels withheld when it looks ordinary again");
}

struct FlowBrowser {
    infos: Vec<Value>,
    trees: std::collections::BTreeMap<String, Value>,
    contexts: std::collections::BTreeMap<String, u64>,
    sessions: std::collections::BTreeMap<String, String>,
    pending: VecDeque<String>,
    attaches: usize,
    next_context: u64,
    discovering: bool,
}

struct FlowBackend {
    inbox: VecDeque<String>,
    browser: std::rc::Rc<std::cell::RefCell<FlowBrowser>>,
}

impl FlowBrowser {
    fn info(&self, target: &str) -> Option<Value> {
        self.infos.iter().find(|info| info["targetId"] == target).cloned()
    }

    fn sessions_of(&self, target: &str) -> Vec<String> {
        self.sessions.iter().filter(|(_, owner)| owner.as_str() == target).map(|(session, _)| session.clone()).collect()
    }

    fn event(&mut self, value: Value) {
        self.pending.push_back(value.to_string());
    }

    fn on_sessions(&mut self, target: &str, method: &str, params: Value) {
        for session in self.sessions_of(target) {
            self.event(json!({ "method": method, "sessionId": session, "params": params }));
        }
    }

    fn create(&mut self, target: &str, kind: &str, parent: &str, url: &str) {
        let mut info = json!({ "targetId": target, "type": kind, "url": url, "title": "", "attached": false, "browserContextId": "CTX" });
        let mut frame = json!({ "id": target, "url": url, "securityOrigin": nest_origin(url), "loaderId": format!("L-{target}-{}", self.next_context) });
        if !parent.is_empty() {
            info["parentFrameId"] = json!(parent);
            frame["parentId"] = json!(parent);
        }
        self.infos.push(info.clone());
        self.trees.insert(target.into(), json!({ "frameTree": { "frame": frame } }));
        self.next_context += 1;
        self.contexts.insert(target.into(), self.next_context);
        if self.discovering {
            self.event(json!({ "method": "Target.targetCreated", "params": { "targetInfo": info } }));
        }
        if !parent.is_empty() {
            let owner = self.infos.iter().find(|info| info["targetId"] == parent).and_then(|info| info["targetId"].as_str()).unwrap_or("").to_string();
            self.on_sessions(&owner, "Page.frameAttached", json!({ "frameId": target, "parentFrameId": parent }));
        }
    }

    fn destroy(&mut self, target: &str) {
        if let Some(info) = self.info(target) {
            if let Some(parent) = info["parentFrameId"].as_str().map(str::to_string) {
                self.on_sessions(&parent, "Page.frameDetached", json!({ "frameId": target, "reason": "swap" }));
            }
        }
        for session in self.sessions_of(target) {
            self.event(json!({ "method": "Target.detachedFromTarget", "params": { "sessionId": session, "targetId": target } }));
            self.sessions.remove(&session);
        }
        self.infos.retain(|info| info["targetId"] != target);
        self.trees.remove(target);
        self.contexts.remove(target);
        self.event(json!({ "method": "Target.targetDestroyed", "params": { "targetId": target } }));
    }

    fn navigate(&mut self, target: &str, url: &str) {
        self.next_context += 1;
        let context = self.next_context;
        let tree = self.trees.get_mut(target).unwrap();
        tree["frameTree"]["frame"]["url"] = json!(url);
        tree["frameTree"]["frame"]["securityOrigin"] = json!(nest_origin(url));
        tree["frameTree"]["frame"]["loaderId"] = json!(format!("L-{target}-{context}"));
        let frame = tree["frameTree"]["frame"].clone();
        self.contexts.insert(target.into(), context);
        if let Some(info) = self.infos.iter_mut().find(|info| info["targetId"] == target) {
            info["url"] = json!(url);
        }
        let info = self.info(target).unwrap();
        self.on_sessions(target, "Runtime.executionContextsCleared", json!({}));
        self.on_sessions(target, "Page.frameNavigated", json!({ "frame": frame, "type": "Navigation" }));
        self.event(json!({ "method": "Target.targetInfoChanged", "params": { "targetInfo": info } }));
        for session in self.sessions_of(target) {
            let frame = frame.clone();
            self.event(json!({ "method": "Runtime.executionContextCreated", "sessionId": session, "params": { "context": {
                "id": context, "uniqueId": format!("unique-{target}-{context}"), "origin": frame["securityOrigin"], "name": "",
                "auxData": { "frameId": frame["id"], "isDefault": true, "type": "default" } } } }));
        }
    }
}

impl Transport for FlowBackend {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(text).unwrap();
        let method = call["method"].as_str().unwrap();
        let session = call["sessionId"].as_str().unwrap_or("").to_string();
        let mut browser = self.browser.borrow_mut();
        if !session.is_empty() && !browser.sessions.contains_key(&session) {
            self.inbox.push_back(json!({ "id": call["id"], "sessionId": session, "error": { "code": -32001, "message": format!("Session with given id not found.") } }).to_string());
            return Ok(());
        }
        let owner = browser.sessions.get(&session).cloned().unwrap_or_default();
        let fail = |inbox: &mut VecDeque<String>, message: &str| {
            inbox.push_back(json!({ "id": call["id"], "sessionId": call.get("sessionId"), "error": { "message": message } }).to_string());
        };
        let result = match method {
            "Target.setDiscoverTargets" => {
                browser.discovering = true;
                for info in browser.infos.clone() {
                    browser.event(json!({ "method": "Target.targetCreated", "params": { "targetInfo": info } }));
                }
                json!({})
            }
            "Target.getTargets" => json!({ "targetInfos": browser.infos }),
            "Target.getTargetInfo" => {
                let wanted = call["params"]["targetId"].as_str().map(str::to_string).unwrap_or(owner.clone());
                match browser.info(&wanted) {
                    Some(info) => json!({ "targetInfo": info }),
                    None => return Ok(fail(&mut self.inbox, "No target with given id found")),
                }
            }
            "Target.attachToTarget" => {
                let target = call["params"]["targetId"].as_str().unwrap_or("").to_string();
                let Some(info) = browser.info(&target) else { return Ok(fail(&mut self.inbox, "No target with given id found")) };
                browser.attaches += 1;
                let child = format!("S{}-{target}", browser.attaches);
                browser.sessions.insert(child.clone(), target.clone());
                browser.event(json!({ "method": "Target.attachedToTarget", "params": { "sessionId": child, "targetInfo": info, "waitingForDebugger": false } }));
                json!({ "sessionId": child })
            }
            "Target.setAutoAttach" => json!({}),
            "Target.detachFromTarget" => {
                if let Some(child) = call["params"]["sessionId"].as_str() {
                    if let Some(target) = browser.sessions.remove(child) {
                        browser.event(json!({ "method": "Target.detachedFromTarget", "params": { "sessionId": child, "targetId": target } }));
                    }
                }
                json!({})
            }
            "Page.getFrameTree" => browser.trees.get(&owner).cloned().unwrap_or(json!({})),
            "Page.getResourceTree" => {
                let frame = browser.trees.get(&owner).map(|tree| tree["frameTree"]["frame"].clone()).unwrap_or(json!({}));
                json!({ "frameTree": { "frame": frame, "resources": [] } })
            }
            "Runtime.enable" => {
                if let (Some(frame), Some(id)) = (browser.trees.get(&owner).map(|tree| tree["frameTree"]["frame"].clone()), browser.contexts.get(&owner).copied()) {
                    browser.event(json!({ "method": "Runtime.executionContextCreated", "sessionId": session, "params": { "context": {
                        "id": id, "uniqueId": format!("unique-{owner}-{id}"), "origin": frame["securityOrigin"], "name": "",
                        "auxData": { "frameId": frame["id"], "isDefault": true, "type": "default" } } } }));
                }
                json!({})
            }
            "Runtime.evaluate" => {
                let wanted = call["params"].get("contextId").and_then(Value::as_u64);
                if wanted.is_some_and(|id| browser.contexts.get(&owner) != Some(&id)) {
                    return Ok(fail(&mut self.inbox, "Cannot find context with specified id"));
                }
                json!({ "result": { "type": "string", "value": "ok" } })
            }
            "Page.captureScreenshot" => json!({ "data": "pixels" }),
            _ => json!({}),
        };
        while let Some(event) = browser.pending.pop_front() {
            self.inbox.push_back(event);
        }
        self.inbox.push_back(json!({ "id": call["id"], "sessionId": call.get("sessionId"), "result": result }).to_string());
        Ok(())
    }

    fn recv_text(&mut self, _deadline: Instant) -> Result<Option<String>, String> {
        if let Some(event) = self.inbox.pop_front() {
            return Ok(Some(event));
        }
        Ok(self.browser.borrow_mut().pending.pop_front())
    }
}

struct Flow {
    cdp: Cdp,
    browser: std::rc::Rc<std::cell::RefCell<FlowBrowser>>,
    children: Vec<String>,
    from: usize,
}

impl Flow {
    fn new(top: &str, mid: &str, inner: &str) -> Self {
        let browser = std::rc::Rc::new(std::cell::RefCell::new(FlowBrowser {
            infos: Vec::new(),
            trees: std::collections::BTreeMap::new(),
            contexts: std::collections::BTreeMap::new(),
            sessions: std::collections::BTreeMap::new(),
            pending: VecDeque::new(),
            attaches: 0,
            next_context: 20,
            discovering: false,
        }));
        {
            let mut browser = browser.borrow_mut();
            browser.create("TOP", "page", "", top);
            browser.create("MID1", "iframe", "TOP", mid);
            browser.create("INNER1", "iframe", "MID1", inner);
        }
        let cdp = Cdp::from_transport(Box::new(FlowBackend { inbox: VecDeque::new(), browser: browser.clone() }));
        Flow { cdp, browser, children: Vec::new(), from: 0 }
    }

    fn pump(&mut self) {
        for _ in 0..16 {
            let _ = self.cdp.pump(Instant::now());
        }
    }

    fn attach(&mut self, target: &str) -> Result<String, String> {
        let attached = self.cdp.call("Target.attachToTarget", json!({ "targetId": target, "flatten": true }), None);
        self.pump();
        let session = attached?["sessionId"].as_str().unwrap_or("").to_string();
        let _ = self.cdp.call("Target.setAutoAttach", json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }), Some(&session));
        Ok(session)
    }

    fn enable_children(&mut self) -> Vec<(String, Result<Value, String>)> {
        let mut answers = Vec::new();
        for child in self.children.clone() {
            answers.push((child.clone(), self.cdp.call("Page.enable", json!({}), Some(&child))));
            answers.push((child.clone(), self.cdp.call("Runtime.enable", json!({}), Some(&child))));
        }
        self.pump();
        answers
    }

    fn adopt(&mut self, mid: &str, inner: &str) -> Vec<(String, Result<Value, String>)> {
        let mut attaches = Vec::new();
        for target in [mid, inner] {
            match self.attach(target) {
                Ok(session) => self.children.push(session),
                Err(error) => attaches.push((target.to_string(), Err(error))),
            }
        }
        let mut answers = self.enable_children();
        answers.extend(attaches);
        answers
    }

    fn context(&self, inner: &str) -> Option<(String, u64)> {
        let frame = inner;
        self.cdp.events()[self.from..].iter().rev().find_map(|event| {
            let context = &event["params"]["context"];
            (event["method"] == "Runtime.executionContextCreated" && context["auxData"]["frameId"] == frame)
                .then(|| (event["sessionId"].as_str().unwrap_or("").to_string(), context["id"].as_u64().unwrap_or(0)))
        })
    }

    fn frame_event_for(&self, inner: &str, mid: &str) -> bool {
        self.cdp.events()[self.from..].iter().any(|event| {
            matches!(event["method"].as_str(), Some("Page.frameAttached" | "Page.frameNavigated" | "Page.frameDetached"))
                && (event["params"]["frameId"] == inner || event["params"]["frame"]["id"] == inner
                    || event["params"]["parentFrameId"] == mid || event["params"]["frame"]["parentId"] == mid)
        })
    }
}

fn flow_generations(top: &'static str, mid: &'static str, inner: &'static str) -> (Flow, Vec<(String, Result<Value, String>)>) {
    let mut flow = Flow::new(top, mid, inner);
    let page = flow.attach("TOP").expect("top attach");
    let _ = flow.cdp.call("Page.enable", json!({}), Some(&page));
    flow.from = flow.cdp.events().len();
    let mut answers = Vec::new();
    match flow.attach("MID1") {
        Ok(session) => flow.children.push(session),
        Err(error) => answers.push(("MID1".into(), Err(error))),
    }
    let _ = flow.cdp.call("Target.getTargets", json!({}), None);
    match flow.attach("INNER1") {
        Ok(session) => flow.children.push(session),
        Err(error) => answers.push(("INNER1".into(), Err(error))),
    }
    for session in std::iter::once(page.clone()).chain(flow.children.clone()) {
        let _ = flow.cdp.call("Page.getFrameTree", json!({}), Some(&session));
    }
    let _ = flow.cdp.call("Runtime.enable", json!({}), Some(&page));
    answers.extend(flow.enable_children());
    let _ = flow.cdp.call("Network.enable", json!({}), Some(&page));
    {
        let mut browser = flow.browser.borrow_mut();
        browser.destroy("INNER1");
        browser.destroy("MID1");
        browser.navigate("TOP", &format!("{top}?live=1"));
        browser.create("MID2", "iframe", "TOP", mid);
        browser.create("INNER2", "iframe", "MID2", inner);
    }
    flow.pump();
    answers.extend(flow.adopt("MID2", "INNER2"));
    {
        let mut browser = flow.browser.borrow_mut();
        browser.destroy("INNER2");
        browser.navigate("MID2", &format!("{mid}?live=2"));
        browser.create("INNER3", "iframe", "MID2", inner);
    }
    flow.pump();
    answers.extend(flow.adopt("MID2", "INNER3"));
    (flow, answers)
}

#[test]
fn ordinary_nested_oopif_harness_flow_survives_live_generations() {
    let (mut flow, answers) = flow_generations(NEST_TOP, NEST_MID, NEST_INNER);
    let live: Vec<String> = flow.browser.borrow().sessions.keys().cloned().collect();
    for (session, answer) in &answers {
        if live.contains(session) || !session.starts_with('S') {
            assert!(answer.is_ok(), "live child {session} must enable and attach: {answer:?}");
        }
    }
    assert!(flow.frame_event_for("INNER3", "MID2"), "a frame event must name the live grandchild");
    let (session, context) = flow.context("INNER3").expect("live grandchild context must reach the client");
    assert!(!flow.cdp.session_blocked(&session), "live grandchild session must not be blocked");
    let evaluated = flow.cdp.call("Runtime.evaluate", json!({ "expression": "location.href", "returnByValue": true, "contextId": context }), Some(&session));
    assert!(evaluated.is_ok(), "evaluate in the live grandchild must work: {evaluated:?}");
    assert!(!flow.cdp.is_protected_target("MID2"), "the ordinary mid must not latch protected");
}

#[test]
fn nested_oopif_harness_flow_mid_turning_seven_refuses_only_the_mid() {
    let mut flow = Flow::new(NEST_TOP, NEST_MID, NEST_INNER);
    let page = flow.attach("TOP").unwrap();
    let _ = flow.cdp.call("Page.enable", json!({}), Some(&page));
    for target in ["MID1", "INNER1"] {
        let session = flow.attach(target).unwrap();
        flow.children.push(session);
    }
    assert!(flow.enable_children().iter().all(|(_, answer)| answer.is_ok()));
    {
        let mut browser = flow.browser.borrow_mut();
        browser.destroy("INNER1");
        browser.navigate("MID1", NEST_SEVEN);
        browser.create("INNER2", "iframe", "MID1", NEST_INNER);
    }
    flow.pump();
    let mid = flow.children[0].clone();
    assert!(flow.cdp.call("Runtime.evaluate", json!({ "expression": "1" }), Some(&mid)).is_err(), "a mid on seven must refuse");
    assert!(flow.cdp.is_protected_target("MID1"), "a mid on seven latches by its own url");
    let listed = flow.cdp.call("Target.getTargets", json!({}), None).unwrap();
    assert!(listed["targetInfos"].as_array().unwrap().iter().any(|info| info["targetId"] == "INNER2"), "{listed}");
    assert!(flow.cdp.call("Target.attachToTarget", json!({ "targetId": "INNER2", "flatten": true }), None).is_ok(), "an ordinary grandchild under a seven mid is admitted");
}

#[test]
fn nested_oopif_harness_flow_top_turning_seven_admits_ordinary_children() {
    let mut flow = Flow::new(NEST_TOP, NEST_MID, NEST_INNER);
    let page = flow.attach("TOP").unwrap();
    let _ = flow.cdp.call("Page.enable", json!({}), Some(&page));
    for target in ["MID1", "INNER1"] {
        let session = flow.attach(target).unwrap();
        flow.children.push(session);
    }
    assert!(flow.enable_children().iter().all(|(_, answer)| answer.is_ok()));
    {
        let mut browser = flow.browser.borrow_mut();
        browser.destroy("INNER1");
        browser.destroy("MID1");
        browser.navigate("TOP", NEST_SEVEN);
        browser.create("MID2", "iframe", "TOP", NEST_MID);
        browser.create("INNER2", "iframe", "MID2", NEST_INNER);
    }
    flow.pump();
    for target in ["MID2", "INNER2"] {
        assert!(flow.cdp.call("Target.attachToTarget", json!({ "targetId": target, "flatten": true }), None).is_ok(), "an ordinary {target} under a seven top is admitted");
    }
}

#[test]
fn sibling_oopif_survives_when_another_sibling_is_destroyed() {
    let mut flow = Flow::new(NEST_TOP, NEST_MID, NEST_INNER);
    flow.browser.borrow_mut().create("SIBLING", "iframe", "TOP", "http://grid.other.test/grid");
    let page = flow.attach("TOP").unwrap();
    let _ = flow.cdp.call("Page.enable", json!({}), Some(&page));
    for target in ["MID1", "SIBLING"] {
        let session = flow.attach(target).unwrap();
        flow.children.push(session);
    }
    assert!(flow.enable_children().iter().all(|(_, answer)| answer.is_ok()));
    let sibling = flow.children[1].clone();
    assert!(flow.cdp.call("Runtime.evaluate", json!({ "expression": "1" }), Some(&sibling)).is_ok());
    {
        let mut browser = flow.browser.borrow_mut();
        browser.destroy("INNER1");
        browser.destroy("MID1");
    }
    flow.pump();
    assert!(!flow.cdp.session_blocked(&sibling), "an ordinary sibling must not be cut when another iframe goes away");
    assert!(flow.cdp.call("Runtime.evaluate", json!({ "expression": "1" }), Some(&sibling)).is_ok());
    assert!(!flow.cdp.is_protected_target("SIBLING"));
}

fn nest_latched_mid_leaves_inner_readable(latch: impl FnOnce(&mut Cdp)) {
    let (mut cdp, browser, _) = nest_ordinary_attached();
    latch(&mut cdp);
    let mid = cdp.targets.get("MID").cloned().unwrap();
    let before = cdp.info_protected(&mid);
    let inner = nest_client_sessions(&cdp, &browser, "INNER");
    assert!(!inner.is_empty());
    assert!(inner.iter().all(|session| !cdp.session_blocked(session)), "the latch case must not go through a blocked session");
    assert!(cdp.document_state_for("INNER", true, None).is_some(), "the ordinary grandchild is judged by its own origin, not by the mid");
    assert_eq!(cdp.info_protected(&mid), before, "reading the grandchild must not wash the mid verdict");
}

#[test]
fn nested_oopif_mid_protected_latch_leaves_the_grandchild_readable() {
    nest_latched_mid_leaves_inner_readable(|cdp| { cdp.protected_targets.insert("MID".into()); });
}

#[test]
fn nested_oopif_mid_kept_url_latch_leaves_the_grandchild_readable() {
    nest_latched_mid_leaves_inner_readable(|cdp| { cdp.kept_url_latch.insert("MID".into()); });
}

#[test]
fn nested_oopif_mid_navigating_leaves_the_grandchild_readable() {
    nest_latched_mid_leaves_inner_readable(|cdp| { cdp.documents.get_mut("MID").unwrap().navigating = true; });
}

#[test]
fn nested_oopif_mid_previous_leaves_the_grandchild_readable() {
    nest_latched_mid_leaves_inner_readable(|cdp| { cdp.documents.get_mut("MID").unwrap().previous = true; });
}

fn nest_mid_document(change: impl FnOnce(&mut super::MainDocument)) {
    nest_latched_mid_leaves_inner_readable(|cdp| change(cdp.documents.get_mut("MID").unwrap()));
}

#[test]
fn nested_oopif_mid_document_url_on_seven_leaves_the_grandchild_readable() {
    nest_mid_document(|doc| doc.url = NEST_SEVEN.into());
}

#[test]
fn nested_oopif_mid_document_origin_on_seven_leaves_the_grandchild_readable() {
    nest_mid_document(|doc| doc.origin = "https://seven.sliccy.ai".into());
}

#[test]
fn nested_oopif_mid_masked_error_document_leaves_the_grandchild_readable() {
    nest_mid_document(|doc| {
        doc.url = "chrome-error://chromewebdata/".into();
        doc.origin = "://".into();
        doc.unreachable_url = String::new();
    });
}

#[test]
fn nested_oopif_mid_ordinary_error_document_leaves_the_grandchild_readable() {
    nest_mid_document(|doc| {
        doc.url = "chrome-error://chromewebdata/".into();
        doc.origin = "://".into();
        doc.unreachable_url = NEST_MID.into();
    });
}

#[test]
fn nested_oopif_mid_fresh_read_on_seven_leaves_the_grandchild_readable() {
    for url in [NEST_SEVEN, "https://seven.sliccy.ai/login", NEST_VAULT, "chrome-error://chromewebdata/", "chrome-extension://abcdefghijklmnopabcdefghijklmnop/frame.html"] {
        let (mut cdp, browser, _) = nest_ordinary_attached();
        browser.borrow_mut().once.insert("MID".into(), nest_tree(&nest_level("MID", "iframe", "MID", "TOP", url)));
        let inner = nest_client_sessions(&cdp, &browser, "INNER");
        assert!(inner.iter().all(|session| !cdp.session_blocked(session)));
        assert!(cdp.document_state_for("INNER", true, None).is_some(), "a {url} read of the mid must not void the grandchild's own proof");
        assert!(browser.borrow().once.is_empty(), "the proof must have read the mid tree");
    }
}

fn nest_navigating_unreachable(url: &str) {
    let (mut cdp, browser, _) = nest_ordinary_attached();
    {
        let doc = cdp.documents.get_mut("MID").unwrap();
        doc.url = url.into();
        doc.unreachable_url = NEST_SEVEN.into();
        doc.previous = false;
        doc.navigating = true;
        doc.navigation_url = NEST_MID.into();
    }
    assert!(!cdp.protected_targets.contains("MID"));
    let inner = nest_client_sessions(&cdp, &browser, "INNER");
    assert!(!inner.is_empty() && inner.iter().all(|session| !cdp.session_blocked(session)));
    assert!(cdp.document_state_for("INNER", true, None).is_some(), "a mid whose unreachable URL is on seven must not void the grandchild's own proof");
}

#[test]
fn nested_oopif_mid_navigating_with_protected_unreachable_leaves_the_grandchild_readable() {
    nest_navigating_unreachable(NEST_MID);
}

#[test]
fn nested_oopif_mid_navigating_from_empty_url_with_protected_unreachable_leaves_the_grandchild_readable() {
    nest_navigating_unreachable("");
}

fn nest_middle_trees(browser: &std::rc::Rc<std::cell::RefCell<NestBrowser>>, mid: &str, inner: &str, inner_origin: &str) {
    let mid_origin = nest_origin(mid);
    let inner_frame = json!({ "id": "INNER", "parentId": "MID", "url": inner, "securityOrigin": inner_origin, "name": "innername", "loaderId": "L-INNER" });
    let mid_frame = json!({ "id": "MID", "parentId": "TOP", "url": mid, "securityOrigin": mid_origin, "name": "midname", "loaderId": "L-MID" });
    let top_frame = json!({ "id": "TOP", "url": NEST_TOP, "securityOrigin": nest_origin(NEST_TOP), "loaderId": "L-TOP" });
    let mut browser = browser.borrow_mut();
    browser.trees.insert("TOP".into(), json!({ "frameTree": { "frame": top_frame, "childFrames": [{ "frame": mid_frame.clone(), "childFrames": [{ "frame": inner_frame.clone() }] }] } }));
    browser.trees.insert("MID".into(), json!({ "frameTree": { "frame": mid_frame, "childFrames": [{ "frame": inner_frame.clone() }] } }));
    browser.trees.insert("INNER".into(), json!({ "frameTree": { "frame": inner_frame } }));
    browser.resources.insert("MID".into(), json!({
        "frame": {
            "secureContextType": "Secure",
            "crossOriginIsolatedContextType": "NotIsolated",
            "domainAndRegistry": "midregistry.test",
            "securityDetails": { "protocol": "TLS 1.3", "subjectName": "midsubject", "issuer": "midissuer", "validFrom": 1, "validTo": 2 },
        },
        "resources": [
            { "url": "https://cdn.neutral.test/midres/app.js", "type": "Script", "mimeType": "text/javascript", "contentSize": 4242 },
            { "url": format!("{mid_origin}/midres/style.css"), "type": "Stylesheet", "mimeType": "text/css", "contentSize": 4343 },
        ],
    }));
}

fn nest_middle_leaks(text: &str, mid: &str) -> bool {
    text.contains(mid) || text.contains("midname") || text.contains("unique-MID") || text.contains("midres") || text.contains("midsubject") || text.contains("midissuer") || text.contains("midregistry")
}

fn nest_tree_node<'a>(node: &'a Value, id: &str) -> Option<&'a Value> {
    if node["frame"]["id"] == id {
        return Some(node);
    }
    node.get("childFrames")?.as_array()?.iter().find_map(|child| nest_tree_node(child, id))
}

fn nest_middle_placeholder(reply: &Value, mid: &str) -> bool {
    let Some(node) = nest_tree_node(&reply["frameTree"], "MID") else {
        return false;
    };
    let origin = nest_origin(mid);
    let frame = &node["frame"];
    let bare = |value: &Value| value.as_str().is_none_or(|text| text.is_empty() || text == origin);
    node.get("resources").is_none_or(|resources| resources.as_array().is_some_and(Vec::is_empty))
        && frame.get("securityDetails").is_none_or(|details| details.is_null() || details.as_object().is_some_and(serde_json::Map::is_empty))
        && frame.as_object().is_some_and(|map| map.iter().all(|(key, value)| matches!(key.as_str(), "id" | "parentId" | "loaderId") || bare(value)))
}

fn nest_middle_probe(mid: &'static str, inner: &'static str, inner_origin: &str) -> Vec<(&'static str, bool)> {
    let levels = nest_chain(NEST_TOP, mid, inner);
    let (mut cdp, browser) = nest_browser(&levels);
    nest_middle_trees(&browser, mid, inner, inner_origin);
    nest_attach_all(&mut cdp, &browser, &levels);
    let top = nest_client_sessions(&cdp, &browser, "TOP");
    assert_eq!(top.len(), 1, "{mid} {inner}");
    let top = top[0].clone();
    let mut facts = Vec::new();
    let tree = cdp.call("Page.getFrameTree", json!({}), Some(&top));
    let text = tree.as_ref().map(Value::to_string).unwrap_or_default();
    assert!(!nest_middle_leaks(&text, mid), "{mid} {inner} frame tree leaks the middle: {text}");
    facts.push(("top frame tree answered", tree.is_ok()));
    facts.push(("middle origin in top frame tree", text.contains(&nest_origin(mid))));
    facts.push(("grandchild in top frame tree", text.contains("\"INNER\"")));
    let tree = cdp.call("Page.getResourceTree", json!({}), Some(&top));
    let text = tree.as_ref().map(Value::to_string).unwrap_or_default();
    assert!(!nest_middle_leaks(&text, mid), "{mid} {inner} resource tree leaks the middle: {text}");
    facts.push(("top resource tree answered", tree.is_ok()));
    facts.push(("middle origin in top resource tree", text.contains(&nest_origin(mid))));
    facts.push(("middle is a bare-origin placeholder without resources in top resource tree", tree.as_ref().is_ok_and(|reply| nest_middle_placeholder(reply, mid))));
    facts.push(("grandchild in top resource tree", text.contains("\"INNER\"")));
    let mut answered = true;
    for (method, params) in [
        ("Runtime.evaluate", json!({ "expression": "document.title", "returnByValue": true })),
        ("DOM.getDocument", json!({ "depth": -1, "pierce": true })),
        ("DOMSnapshot.captureSnapshot", json!({ "computedStyles": [] })),
    ] {
        let reply = cdp.call(method, params, Some(&top));
        let text = reply.as_ref().map(Value::to_string).unwrap_or_default();
        assert!(!nest_middle_leaks(&text, mid), "{mid} {inner} top {method} leaks the middle: {text}");
        answered &= reply.is_err_and(|error| error.starts_with("slicc: refused:"));
    }
    facts.push(("top session content refused", answered));
    let ax = cdp.call("Accessibility.getFullAXTree", json!({}), Some(&top));
    facts.push(("top session unscoped accessibility refused while the middle is in the page", ax.is_err_and(|error| error.starts_with("slicc: refused:"))));
    let input = cdp.call("Input.dispatchMouseEvent", json!({ "type": "mouseMoved", "x": 1, "y": 1 }), Some(&top));
    facts.push(("top session input refused while the middle is in the page", input.is_err_and(|error| error.starts_with("slicc: refused:"))));
    let attach = cdp.call("Target.attachToTarget", json!({ "targetId": "MID", "flatten": true }), None);
    assert!(attach.as_ref().is_err_and(|error| error.starts_with("slicc: refused:")), "{mid} {inner} middle attach: {attach:?}");
    let info = cdp.call("Target.getTargetInfo", json!({ "targetId": "MID" }), None);
    assert!(!nest_middle_leaks(&format!("{info:?}"), mid), "{mid} {inner} middle info: {info:?}");
    let listed = cdp.call("Target.getTargets", json!({}), None).unwrap().to_string();
    assert!(!nest_middle_leaks(&listed, mid), "{mid} {inner} listing: {listed}");
    let used = nest_use(&mut cdp, &browser, "MID");
    nest_all_refused(&used, "middle session reads");
    facts.push(("grandchild listed", listed.contains("\"INNER\"")));
    let attach = cdp.call("Target.attachToTarget", json!({ "targetId": "INNER", "flatten": true }), None);
    facts.push(("grandchild attach admitted", attach.is_ok()));
    let used = nest_use(&mut cdp, &browser, "INNER");
    facts.push(("grandchild session content refused", used.sessions > 0 && used.results.iter().all(|(_, result)| result.as_ref().is_err_and(|error| error.starts_with("slicc: refused:")))));
    facts.push(("grandchild pixels withheld while the middle is in the page", used.results.iter().any(|(what, result)| what == "screenshot" && result.as_ref().is_err_and(|error| error.starts_with("slicc: refused:")))));
    facts.push(("top page protected before middle events", cdp.is_protected_target("TOP")));
    {
        let mut browser = browser.borrow_mut();
        for tree in browser.trees.values_mut() {
            *tree = serde_json::from_str(&tree.to_string().replace("\"L-MID\"", "\"L2-MID\"").replace("\"L-INNER\"", "\"L2-INNER\"")).unwrap();
        }
    }
    let before = cdp.events().len();
    for (frame, parent, url, origin, name) in [("MID", "TOP", mid, nest_origin(mid), "midname"), ("INNER", "MID", inner, inner_origin.to_string(), "innername")] {
        cdp.absorb(json!({ "method": "Page.frameAttached", "sessionId": top, "params": { "frameId": frame, "parentFrameId": parent } }));
        cdp.absorb(json!({ "method": "Page.frameNavigated", "sessionId": top, "params": { "frame": { "id": frame, "parentId": parent, "url": url, "securityOrigin": origin, "name": name, "loaderId": format!("L2-{frame}") } } }));
        cdp.absorb(json!({ "method": "Runtime.executionContextCreated", "sessionId": top, "params": { "context": { "id": 90, "uniqueId": format!("unique-{frame}"), "origin": origin, "name": name, "auxData": { "frameId": frame, "isDefault": true, "type": "default" } } } }));
    }
    for (request, url) in [("R-MID-1", "https://cdn.neutral.test/midres/app.js".to_string()), ("R-MID-2", format!("{}/midres/style.css", nest_origin(mid)))] {
        cdp.absorb(json!({ "method": "Network.requestWillBeSent", "sessionId": top, "params": { "requestId": request, "loaderId": "L2-MID", "frameId": "MID", "documentURL": mid, "type": "Script", "request": { "url": url, "method": "GET", "headers": {} } } }));
        cdp.absorb(json!({ "method": "Network.responseReceived", "sessionId": top, "params": { "requestId": request, "loaderId": "L2-MID", "frameId": "MID", "type": "Script", "response": { "url": url, "status": 200, "headers": {}, "mimeType": "text/javascript", "securityDetails": { "protocol": "TLS 1.3", "subjectName": "midsubject", "issuer": "midissuer" } } } }));
    }

    nest_pump(&mut cdp);
    let events = serde_json::to_string(&cdp.events()[before..]).unwrap();
    assert!(!nest_middle_leaks(&events, mid), "{mid} {inner} top-session events leak the middle: {events}");
    facts.push(("grandchild frame event on top session", cdp.events()[before..].iter().any(|event| event["method"] == "Page.frameNavigated" && event["params"]["frame"]["id"] == "INNER")));
    facts.push(("grandchild context on top session", events.contains("unique-INNER")));
    facts.push(("middle origin in top session events", events.contains(&nest_origin(mid))));
    let all = serde_json::to_string(cdp.events()).unwrap();
    assert!(!nest_middle_leaks(&all, mid), "{mid} {inner} client events leak the middle: {all}");
    facts.push(("top page latched after in-process middle events", cdp.is_protected_target("TOP")));
    let used = nest_use(&mut cdp, &browser, "INNER");
    facts.push(("grandchild session content refused after middle events", used.sessions > 0 && used.results.iter().all(|(_, result)| result.as_ref().is_err_and(|error| error.starts_with("slicc: refused:")))));
    facts
}

#[test]
fn a_protected_middle_frame_never_leaks_through_its_ordinary_top_or_grandchild() {
    for mid in [NEST_SEVEN, NEST_VAULT] {
        for (inner, origin) in [(NEST_INNER, "http://plain.guard.test"), ("about:srcdoc", "null")] {
            let facts = nest_middle_probe(mid, inner, origin);
            let want = vec![
                ("top frame tree answered", true),
                ("middle origin in top frame tree", true),
                ("grandchild in top frame tree", true),
                ("top resource tree answered", true),
                ("middle origin in top resource tree", true),
                ("middle is a bare-origin placeholder without resources in top resource tree", true),
                ("grandchild in top resource tree", true),
                ("top session content refused", true),
                ("top session unscoped accessibility refused while the middle is in the page", true),
                ("top session input refused while the middle is in the page", true),
                ("grandchild listed", true),
                ("grandchild attach admitted", true),
                ("grandchild session content refused", true),
                ("grandchild pixels withheld while the middle is in the page", true),
                ("top page protected before middle events", false),
                ("grandchild frame event on top session", true),
                ("grandchild context on top session", false),
                ("middle origin in top session events", false),
                ("top page latched after in-process middle events", false),
                ("grandchild session content refused after middle events", true),
            ];
            assert_eq!(facts, want, "{mid} {inner}");
        }
    }
}
