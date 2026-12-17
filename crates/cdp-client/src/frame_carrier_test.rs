const CARRIER_MARK: &str = "FRAME_CARRIER_MARK";
const ORDINARY: &str = "https://ordinary.example/page";
const ORDINARY_ORIGIN: &str = "https://ordinary.example";
const VAULT: &str = "https://vault.sliccy.ai/private/FRAME_CARRIER_MARK";
const VAULT_ORIGIN: &str = "https://vault.sliccy.ai";

struct CarrierState {
    tree: Value,
    client_tree: Option<Value>,
    client_error: Option<Value>,
    client_reads: usize,
    resources: Value,
    history: Value,
    inbox: VecDeque<String>,
    tree_serves: usize,
    after_client_tree: Vec<Value>,
}

struct CarrierTransport {
    state: Rc<RefCell<CarrierState>>,
}

impl Transport for CarrierTransport {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(text).unwrap();
        let mut state = self.state.borrow_mut();
        if call["method"] == "Page.getFrameTree" {
            state.tree_serves += 1;
        }
        if call["sessionId"] == "S" && super::tree_read(call["method"].as_str().unwrap_or("")) {
            state.client_reads += 1;
            if let Some(error) = state.client_error.clone() {
                state.inbox.push_back(json!({"id":call["id"],"sessionId":"S","error":error}).to_string());
                return Ok(());
            }
        }
        let result = match call["method"].as_str().unwrap_or("") {
            "Page.getFrameTree" if call["sessionId"] == "S" => json!({"frameTree":state.client_tree.as_ref().unwrap_or(&state.tree)}),
            "Page.getFrameTree" => json!({ "frameTree": state.tree.clone() }),
            "Page.getResourceTree" => {
                state.tree_serves += 1;
                json!({ "frameTree": state.resources.clone() })
            }
            "Page.getNavigationHistory" => state.history.clone(),
            "Target.getTargets" => json!({"targetInfos":[{"targetId":"T","type":"page","url":ORDINARY}]}),
            _ => json!({}),
        };
        state.inbox.push_back(
            json!({
                "id": call["id"],
                "sessionId": call.get("sessionId"),
                "result": result,
            })
            .to_string(),
        );
        if call["sessionId"] == "S" && super::tree_read(call["method"].as_str().unwrap_or("")) {
            let events: Vec<_> = state.after_client_tree.drain(..).map(|event| event.to_string()).collect();
            state.inbox.extend(events);
        }
        Ok(())
    }

    fn recv_text(&mut self, _deadline: Instant) -> Result<Option<String>, String> {
        Ok(self.state.borrow_mut().inbox.pop_front())
    }
}

fn frame(id: &str, url: &str, origin: &str, name: &str, loader: &str) -> Value {
    json!({
        "id": id,
        "loaderId": loader,
        "url": url,
        "securityOrigin": origin,
        "mimeType": "text/html",
        "name": name,
    })
}

fn ordinary_tree_with_named_iframe() -> Value {
    json!({
        "frame": frame("MAIN", ORDINARY, ORDINARY_ORIGIN, "", "L0"),
        "childFrames": [{
            "frame": frame("IFRAME", "https://ordinary.example/embed", ORDINARY_ORIGIN, "playwright-frame", "L1"),
        }],
    })
}

fn carrier_cdp(tree: Value) -> (Cdp, Rc<RefCell<CarrierState>>) {
    let resources = tree.clone();
    let state = Rc::new(RefCell::new(CarrierState {
        tree,
        client_tree: None,
        client_error: None,
        client_reads: 0,
        resources,
        history: json!({
            "currentIndex": 0,
            "entries": [{
                "id": 1,
                "url": ORDINARY,
                "userTypedURL": ORDINARY,
                "title": "ordinary",
                "transitionType": "typed",
            }],
        }),
        inbox: VecDeque::new(),
        tree_serves: 0,
        after_client_tree: Vec::new(),
    }));
    let mut cdp = Cdp::from_transport(Box::new(CarrierTransport {
        state: state.clone(),
    }));
    cdp.session_targets.insert("S".into(), "T".into());
    cdp.absorb(json!({
        "method": "Target.targetInfoChanged",
        "params": {
            "targetInfo": {
                "targetId": "T",
                "type": "page",
                "url": ORDINARY,
                "title": "ordinary",
            }
        }
    }));
    cdp.absorb(json!({
        "method": "Page.frameNavigated",
        "sessionId": "S",
        "params": {
            "frame": frame("MAIN", ORDINARY, ORDINARY_ORIGIN, "", "L0"),
        }
    }));
    (cdp, state)
}

fn measured_carrier_cdp(tree: Value) -> (Cdp, Rc<RefCell<CarrierState>>) {
    let (mut cdp, state) = carrier_cdp(tree);
    cdp.guards.insert("T".into(), "G".into());
    cdp.guard_sessions.insert("G".into());
    cdp.session_targets.insert("G".into(), "T".into());
    (cdp, state)
}

fn assert_refused(result: Result<Value, String>) {
    assert!(
        result
            .as_ref()
            .err()
            .is_some_and(|error| error.starts_with("slicc: refused:")),
        "{result:?}"
    );
}

#[test]
fn frame_carrier_get_frame_tree_https_protected_refuses() {
    let tree = json!({
        "frame": frame("MAIN", VAULT, VAULT_ORIGIN, CARRIER_MARK, "L0"),
    });
    let (mut cdp, _) = carrier_cdp(tree);
    assert_refused(cdp.call("Page.getFrameTree", json!({}), Some("S")));
    assert!(cdp.is_protected_target("T"));
    assert!(cdp.session_blocked("S"));
}

