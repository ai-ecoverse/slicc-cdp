struct SwapRow {
    reported: &'static str,
    frame: Value,
    request: Option<&'static str>,
    retry: &'static str,
}

#[derive(Default)]
struct SwapScript {
    first_frame: Option<Value>,
    first_moves: Option<Vec<Value>>,
    retry_events: Vec<Value>,
    detach_events: Vec<Value>,
}

struct SwapBrowser {
    row: SwapRow,
    script: SwapScript,
    swap_during: &'static str,
    attaches: usize,
    swapped: bool,
    guard: Option<String>,
    client: Option<String>,
    notice: Option<String>,
    notice_reads: usize,
    child_sessions: Vec<String>,
    sent: Vec<Value>,
}

struct SwapWire {
    browser: Rc<RefCell<SwapBrowser>>,
    inbox: VecDeque<String>,
}

const SWAP_PAGE: &str = "https://ordinary.test/framed";
const SWAP_FAILED: &str = "http://nonexistent.invalid/";

fn swap_page_info() -> Value {
    json!({ "targetId": "T", "type": "page", "url": SWAP_PAGE, "title": "", "attached": true, "browserContextId": "CTX" })
}

fn swap_child_info(url: &str, attached: bool) -> Value {
    json!({ "targetId": "C", "type": "iframe", "parentId": "T", "parentFrameId": "T", "url": url, "title": url, "attached": attached, "browserContextId": "CTX" })
}

fn swap_error_frame(unreachable: &str) -> Value {
    json!({ "id": "C", "parentId": "T", "loaderId": "LE", "url": "chrome-error://chromewebdata/", "securityOrigin": "://", "unreachableUrl": unreachable })
}

fn swap_detached(browser: &SwapBrowser) -> Vec<Value> {
    [browser.guard.clone(), browser.client.clone()].into_iter().flatten()
        .map(|session| json!({ "method": "Page.frameDetached", "sessionId": session, "params": { "frameId": "C", "reason": "swap" } })).collect()
}

fn swap_events(browser: &mut SwapBrowser) -> Vec<Value> {
    browser.swapped = true;
    let mut events = vec![json!({ "method": "Target.targetInfoChanged", "params": { "targetInfo": swap_child_info(browser.row.reported, true) } })];
    events.extend(browser.script.first_moves.clone().unwrap_or_else(|| swap_detached(browser)));
    events
}

impl Transport for SwapWire {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(text).unwrap();
        let shared = self.browser.clone();
        let mut browser = shared.borrow_mut();
        browser.sent.push(call.clone());
        let method = call["method"].as_str().unwrap();
        let session = call["sessionId"].as_str().unwrap_or("").to_string();
        let child = browser.child_sessions.contains(&session);
        let reported = if browser.swapped { browser.row.reported } else { "" };
        let mut before = Vec::new();
        let result = match method {
            "Target.attachToTarget" => {
                browser.attaches += 1;
                let id = format!("S{}", browser.attaches);
                if call["params"]["targetId"] == "C" {
                    browser.child_sessions.push(id.clone());
                    if browser.notice.is_none() {
                        browser.notice = Some(id.clone());
                        if browser.swap_during == "attach" { before = swap_events(&mut browser); }
                    }
                }
                json!({ "sessionId": id })
            }
            "Target.getTargetInfo" if call["params"]["targetId"] == "C" => json!({ "targetInfo": swap_child_info(reported, false) }),
            "Target.getTargetInfo" => json!({ "targetInfo": swap_page_info() }),
            "Target.getTargets" => json!({ "targetInfos": [swap_page_info(), swap_child_info(reported, false)] }),
            "Page.getFrameTree" if child => {
                let notice = browser.notice.as_deref() == Some(session.as_str());
                if notice {
                    browser.notice_reads += 1;
                    if browser.notice_reads == 1 && browser.swap_during == "read" { before = swap_events(&mut browser); }
                    if browser.notice_reads == 2 && browser.row.retry == "error" {
                        self.inbox.push_back(json!({ "id": call["id"], "sessionId": session, "error": { "code": -32000, "message": "No frame" } }).to_string());
                        return Ok(());
                    }
                    if browser.notice_reads == 2 {
                        before = browser.script.retry_events.clone();
                        if browser.row.retry == "swap" { before.extend(swap_detached(&browser)); }
                    }
                }
                let first = browser.script.first_frame.as_ref().filter(|_| notice && browser.notice_reads == 1);
                json!({ "frameTree": { "frame": first.unwrap_or(&browser.row.frame) } })
            }
            "Page.getFrameTree" => json!({ "frameTree": { "frame": { "id": "T", "loaderId": "L0", "url": SWAP_PAGE, "securityOrigin": "https://ordinary.test" } } }),
            "Runtime.enable" if !child => {
                before.push(json!({ "method": "Runtime.executionContextCreated", "sessionId": session, "params": { "context": {
                    "id": 1, "uniqueId": "context:L0", "origin": "https://ordinary.test", "name": "", "auxData": { "frameId": "T", "isDefault": true } } } }));
                json!({})
            }
            "Runtime.evaluate" => json!({ "result": { "type": "boolean", "value": true } }),
            "DOM.getDocument" => json!({ "root": { "nodeId": 1, "backendNodeId": 1, "nodeName": "#document" } }),
            "Target.detachFromTarget" => {
                let gone = call["params"]["sessionId"].clone();
                if gone.as_str() == browser.notice.as_deref() {
                    self.inbox.extend(browser.script.detach_events.iter().map(Value::to_string));
                }
                let target = if browser.child_sessions.iter().any(|s| *s == gone) { "C" } else { "T" };
                self.inbox.push_back(json!({ "id": call["id"], "result": {} }).to_string());
                self.inbox.push_back(json!({ "method": "Target.detachedFromTarget", "params": { "sessionId": gone, "targetId": target } }).to_string());
                return Ok(());
            }
            _ => json!({}),
        };
        for event in before { self.inbox.push_back(event.to_string()); }
        self.inbox.push_back(json!({ "id": call["id"], "sessionId": call["sessionId"], "result": result }).to_string());
        Ok(())
    }

    fn recv_text(&mut self, _: Instant) -> Result<Option<String>, String> {
        Ok(self.inbox.pop_front())
    }
}