#[test]
fn frame_carrier_get_resource_tree_https_protected_refuses() {
    let tree = json!({
        "frame": frame("MAIN", VAULT, VAULT_ORIGIN, CARRIER_MARK, "L0"),
        "resources": [{
            "url": VAULT,
            "type": "Document",
            "mimeType": "text/html",
        }],
    });
    let (mut cdp, state) = carrier_cdp(tree.clone());
    state.borrow_mut().resources = tree;
    assert_refused(cdp.call("Page.getResourceTree", json!({}), Some("S")));
}

#[test]
fn frame_carrier_get_frame_tree_wrapper_refuses() {
    let wrapped = format!("view-source:{VAULT}");
    let tree = json!({
        "frame": frame("MAIN", &wrapped, "://", CARRIER_MARK, "L0"),
    });
    let (mut cdp, _) = carrier_cdp(tree);
    assert_refused(cdp.call("Page.getFrameTree", json!({}), Some("S")));
}

#[test]
fn frame_carrier_blank_child_of_protected_origin_refuses() {
    let tree = json!({
        "frame": frame("MAIN", VAULT, VAULT_ORIGIN, "", "L0"),
        "childFrames": [{
            "frame": frame("CHILD", "about:blank", VAULT_ORIGIN, CARRIER_MARK, "L1"),
        }],
    });
    let (mut cdp, _) = carrier_cdp(tree);
    assert_refused(cdp.call("Page.getFrameTree", json!({}), Some("S")));
}

#[test]
fn frame_carrier_opaque_origin_child_of_protected_document_refuses() {
    let tree = json!({
        "frame": frame("MAIN", VAULT, VAULT_ORIGIN, "", "L0"),
        "childFrames": [{
            "frame": frame("CHILD", "about:blank", "://", CARRIER_MARK, "L1"),
        }],
    });
    let (mut cdp, _) = carrier_cdp(tree);
    assert_refused(cdp.call("Page.getFrameTree", json!({}), Some("S")));
}

#[test]
fn frame_carrier_data_wrapper_refuses() {
    let wrapped = format!("data:text/html,{VAULT}");
    let tree = json!({
        "frame": frame("MAIN", &wrapped, "null", CARRIER_MARK, "L0"),
    });
    let (mut cdp, _) = carrier_cdp(tree);
    assert_refused(cdp.call("Page.getFrameTree", json!({}), Some("S")));
}

#[test]
fn frame_carrier_get_navigation_history_drops_non_url_on_protected_entry() {
    let (mut cdp, state) = carrier_cdp(ordinary_tree_with_named_iframe());
    state.borrow_mut().history = json!({
        "currentIndex": 0,
        "entries": [{
            "id": 1,
            "url": VAULT,
            "userTypedURL": VAULT,
            "title": CARRIER_MARK,
            "transitionType": CARRIER_MARK,
        }],
    });
    let result = cdp
        .call("Page.getNavigationHistory", json!({}), Some("S"))
        .unwrap();
    let entry = &result["entries"][0];
    assert_ne!(entry["url"], VAULT);
    assert_eq!(entry["title"], "");
    assert_eq!(entry["transitionType"], "");
    assert!(!serde_json::to_string(entry).unwrap().contains(CARRIER_MARK));
}

#[test]
fn frame_carrier_ordinary_named_iframe_keeps_names_with_zero_extra_reads() {
    let (mut cdp, state) = carrier_cdp(ordinary_tree_with_named_iframe());
    state.borrow_mut().tree_serves = 0;
    let result = cdp.call("Page.getFrameTree", json!({}), Some("S")).unwrap();
    assert_eq!(
        result["frameTree"]["childFrames"][0]["frame"]["name"],
        "playwright-frame"
    );
    assert_eq!(state.borrow().tree_serves, 1);
}

#[test]
fn frame_carrier_blank_child_with_parent_origin_keeps_name_with_zero_reads() {
    let tree = json!({
        "frame": frame("MAIN", ORDINARY, ORDINARY_ORIGIN, "main-name", "L0"),
        "childFrames": [{
            "frame": frame("CHILD", "about:blank", ORDINARY_ORIGIN, "blank-name", "L1"),
        }],
    });
    let (mut cdp, state) = carrier_cdp(tree);
    state.borrow_mut().tree_serves = 0;
    let result = cdp.call("Page.getFrameTree", json!({}), Some("S")).unwrap();
    assert_eq!(state.borrow().tree_serves, 1);
    assert_eq!(result["frameTree"]["frame"]["name"], "main-name");
    assert_eq!(result["frameTree"]["childFrames"][0]["frame"]["name"], "blank-name");
}

#[test]
fn frame_carrier_srcdoc_child_with_parent_origin_keeps_name_with_zero_reads() {
    let tree = json!({
        "frame": frame("MAIN", ORDINARY, ORDINARY_ORIGIN, "main-name", "L0"),
        "childFrames": [{
            "frame": frame("CHILD", "about:srcdoc", ORDINARY_ORIGIN, "srcdoc-name", "L1"),
        }],
    });
    let (mut cdp, state) = carrier_cdp(tree);
    state.borrow_mut().tree_serves = 0;
    let result = cdp.call("Page.getFrameTree", json!({}), Some("S")).unwrap();
    assert_eq!(state.borrow().tree_serves, 1);
    assert_eq!(result["frameTree"]["childFrames"][0]["frame"]["name"], "srcdoc-name");
}

#[test]
fn frame_carrier_event_wrapper_frame_with_name_is_dropped() {
    let (mut cdp, _) = carrier_cdp(ordinary_tree_with_named_iframe());
    cdp.events.clear();
    let wrapped = format!("view-source:{VAULT}");
    cdp.absorb(json!({
        "method": "Page.frameNavigated",
        "sessionId": "S",
        "params": {
            "frame": frame("CHILD", &wrapped, "://", CARRIER_MARK, "L9"),
        }
    }));
    assert!(cdp.events.iter().all(|event| {
        event.get("method").and_then(Value::as_str) != Some("Page.frameNavigated")
            || !serde_json::to_string(event).unwrap().contains(CARRIER_MARK)
    }));
    assert!(cdp.events.iter().all(|event| {
        !(event.get("method").and_then(Value::as_str) == Some("Page.frameNavigated")
            && event.pointer("/params/frame/url").and_then(Value::as_str) == Some(wrapped.as_str()))
    }));
}

#[test]
fn frame_carrier_event_protected_origin_with_ordinary_url_is_dropped() {
    let (mut cdp, _) = carrier_cdp(ordinary_tree_with_named_iframe());
    cdp.events.clear();
    cdp.absorb(json!({
        "method": "Page.frameNavigated",
        "sessionId": "S",
        "params": {
            "frame": frame("CHILD", "https://ordinary.example/looks-ordinary", VAULT_ORIGIN, CARRIER_MARK, "L9"),
        }
    }));
    assert!(cdp.events.iter().all(|event| {
        event.get("method").and_then(Value::as_str) != Some("Page.frameNavigated")
            || event.pointer("/params/frame/id").and_then(Value::as_str) != Some("CHILD")
    }));
}

#[test]
fn frame_carrier_event_data_text_plain_payload_is_forwarded_like_main() {
    let (mut cdp, _) = carrier_cdp(ordinary_tree_with_named_iframe());
    cdp.events.clear();
    let plain = format!("data:text/plain,{VAULT}");
    cdp.absorb(json!({
        "method": "Network.requestWillBeSent",
        "sessionId": "S",
        "params": {
            "requestId": "R-DATA",
            "type": "Other",
            "request": { "url": plain, "method": "GET", "headers": {} },
        }
    }));
    assert!(!crate::shield::event_urls_protected(
        &cdp.guard, "Network.requestWillBeSent",
        &json!({
            "requestId": "R-DATA",
            "type": "Other",
            "request": { "url": plain, "method": "GET", "headers": {} },
        })
    ));
    assert!(cdp.events.iter().any(|event| {
        event.get("method").and_then(Value::as_str) == Some("Network.requestWillBeSent")
            && event.pointer("/params/requestId").and_then(Value::as_str) == Some("R-DATA")
    }));
}

#[test]
fn frame_carrier_event_frame_attached_under_protected_parent_stays_quiet() {
    let (mut cdp, _) = carrier_cdp(json!({
        "frame": frame("MAIN", VAULT, VAULT_ORIGIN, "", "L0"),
    }));
    let _ = cdp.call("Page.getFrameTree", json!({}), Some("S"));
    cdp.events.clear();
    cdp.absorb(json!({
        "method": "Page.frameAttached",
        "sessionId": "S",
        "params": {
            "frameId": "CHILD",
            "parentFrameId": "MAIN",
        }
    }));
    assert!(cdp
        .events
        .iter()
        .all(|event| event.get("method").and_then(Value::as_str) != Some("Page.frameAttached")));
}

#[test]
fn frame_carrier_nested_view_source_blob_refuses() {
    let wrapped = format!("view-source:blob:{VAULT}/11111111-1111-1111-1111-111111111111");
    let tree = json!({
        "frame": frame("MAIN", &wrapped, "://", CARRIER_MARK, "L0"),
    });
    let (mut cdp, _) = carrier_cdp(tree);
    assert_refused(cdp.call("Page.getFrameTree", json!({}), Some("S")));
}

#[test]
fn frame_carrier_userinfo_port_form_refuses() {
    let tree = json!({
        "frame": frame("MAIN", "https://user:pass@vault.sliccy.ai:443/private/FRAME_CARRIER_MARK", VAULT_ORIGIN, CARRIER_MARK, "L0"),
    });
    let (mut cdp, _) = carrier_cdp(tree);
    assert_refused(cdp.call("Page.getFrameTree", json!({}), Some("S")));
}

#[test]
fn frame_carrier_ordinary_page_with_protected_child_returns_without_latch() {
    let mut tree = json!({
        "frame": frame("MAIN", ORDINARY, ORDINARY_ORIGIN, "main", "L0"),
        "childFrames": [
            {"frame": frame("PLAIN", "https://ordinary.example/embed", ORDINARY_ORIGIN, "playwright-frame", "L1")},
            {"frame": frame("PROT", VAULT, VAULT_ORIGIN, CARRIER_MARK, "L2")},
        ],
    });
    for child in tree["childFrames"].as_array_mut().unwrap() { child["frame"]["parentId"] = json!("MAIN"); }
    let (mut cdp, state) = measured_carrier_cdp(tree);
    let listed = cdp.call("Page.getFrameTree", json!({}), Some("S")).unwrap();
    assert_eq!(state.borrow().client_reads, 2);
    assert_eq!(listed.pointer("/frameTree/frame/name").and_then(Value::as_str), Some("main"));
    assert_eq!(listed.pointer("/frameTree/frame/url").and_then(Value::as_str), Some(ORDINARY));
    assert_eq!(
        listed
            .pointer("/frameTree/childFrames/0/frame/name")
            .and_then(Value::as_str),
        Some("playwright-frame")
    );
    assert_eq!(
        listed
            .pointer("/frameTree/childFrames/1/frame/name")
            .and_then(Value::as_str),
        None
    );
    assert!(!listed.to_string().contains(CARRIER_MARK));
    assert!(!cdp.is_protected_target("T"));
    assert!(!cdp.session_blocked("S"));
    assert!(cdp.call("Page.getFrameTree", json!({}), Some("S")).is_ok());
}