fn swapped_child(row: SwapRow, swap_during: &'static str) -> (Cdp, String, Rc<RefCell<SwapBrowser>>) {
    scripted_child(row, swap_during, |_| SwapScript::default())
}

fn scripted_child(row: SwapRow, swap_during: &'static str, script: impl FnOnce(&str) -> SwapScript) -> (Cdp, String, Rc<RefCell<SwapBrowser>>) {
    let request = row.request;
    let browser = Rc::new(RefCell::new(SwapBrowser {
        row, swap_during, script: SwapScript::default(), attaches: 0, swapped: false, guard: None, client: None, notice: None, notice_reads: 0, child_sessions: Vec::new(), sent: Vec::new(),
    }));
    let mut cdp = Cdp::from_transport(Box::new(SwapWire { browser: browser.clone(), inbox: VecDeque::new() }));
    let session = super::attach(&mut cdp, "T").unwrap();
    let guard = cdp.guards.get("T").cloned().expect("guard session");
    {
        let mut browser = browser.borrow_mut();
        browser.script = script(&guard);
        browser.guard = Some(guard.clone());
        browser.client = Some(session.clone());
    }
    let peers = [guard, session.clone()];
    for peer in &peers {
        cdp.absorb(json!({ "method": "Page.frameAttached", "sessionId": peer, "params": { "frameId": "C", "parentFrameId": "T" } }));
    }
    if let Some(url) = request {
        for peer in &peers {
            cdp.absorb(json!({ "method": "Network.requestWillBeSent", "sessionId": peer, "params": { "requestId": "LE", "loaderId": "LE", "frameId": "C", "type": "Document", "documentURL": url, "request": { "url": url, "method": "GET", "headers": {} } } }));
        }
        for peer in &peers {
            cdp.absorb(json!({ "method": "Network.loadingFailed", "sessionId": peer, "params": { "requestId": "LE", "type": "Document", "errorText": "net::ERR_NAME_NOT_RESOLVED", "canceled": false } }));
        }
    }
    cdp.absorb(json!({ "method": "Target.targetCreated", "params": { "targetInfo": swap_child_info("", false) } }));
    assert!(browser.borrow().swapped, "the swap did not reach the guard");
    (cdp, session, browser)
}