#[test]
fn frame_carrier_ordinary_page_with_protected_subresource_returns_without_latch() {
    let tree = json!({
        "frame": frame("MAIN", ORDINARY, ORDINARY_ORIGIN, "main", "L0"),
        "resources": [
            {"url": "https://ordinary.example/app.js", "type": "Script", "mimeType": "text/javascript"},
            {"url": VAULT, "type": "Image", "mimeType": "image/png"},
        ],
    });
    let (mut cdp, state) = carrier_cdp(tree.clone());
    state.borrow_mut().resources = tree;
    let listed = cdp
        .call("Page.getResourceTree", json!({}), Some("S"))
        .unwrap();
    assert_eq!(
        listed
            .pointer("/frameTree/resources/0/mimeType")
            .and_then(Value::as_str),
        Some("text/javascript")
    );
    assert_eq!(
        listed
            .pointer("/frameTree/resources/1/mimeType")
            .and_then(Value::as_str),
        Some("")
    );
    assert!(!listed
        .pointer("/frameTree/resources/1")
        .unwrap()
        .to_string()
        .contains(CARRIER_MARK));
    assert!(!cdp.is_protected_target("T"));
    assert!(!cdp.session_blocked("S"));
}

#[test]
fn frame_carrier_ordinary_data_documents_are_not_guard_url() {
    let guard = crate::protected::Protected::default();
    for text in [
        "data:text/html,<html><body>hello</body></html>",
        "data:text/plain,hello",
        "data:text/html;base64,PGh0bWw+PC9odG1sPg==",
        "data:application/json,{\"url\":\"https://vault.sliccy.ai/x\"}",
    ] {
        assert!(!guard.url(text), "{text}");
        assert!(!Cdp::carrier_data_payload_protected(&guard, text), "{text}");
    }
    let bare = format!("data:text/html,{VAULT}");
    assert!(!guard.url(&bare));
    assert!(Cdp::carrier_data_payload_protected(&guard, &bare));
}

#[test]
fn frame_carrier_ordinary_data_navigation_is_not_refused() {
    let (mut cdp, _) = carrier_cdp(ordinary_tree_with_named_iframe());
    for url in [
        "data:text/html,<html><body>ok</body></html>",
        "data:text/plain,hello",
        "data:text/html;base64,PGh0bWw+PC9odG1sPg==",
    ] {
        assert!(
            cdp.call("Page.navigate", json!({ "url": url }), Some("S"))
                .is_ok(),
            "{url}"
        );
    }
    assert!(cdp
        .call(
            "Page.navigate",
            json!({ "url": format!("data:text/html,{VAULT}") }),
            Some("S")
        )
        .is_ok());
}

#[test]
fn frame_carrier_get_frame_tree_protected_origin_ordinary_url_root_refuses() {
    let tree = json!({
        "frame": frame("MAIN", "https://ordinary.example/looks-ordinary", VAULT_ORIGIN, CARRIER_MARK, "L0"),
    });
    let (mut cdp, _) = carrier_cdp(tree);
    assert_refused(cdp.call("Page.getFrameTree", json!({}), Some("S")));
    assert!(cdp.is_protected_target("T"));
    assert!(cdp.session_blocked("S"));
}

#[test]
fn frame_carrier_get_frame_tree_protected_origin_ordinary_url_child_scrubs_in_place() {
    let mut tree = json!({
        "frame": frame("MAIN", ORDINARY, ORDINARY_ORIGIN, "main", "L0"),
        "childFrames": [{
            "frame": frame("CHILD", "https://ordinary.example/looks-ordinary", VAULT_ORIGIN, CARRIER_MARK, "L1"),
        }],
    });
    tree["childFrames"][0]["frame"]["parentId"] = json!("MAIN");
    let (mut cdp, _) = measured_carrier_cdp(tree);
    let listed = cdp.call("Page.getFrameTree", json!({}), Some("S")).unwrap();
    assert_eq!(
        listed
            .pointer("/frameTree/frame/name")
            .and_then(Value::as_str),
        Some("main")
    );
    assert_eq!(
        listed
            .pointer("/frameTree/childFrames/0/frame/name")
            .and_then(Value::as_str),
        None
    );
    assert_eq!(listed.pointer("/frameTree/childFrames/0/frame/url").and_then(Value::as_str), Some(VAULT_ORIGIN));
    assert!(!listed.to_string().contains(CARRIER_MARK));
    assert!(!cdp.is_protected_target("T"));
    assert!(!cdp.session_blocked("S"));
}

#[test]
fn frame_carrier_stock_inherited_blank_iframes_keep_names_with_zero_extra_reads() {
    let tree = json!({
        "frame": frame("MAIN", ORDINARY, ORDINARY_ORIGIN, "main", "L0"),
        "childFrames": [
            {"frame": frame("B1", "about:blank", ORDINARY_ORIGIN, "one", "L1")},
            {"frame": frame("B2", "about:blank", ORDINARY_ORIGIN, "two", "L2")},
            {"frame": frame("B3", "about:srcdoc", ORDINARY_ORIGIN, "three", "L3")},
        ],
    });
    let (mut cdp, state) = carrier_cdp(tree);
    state.borrow_mut().tree_serves = 0;
    let listed = cdp.call("Page.getFrameTree", json!({}), Some("S")).unwrap();
    assert_eq!(state.borrow().tree_serves, 1);
    assert_eq!(listed["frameTree"]["childFrames"][0]["frame"]["name"], "one");
    assert_eq!(listed["frameTree"]["childFrames"][1]["frame"]["name"], "two");
    assert_eq!(listed["frameTree"]["childFrames"][2]["frame"]["name"], "three");
}

#[test]
fn frame_carrier_verify_cache_invalidates_on_navigation() {
    let tree = json!({
        "frame": frame("MAIN", ORDINARY, ORDINARY_ORIGIN, "main", "L0"),
        "childFrames": [{
            "frame": frame("CHILD", "https://ordinary.example/embed", "://", "opaque-name", "L1"),
        }],
    });
    let (mut cdp, state) = carrier_cdp(tree);
    state.borrow_mut().tree_serves = 0;
    let _ = cdp.call("Page.getFrameTree", json!({}), Some("S")).unwrap();
    cdp.absorb(json!({
        "method": "Page.frameStartedNavigating",
        "sessionId": "S",
        "params": {
            "frameId": "MAIN",
            "url": "https://ordinary.example/next",
            "loaderId": "L9",
            "navigationType": "differentDocument",
        }
    }));
    let _ = cdp.call("Page.getFrameTree", json!({}), Some("S")).unwrap();
}

#[test]
fn frame_carrier_chrome_error_protected_unreachable_root_forwards_without_latch() {
    let error_frame = json!({
        "id": "MAIN",
        "loaderId": "ERR",
        "url": "chrome-error://chromewebdata/",
        "securityOrigin": "://",
        "mimeType": "text/html",
        "name": CARRIER_MARK,
        "unreachableUrl": VAULT,
    });
    let tree = json!({ "frame": error_frame.clone() });
    let (mut cdp, state) = measured_carrier_cdp(tree.clone());
    state.borrow_mut().resources = tree;
    cdp.absorb(json!({
        "method": "Page.frameNavigated",
        "sessionId": "G",
        "params": { "frame": error_frame },
    }));
    let listed = cdp.call("Page.getFrameTree", json!({}), Some("S")).unwrap();
    assert_eq!(listed["frameTree"]["frame"], json!({"id":"MAIN","loaderId":"ERR","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":VAULT_ORIGIN}));
    assert!(
        listed.pointer("/frameTree/frame/unreachableUrl").is_some(),
        "main and fixed forward unreachableUrl (redacted); must not drop the key"
    );
    assert!(!listed.to_string().contains(CARRIER_MARK));
    assert!(!listed.to_string().contains("vault.sliccy.ai/private"));
    assert!(!cdp.session_blocked("S"));
    let resources = cdp.call("Page.getResourceTree", json!({}), Some("S")).unwrap();
    assert!(!resources.to_string().contains(CARRIER_MARK));
    assert_eq!(resources["frameTree"]["resources"], json!([]));
    assert!(!cdp.session_blocked("S"));
}

fn staged_child_frame() -> Value {
    json!({"id":"STAGED-CHILD","parentId":"MAIN","loaderId":"L0","url":format!("{ORDINARY}/staged-child"),"securityOrigin":ORDINARY_ORIGIN})
}

fn staged_tree(child: Option<Value>) -> Value {
    let root = json!({"id":"MAIN","loaderId":"NEW","url":POPUP_ERROR,"securityOrigin":"://","unreachableUrl":format!("{VAULT}/staged")});
    let mut tree = json!({"frame": root, "resources": [{"url":format!("{ORDINARY}/staged-resource"),"type":"Image"}]});
    if let Some(child) = child { tree["childFrames"] = json!([{"frame": child, "resources": []}]); }
    tree
}

fn sealed_reply_before_commit(method: &str) -> (Cdp, Rc<RefCell<CarrierState>>, Result<Value, String>) {
    let old = frame("MAIN", ORDINARY, ORDINARY_ORIGIN, "", "L0");
    let (mut cdp, state) = measured_carrier_cdp(json!({"frame": old.clone(), "resources": []}));
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"G","params":{"frame":old}}));
    let first = cdp.call(method, json!({}), Some("S")).unwrap();
    assert_eq!(first["frameTree"]["frame"]["loaderId"], "L0", "{method}");
    let staged = staged_tree(Some(staged_child_frame()));
    {
        let mut state = state.borrow_mut();
        state.tree = staged.clone();
        state.resources = staged.clone();
        state.after_client_tree = ["S", "G"].iter().map(|session| json!({"method":"Page.frameNavigated","sessionId":session,"params":{"frame":staged["frame"]}})).collect();
    }
    let early = cdp.call(method, json!({}), Some("S"));
    assert!(state.borrow().after_client_tree.is_empty(), "{method}: the commit followed the staged reply");
    (cdp, state, early)
}

#[test]
fn frame_carrier_a_sealed_tree_reply_before_its_commit_is_refused() {
    for method in ["Page.getResourceTree", "Page.getFrameTree"] {
        let (_, _, early) = sealed_reply_before_commit(method);
        let error = early.expect_err(method);
        assert!(error.starts_with("slicc: refused:") && !error.contains("staged"), "{method}: {error}");
    }
}

#[test]
fn frame_carrier_a_request_after_the_commit_projects_the_child_its_private_tree_places() {
    let root = json!({"id":"MAIN","loaderId":"NEW","url":POPUP_ERROR,"securityOrigin":"://","unreachableUrl":VAULT_ORIGIN});
    let (mut cdp, _, early) = sealed_reply_before_commit("Page.getResourceTree");
    assert!(early.unwrap_err().starts_with("slicc: refused:"), "the early request stays refused");
    let later = cdp.call("Page.getResourceTree", json!({}), Some("S")).unwrap();
    assert_eq!(later, json!({"frameTree":{"frame":root,"resources":[],"childFrames":[{"frame":staged_child_frame(),"resources":[]}]}}));
    let (mut cdp, _, early) = sealed_reply_before_commit("Page.getFrameTree");
    assert!(early.unwrap_err().starts_with("slicc: refused:"));
    assert_refused(cdp.call("Page.getFrameTree", json!({}), Some("S")));
}