fn swap_read(cdp: &mut Cdp, session: &str) -> (Result<Value, String>, Result<Value, String>) {
    let read = cdp.call("Runtime.evaluate", json!({ "expression": "Boolean(document.body)", "returnByValue": true }), Some(session));
    let snapshot = cdp.call("DOM.getDocument", json!({ "depth": 1 }), Some(session));
    (read, snapshot)
}

fn swap_forwarded(browser: &Rc<RefCell<SwapBrowser>>, session: &str) -> Vec<String> {
    browser.borrow().sent.iter().filter(|call| call["sessionId"] == session && matches!(call["method"].as_str(), Some("Runtime.evaluate" | "DOM.getDocument")))
        .map(|call| call["method"].as_str().unwrap().to_string()).collect()
}

fn ordinary_swap_row() -> SwapRow {
    SwapRow { reported: SWAP_FAILED, frame: swap_error_frame(SWAP_FAILED), request: Some(SWAP_FAILED), retry: "ok" }
}

fn failed_swap_read(mut cdp: Cdp, session: String, browser: Rc<RefCell<SwapBrowser>>, reads: usize, name: &str) {
    assert_eq!(browser.borrow().notice_reads, reads, "{name}: private tree reads");
    assert!(cdp.failed_origin_reads.contains("C"), "{name}: lost failed origin read");
    let (read, snapshot) = swap_read(&mut cdp, &session);
    let refusal = "slicc: refused: target is on seven's origin\n";
    assert_eq!(read.unwrap_err(), refusal, "{name}");
    assert_eq!(snapshot.unwrap_err(), refusal, "{name}");
    assert!(swap_forwarded(&browser, &session).is_empty(), "{name}");
}

#[test]
fn c8_iframe_error_detach_keeps_a_newer_child_seal() {
    let (cdp, session, browser) = scripted_child(ordinary_swap_row(), "read", |guard| {
        let mut frame = swap_error_frame("https://seven.sliccy.ai/missing");
        frame["loaderId"] = json!("L2");
        SwapScript { detach_events: vec![json!({ "method": "Page.frameNavigated", "sessionId": guard, "params": { "frame": frame } })], ..Default::default() }
    });
    assert_eq!(cdp.sealed_children.get("C").map(String::as_str), Some("https://seven.sliccy.ai"));
    failed_swap_read(cdp, session, browser, 2, "new seal");
}

#[test]
fn c8_iframe_error_only_a_swap_of_the_read_child_starts_a_retry() {
    for name in ["attach", "remove", "navigation", "same document", "missing id", "non-string id", "other child", "swap then remove"] {
        let (cdp, session, browser) = scripted_child(ordinary_swap_row(), "read", |guard| {
            let mut frame = swap_error_frame(SWAP_FAILED);
            let event = |method: &str, params: Value| json!({ "method": method, "sessionId": guard, "params": params });
            let moves = match name {
                "attach" => vec![event("Page.frameAttached", json!({ "frameId": "C", "parentFrameId": "T" }))],
                "remove" => vec![event("Page.frameDetached", json!({ "frameId": "C", "reason": "remove" }))],
                "navigation" => vec![event("Page.frameNavigated", json!({ "frame": frame }))],
                "same document" => vec![event("Page.navigatedWithinDocument", json!({ "frameId": "C", "url": SWAP_FAILED }))],
                "missing id" => { frame.as_object_mut().unwrap().remove("id"); vec![] },
                "non-string id" => { frame["id"] = json!(1); vec![] },
                "other child" => { frame["id"] = json!("SIBLING"); vec![event("Page.frameDetached", json!({ "frameId": "SIBLING", "reason": "swap" }))] },
                _ => vec![event("Page.frameDetached", json!({ "frameId": "C", "reason": "swap" })), event("Page.frameDetached", json!({ "frameId": "C", "reason": "remove" }))],
            };
            SwapScript { first_moves: Some(moves), first_frame: Some(frame), ..Default::default() }
        });
        failed_swap_read(cdp, session, browser, 1, name);
    }
}

#[test]
fn c8_iframe_error_retry_requires_the_same_child() {
    let mut row = ordinary_swap_row();
    row.frame["id"] = json!("SIBLING");
    let (cdp, session, browser) = scripted_child(row, "read", |_| SwapScript { first_frame: Some(swap_error_frame(SWAP_FAILED)), ..Default::default() });
    failed_swap_read(cdp, session, browser, 2, "other retry frame");
}