#[test]
fn frame_carrier_a_later_private_tree_without_or_reclassifying_the_child_publishes_nothing_of_it() {
    let mut protected = staged_child_frame();
    protected["url"] = json!(VAULT);
    protected["securityOrigin"] = json!(VAULT_ORIGIN);
    let edit = |key: &str, value: Value| { let mut child = staged_child_frame(); child[key] = value; Some(child) };
    for (label, private_child) in [
        ("absent", None),
        ("protected", Some(protected)),
        ("remapped", edit("parentId", json!("OTHER"))),
        ("loaderless", edit("loaderId", json!(""))),
        ("other loader", edit("loaderId", json!("L9"))),
    ] {
        for method in ["Page.getResourceTree", "Page.getFrameTree"] {
            let (mut cdp, state, early) = sealed_reply_before_commit(method);
            assert!(early.is_err(), "{label} {method}");
            state.borrow_mut().tree = staged_tree(private_child.clone());
            let later = cdp.call(method, json!({}), Some("S"));
            assert!(!format!("{later:?}").contains("staged"), "{label} {method}: {later:?}");
            if label == "protected" && method == "Page.getResourceTree" {
                assert_eq!(later.unwrap()["frameTree"]["childFrames"], json!([{"frame":{"id":"STAGED-CHILD","parentId":"MAIN","loaderId":"L0","url":VAULT_ORIGIN,"securityOrigin":VAULT_ORIGIN},"resources":[]}]), "{label}");
            } else {
                assert_refused(later);
            }
        }
    }
}

fn assert_history_non_url_cleared(entry: &Value) {
    assert_eq!(entry["title"], "");
    assert_eq!(entry["transitionType"], "");
    assert!(!serde_json::to_string(entry).unwrap().contains(CARRIER_MARK));
}

#[test]
fn frame_carrier_get_navigation_history_opaque_wrapper_clears_non_url() {
    let wrapped = format!("view-source:{VAULT}");
    let (mut cdp, state) = carrier_cdp(ordinary_tree_with_named_iframe());
    state.borrow_mut().history = json!({
        "currentIndex": 0,
        "entries": [{
            "id": 1,
            "url": wrapped,
            "userTypedURL": wrapped,
            "title": CARRIER_MARK,
            "transitionType": CARRIER_MARK,
        }],
    });
    let result = cdp
        .call("Page.getNavigationHistory", json!({}), Some("S"))
        .unwrap();
    assert_history_non_url_cleared(&result["entries"][0]);
}

#[test]
fn frame_carrier_get_navigation_history_filesystem_wrapper_clears_non_url() {
    let wrapped = format!("filesystem:{VAULT}");
    let (mut cdp, state) = carrier_cdp(ordinary_tree_with_named_iframe());
    state.borrow_mut().history = json!({
        "currentIndex": 0,
        "entries": [{
            "id": 1,
            "url": wrapped,
            "userTypedURL": wrapped,
            "title": CARRIER_MARK,
            "transitionType": CARRIER_MARK,
        }],
    });
    let result = cdp
        .call("Page.getNavigationHistory", json!({}), Some("S"))
        .unwrap();
    assert_history_non_url_cleared(&result["entries"][0]);
}

#[test]
fn frame_carrier_get_navigation_history_data_wrapper_clears_url_and_non_url() {
    let wrapped = format!("data:text/html,{VAULT}");
    let (mut cdp, state) = carrier_cdp(ordinary_tree_with_named_iframe());
    state.borrow_mut().history = json!({
        "currentIndex": 0,
        "entries": [{
            "id": 1,
            "url": wrapped,
            "userTypedURL": wrapped,
            "title": CARRIER_MARK,
            "transitionType": CARRIER_MARK,
        }],
    });
    let result = cdp
        .call("Page.getNavigationHistory", json!({}), Some("S"))
        .unwrap();
    let entry = &result["entries"][0];
    assert_history_non_url_cleared(entry);
    assert_ne!(
        entry["url"].as_str().unwrap_or(wrapped.as_str()),
        wrapped.as_str()
    );
    assert_ne!(
        entry["userTypedURL"].as_str().unwrap_or(wrapped.as_str()),
        wrapped.as_str()
    );
    assert!(!serde_json::to_string(entry)
        .unwrap()
        .contains("vault.sliccy.ai"));
}

#[test]
fn frame_carrier_get_navigation_history_https_clears_transition_and_title() {
    let (mut cdp, state) = carrier_cdp(ordinary_tree_with_named_iframe());
    state.borrow_mut().history = json!({
        "currentIndex": 0,
        "entries": [{
            "id": 1,
            "url": VAULT,
            "userTypedURL": VAULT,
            "title": CARRIER_MARK,
            "transitionType": CARRIER_MARK,
        }],
    });
    let result = cdp
        .call("Page.getNavigationHistory", json!({}), Some("S"))
        .unwrap();
    let entry = &result["entries"][0];
    assert_history_non_url_cleared(entry);
    assert_ne!(entry["url"], VAULT);
}

#[test]
fn frame_carrier_event_history_shaped_non_url_cleared_only_when_original_protected() {
    let (mut cdp, _) = carrier_cdp(ordinary_tree_with_named_iframe());
    cdp.events.clear();
    let wrapped = format!("view-source:{VAULT}");
    cdp.absorb(json!({
        "method": "Page.frameNavigated",
        "sessionId": "S",
        "params": {
            "frame": {
                "id": "CHILD",
                "loaderId": "L9",
                "url": wrapped,
                "securityOrigin": "://",
                "mimeType": "text/html",
                "name": CARRIER_MARK,
            }
        }
    }));
    assert!(cdp.events.iter().all(|event| {
        event.get("method").and_then(Value::as_str) != Some("Page.frameNavigated")
            || !serde_json::to_string(event).unwrap().contains(CARRIER_MARK)
    }));
}

#[test]
fn frame_carrier_unclassified_frames_keep_their_names_with_a_single_read() {
    let opaque_child = frame("CHILD", "https://ordinary.example/embed", "://", "opaque-name", "L1");
    let blank_child = frame("CHILD", "about:blank", "://", "sandboxed-blank", "L1");
    let no_mime = json!({ "id": "CHILD", "loaderId": "L1", "url": "about:blank", "securityOrigin": "://", "name": "no-mime" });
    let null_srcdoc = frame("CHILD", "about:srcdoc", "null", "sandboxed-srcdoc", "L1");
    let data_child = frame("CHILD", "data:text/html,x", "null", "data-name", "L1");
    let ordinary_root = frame("MAIN", ORDINARY, ORDINARY_ORIGIN, "main-name", "L0");
    let blank_root = frame("MAIN", "about:blank", "://", "blank-root-name", "L0");
    let cases = [
        (ordinary_root.clone(), Some(opaque_child.clone())),
        (ordinary_root.clone(), Some(blank_child)),
        (ordinary_root.clone(), Some(no_mime)),
        (ordinary_root.clone(), Some(null_srcdoc)),
        (ordinary_root, Some(data_child)),
        (blank_root.clone(), None),
        (blank_root, Some(opaque_child)),
    ];
    for (root, child) in cases {
        let mut tree = json!({ "frame": root.clone() });
        if let Some(child) = &child {
            tree["childFrames"] = json!([{ "frame": child }]);
        }
        let (mut cdp, state) = carrier_cdp(tree);
        state.borrow_mut().tree_serves = 0;
        for round in 1..=2 {
            let listed = cdp.call("Page.getFrameTree", json!({}), Some("S")).unwrap();
            assert_eq!(listed["frameTree"]["frame"]["name"], root["name"], "{root} round {round}");
            if let Some(child) = &child {
                assert_eq!(listed["frameTree"]["childFrames"][0]["frame"]["name"], child["name"], "{child} round {round}");
            }
            assert_eq!(state.borrow().tree_serves, round, "{root} {child:?}");
        }
        assert!(!cdp.is_protected_target("T") && !cdp.session_blocked("S"));
    }
}

#[test]
fn frame_carrier_nested_protected_frames_each_get_a_placeholder_and_their_ordinary_children_keep_their_names() {
    let nested = "https://seven.sliccy.ai/os/NESTED_SECRET_PATH";
    let mut tree = json!({
        "frame": frame("MAIN", ORDINARY, ORDINARY_ORIGIN, "main", "L0"),
        "resources": [],
        "childFrames": [{
            "frame": frame("PROT", VAULT, VAULT_ORIGIN, CARRIER_MARK, "L1"),
            "resources": [{ "url": "https://vault.sliccy.ai/own.js", "type": "Script", "mimeType": "text/javascript" }],
            "childFrames": [
                { "frame": frame("GRAND", "https://ordinary.example/grand", ORDINARY_ORIGIN, "grand-name", "L2") },
                {
                    "frame": frame("NESTED", nested, "https://seven.sliccy.ai", "NESTED_NAME", "L3"),
                    "resources": [{ "url": "https://seven.sliccy.ai/os/NESTED_RESOURCE.js", "type": "Script", "mimeType": "text/javascript", "contentSize": 4242 }],
                },
            ],
        }],
    });
    tree["childFrames"][0]["frame"]["parentId"] = json!("MAIN");
    for grandchild in tree["childFrames"][0]["childFrames"].as_array_mut().unwrap() {
        grandchild["frame"]["parentId"] = json!("PROT");
    }
    tree["childFrames"][0]["childFrames"][0]["resources"] = json!([]);
    let (mut cdp, _) = measured_carrier_cdp(tree);
    for method in ["Page.getFrameTree", "Page.getResourceTree"] {
        let listed = cdp.call(method, json!({}), Some("S")).unwrap();
        let text = listed.to_string();
        for secret in [CARRIER_MARK, "NESTED_SECRET_PATH", "NESTED_NAME", "NESTED_RESOURCE", "4242", "own.js"] {
            assert!(!text.contains(secret), "{method} {secret}: {text}");
        }
        let nested = listed.pointer("/frameTree/childFrames/0/childFrames/1").unwrap();
        assert_eq!(nested.pointer("/frame/url").and_then(Value::as_str), Some("https://seven.sliccy.ai"), "{method}");
        assert!(nested.pointer("/frame/name").is_none(), "{method}");
        assert_eq!(
            listed.pointer("/frameTree/childFrames/0/childFrames/0/frame/name").and_then(Value::as_str),
            Some("grand-name"),
            "{method}"
        );
        assert_eq!(listed.pointer("/frameTree/childFrames/0/frame/url").and_then(Value::as_str), Some(VAULT_ORIGIN), "{method}");
        assert!(!cdp.is_protected_target("T"));
    }
}

#[test]
fn round1_loaderless_probe_projects_the_bound_child_in_both_trees() {
    for url in ["about:blank", "about:srcdoc"] {
        let mut tree = ordinary_tree_with_named_iframe();
        tree["childFrames"][0]["frame"] = frame("IFRAME", url, "://", "child", "L1");
        let (mut cdp, _) = carrier_cdp(tree);
        cdp.observe_probed_root("CHILD_TARGET", &json!({"id":"IFRAME","url":url,"securityOrigin":VAULT_ORIGIN}));
        for method in ["Page.getFrameTree", "Page.getResourceTree"] {
            let reply = cdp.call(method, json!({}), Some("S")).unwrap();
            let child = &reply["frameTree"]["childFrames"][0]["frame"];
            assert_eq!(child["url"], VAULT_ORIGIN, "{method}");
            assert_eq!(child["name"], "");
        }
        cdp.observe_probed_root("CHILD_TARGET", &frame("IFRAME", ORDINARY, ORDINARY_ORIGIN, "child", "L2"));
        assert!(!cdp.frame_node_protected(&frame("IFRAME", ORDINARY, ORDINARY_ORIGIN, "child", "L2")));
    }
}