#[test]
fn c8_iframe_error_matching_inherited_destinations_keep_the_failed_read() {
    for url in ["about:blank", "ABOUT:blank#doc", "about:srcdoc?x"] {
        let row = SwapRow { reported: url, frame: swap_error_frame(url), request: None, retry: "ok" };
        let (cdp, session, browser) = swapped_child(row, "read");
        failed_swap_read(cdp, session, browser, 2, url);
    }
}

#[test]
fn c8_iframe_error_retry_pins_the_target_revision_until_detach_finishes() {
    for when in ["retry", "detach", "new url during detach"] {
        let (cdp, session, browser) = scripted_child(ordinary_swap_row(), "read", |_| {
            let mut info = swap_child_info(if when == "new url during detach" { "https://other.test/" } else { SWAP_FAILED }, true);
            info["title"] = json!("updated");
            let events = vec![json!({ "method": "Target.targetInfoChanged", "params": { "targetInfo": info } })];
            if when == "retry" { SwapScript { retry_events: events, ..Default::default() } } else { SwapScript { detach_events: events, ..Default::default() } }
        });
        failed_swap_read(cdp, session, browser, 2, when);
    }
}

#[test]
fn c8_iframe_error_a_swap_during_the_child_origin_read_keeps_the_ordinary_parent_readable() {
    for swap_during in ["attach", "read"] {
        let (mut cdp, session, browser) = swapped_child(ordinary_swap_row(), swap_during);
        assert!(!cdp.failed_origin_reads.contains("C"), "{swap_during}");
        let info = cdp.targets.get("C").cloned().unwrap();
        assert!(!cdp.info_protected(&info), "{swap_during}");
        let (read, snapshot) = swap_read(&mut cdp, &session);
        assert_eq!(read.unwrap()["result"]["value"], true, "{swap_during}");
        assert_eq!(snapshot.unwrap()["root"]["nodeName"], "#document", "{swap_during}");
        assert_eq!(swap_forwarded(&browser, &session), ["Runtime.evaluate", "DOM.getDocument"], "{swap_during}");
        let reads = browser.borrow().notice_reads;
        assert_eq!(reads, if swap_during == "read" { 2 } else { 1 }, "{swap_during}");
    }
}

#[test]
fn c8_iframe_error_a_swap_during_the_child_origin_read_keeps_protected_sealed_and_unread_children_refused() {
    let seven = "https://seven.sliccy.ai/missing";
    let rows = [
        ("protected failed url", SwapRow { reported: seven, frame: swap_error_frame(seven), request: Some(seven), retry: "ok" }),
        ("protected document", SwapRow { reported: "https://seven.sliccy.ai/", frame: json!({ "id": "C", "parentId": "T", "loaderId": "LS", "url": "https://seven.sliccy.ai/", "securityOrigin": "https://seven.sliccy.ai" }), request: None, retry: "ok" }),
        ("inherited protected origin", SwapRow { reported: "about:blank", frame: json!({ "id": "C", "parentId": "T", "loaderId": "LB", "url": "about:blank", "securityOrigin": "https://seven.sliccy.ai" }), request: None, retry: "ok" }),
        ("unknown failed url", SwapRow { reported: SWAP_FAILED, frame: swap_error_frame(""), request: Some(SWAP_FAILED), retry: "ok" }),
        ("another failed url", SwapRow { reported: SWAP_FAILED, frame: swap_error_frame("http://other.invalid/"), request: Some(SWAP_FAILED), retry: "ok" }),
        ("unplaced origin", SwapRow { reported: "https://ordinary.test/odd", frame: json!({ "id": "C", "parentId": "T", "loaderId": "LO", "url": "https://ordinary.test/odd", "securityOrigin": "://" }), request: None, retry: "ok" }),
        ("unread retry", SwapRow { retry: "error", ..ordinary_swap_row() }),
        ("moved again", SwapRow { retry: "swap", ..ordinary_swap_row() }),
    ];
    for (name, row) in rows {
        let (mut cdp, session, browser) = swapped_child(row, "read");
        let (read, snapshot) = swap_read(&mut cdp, &session);
        assert_eq!(read.unwrap_err(), cdp.refusal(), "{name}");
        assert_eq!(snapshot.unwrap_err(), cdp.refusal(), "{name}");
        assert!(swap_forwarded(&browser, &session).is_empty(), "{name}");
    }
}