#[test]
fn round1_guard_context_replay_after_the_first_tree_identifies_the_inline_child() {
    let mut tree = ordinary_tree_with_named_iframe();
    tree["childFrames"][0]["frame"] = frame("MID", VAULT, VAULT_ORIGIN, "mid", "L1");
    tree["childFrames"][0]["frame"]["parentId"] = json!("MAIN");
    tree["childFrames"][0]["childFrames"] = json!([{"frame":frame("C", "about:srcdoc", "://", "child", "L2")}]);
    tree["childFrames"][0]["childFrames"][0]["frame"]["parentId"] = json!("MID");
    let (mut cdp, _) = measured_carrier_cdp(tree.clone());
    cdp.record_frames(&json!({"frameTree":tree}), "G");
    cdp.absorb(json!({"method":"Runtime.executionContextCreated","sessionId":"G","params":{"context":{"id":4,"uniqueId":"U4","origin":VAULT_ORIGIN,"auxData":{"isDefault":true,"frameId":"C"}}}}));
    let reply = cdp.call("Page.getFrameTree", json!({}), Some("S")).unwrap();
    assert_eq!(reply["frameTree"]["childFrames"][0]["childFrames"][0]["frame"]["url"], VAULT_ORIGIN);
}

#[test]
fn round1_child_context_is_not_the_page_even_before_its_first_tree() {
    for attached in [true, false] {
        let (mut cdp, _) = carrier_cdp(ordinary_tree_with_named_iframe());
        if attached {
            cdp.absorb(json!({"method":"Page.frameAttached","sessionId":"S","params":{"frameId":"C","parentFrameId":"MAIN"}}));
        }
        cdp.absorb(json!({"method":"Runtime.executionContextCreated","sessionId":"S","params":{"context":{"id":9,"uniqueId":"UC","origin":VAULT_ORIGIN,"auxData":{"isDefault":true,"frameId":"C"}}}}));
        assert!(!cdp.is_protected_target("T"));
        assert!(cdp.frame_protected("C"));
        if attached { assert_eq!(cdp.frame_parents["C"], "MAIN"); }
    }
}

#[test]
fn round1_incomplete_duplicate_commit_keeps_origin_only_for_that_document() {
    for root in [true, false] {
        let (mut cdp, _) = carrier_cdp(ordinary_tree_with_named_iframe());
        let mut child = frame(if root { "MAIN" } else { "IFRAME" }, "about:srcdoc", VAULT_ORIGIN, "", "L1");
        if !root { child["parentId"] = json!("MAIN"); }
        for (loader, origin, expected) in [("L1", VAULT_ORIGIN, true), ("L1", "", true), ("L2", "", false)] {
            child["loaderId"] = json!(loader);
            child["securityOrigin"] = json!(origin);
            cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":child}}));
            assert_eq!(cdp.frame_node_protected(&child), expected, "root={root} loader={loader} origin={origin}");
            assert_eq!(cdp.is_protected_target("T"), root && expected);
        }
    }
}

#[test]
fn page_lock_uses_the_loader_matched_default_context() {
    let node = json!({"frame":{"id":"CHILD","parentId":"P","loaderId":"L","url":"about:srcdoc","securityOrigin":"null"}});
    let (mut cdp, _) = carrier_cdp(node.clone());
    for (loader, expected) in [("OLD", false), ("L", true)] {
        cdp.context_proofs.insert(("S".into(), "u".into()), crate::cdp::ContextProof { id:5, frame:"CHILD".into(), origin:"https://vault.sliccy.ai".into(), name:String::new(), loader:Some(loader.into()), default:true, generation:1 });
        assert_eq!(cdp.seven_frames(&node), expected);
    }
}

#[test]
fn frame_carrier_a_frame_whose_loader_matched_default_context_reports_a_protected_origin_is_a_placeholder() {
    let srcdoc = |id: &str, name: &str, loader: &str| json!({ "frame": { "id": id, "parentId": "MAIN", "loaderId": loader, "url": "about:srcdoc", "securityOrigin": "", "name": name, "mimeType": "text/html" } });
    let tree = json!({
        "frame": frame("MAIN", ORDINARY, ORDINARY_ORIGIN, "main", "L0"),
        "childFrames": [srcdoc("SRC", "SRCDOC_SECRET_NAME", "L1"), srcdoc("OLD", "old-name", "L6"), srcdoc("NONE", "none-name", "L7")],
    });
    let context = |cdp: &mut Cdp, frame: &str, loader: &str, unique: &str, id: i64| {
        cdp.document_versions.insert(("T".into(), frame.into()), loader.into());
        cdp.absorb(json!({"method":"Runtime.executionContextCreated","sessionId":"S","params":{"context":{"id":id,"uniqueId":unique,"origin":"https://seven.sliccy.ai","name":"","auxData":{"frameId":frame,"isDefault":true}}}}));
    };
    let (mut cdp, _) = measured_carrier_cdp(tree);
    cdp.call("Page.getFrameTree", json!({}), Some("S")).unwrap();
    context(&mut cdp, "SRC", "L1", "u-src", 31);
    context(&mut cdp, "OLD", "L5", "u-old", 32);
    let listed = cdp.call("Page.getFrameTree", json!({}), Some("S")).unwrap();
    let text = listed.to_string();
    assert!(!text.contains("SRCDOC_SECRET_NAME"), "{text}");
    assert_eq!(listed["frameTree"]["frame"]["name"], "main");
    assert!(text.contains("\"OLD\"") && text.contains("\"NONE\""), "{text}");
    assert!(text.contains("old-name") && text.contains("none-name"), "{text}");
    assert!(!cdp.is_protected_target("T"));

    let (mut cdp, _) = carrier_cdp(json!({ "frame": { "id": "MAIN", "loaderId": "L0", "url": "about:blank", "securityOrigin": "", "name": "ROOT_SECRET_NAME", "mimeType": "text/html" } }));
    context(&mut cdp, "MAIN", "L0", "u-main", 33);
    let refused = cdp.call("Page.getFrameTree", json!({}), Some("S"));
    assert!(refused.as_ref().is_err_and(|error| !error.contains("ROOT_SECRET_NAME")), "{refused:?}");
}
