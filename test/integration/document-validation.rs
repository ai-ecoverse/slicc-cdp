use cdp_client::cdp::{Cdp, Transport};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::time::Instant;

struct Backend {
    worker: Option<Value>,
    tree: Value,
    next_tree: Option<Value>,
    navigation_tree: Option<Value>,
    navigation_reply: Option<Value>,
    owner_tree: Option<Value>,
    history: Option<Value>,
    deadlines: Vec<std::time::Duration>,
    block_tree: bool,
    contexts: bool,
    clear_after_enable: bool,
    pending_context_clear: Option<String>,
    context_origin: Option<Value>,
    next_worker_url: Option<String>,
    navigation_event: bool,
    block_during_execution: bool,
    execution_error: Option<&'static str>,
    attach_event: Option<Value>,
    event_loader: String,
    event_session: Option<String>,
    tree_swap: Option<(usize, Value)>,
    sessions: BTreeMap<String, String>,
    calls: Vec<Value>,
    inbox: VecDeque<String>,
}

fn tree(loader: &str) -> Value {
    json!({"frameTree":{"frame":{"id":"F","loaderId":loader,"url":"https://ordinary.example/","securityOrigin":"https://ordinary.example"}}})
}

struct Fake(Rc<RefCell<Backend>>);

impl Transport for Fake {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(text).unwrap();
        let mut backend = self.0.borrow_mut();
        backend.calls.push(call.clone());
        let target = call["params"]["targetId"].as_str().unwrap_or("T");
        let result = match call["method"].as_str().unwrap() {
            "Target.createTarget" => json!({"targetId":"T"}),
            "Target.getTargets" => json!({"targetInfos":[backend.worker.clone().unwrap_or_else(|| json!({"targetId":"T","type":"page","url":backend.tree.pointer("/frameTree/frame/url").and_then(Value::as_str).unwrap_or("")})), {"targetId":"OWNER","type":"page","url":"https://ordinary.example/"}]}),
            "Target.getTargetInfo" => json!({"targetInfo":if target == "T" { backend.worker.clone().unwrap_or_else(|| json!({"targetId":"T","type":"page","url":backend.tree.pointer("/frameTree/frame/url").and_then(Value::as_str).unwrap_or("")})) } else { json!({"targetId":target,"type":"page","url":"https://ordinary.example/"}) }}),
            "Target.attachToTarget" => {
                let session = format!("S{}", backend.sessions.len() + 1);
                backend.sessions.insert(session.clone(), target.into());
                json!({"sessionId":session})
            }
            "Page.getFrameTree" => {
                if let Some(session) = backend.pending_context_clear.take() {
                    backend.inbox.push_back(json!({"method":"Runtime.executionContextsCleared","sessionId":session,"params":{}}).to_string());
                }
                if backend.block_tree { return Ok(()) }
                match backend.tree_swap.take() {
                    Some((0, next)) => backend.tree = next,
                    Some((left, next)) => backend.tree_swap = Some((left - 1, next)),
                    None => {}
                }
                if backend.sessions.get(call["sessionId"].as_str().unwrap_or("")).is_some_and(|target| target == "OWNER") { backend.owner_tree.clone().unwrap_or_else(|| backend.tree.clone()) } else { backend.tree.clone() }
            },
            "Page.navigate" => {
                if let Some(tree) = backend.navigation_tree.take() { backend.tree = tree; backend.worker = None; }
                backend.navigation_reply.clone().unwrap_or_else(|| json!({}))
            }
            "Page.getNavigationHistory" => {
                let Some(history) = backend.history.clone() else { return Ok(()) };
                history
            }
            "Runtime.enable" if !backend.contexts => json!({}),
            "Runtime.enable" => {
                let current = if backend.sessions.get(call["sessionId"].as_str().unwrap_or("")).is_some_and(|target| target == "OWNER") { backend.owner_tree.clone().unwrap_or_else(|| backend.tree.clone()) } else { backend.tree.clone() };
                let main = current.pointer("/frameTree/frame").cloned().unwrap_or(Value::Null);
                let origin = backend.context_origin.clone().unwrap_or_else(|| main["securityOrigin"].clone());
                backend.inbox.push_back(json!({"method":"Runtime.executionContextCreated","sessionId":call["sessionId"],"params":{"context":{"id":1,"uniqueId":format!("main:{}",main["loaderId"].as_str().unwrap_or("")),"name":"","origin":origin,"auxData":{"frameId":main["id"],"isDefault":true}}}}).to_string());
                backend.inbox.push_back(json!({"method":"Runtime.executionContextCreated","sessionId":call["sessionId"],"params":{"context":{"id":7,"uniqueId":"child-context","name":"child-world","origin":"https://ordinary.example","auxData":{"frameId":"CHILD","isDefault":false}}}}).to_string());
                if backend.clear_after_enable {
                    backend.clear_after_enable = false;
                    backend.pending_context_clear = Some("S1".to_string());
                }
                json!({})
            }
            "Target.detachFromTarget" => {
                if backend.block_during_execution {
                    backend.inbox.push_front(json!({"method":"Target.detachedFromTarget","params":{"sessionId":call["params"]["sessionId"]}}).to_string());
                }
                json!({})
            }
            "Runtime.evaluate" => {
                if backend.block_during_execution {
                    backend.inbox.push_back(json!({"method":"Page.frameNavigated","sessionId":call["sessionId"],"params":{"frame":{"id":"F","loaderId":"LPROTECTED","url":"https://seven.sliccy.ai/","securityOrigin":"https://seven.sliccy.ai"}}}).to_string());
                }
                if let Some(event) = backend.attach_event.take() { backend.inbox.push_back(event.to_string()); }
                if let Some(next) = backend.next_tree.take() { backend.tree = next; }
                if let Some(url) = backend.next_worker_url.take() { backend.worker.as_mut().unwrap()["url"] = json!(url); }
                if backend.navigation_event {
                    let event = json!({"method":"Page.frameNavigated","sessionId":backend.event_session.clone().unwrap_or_else(|| call["sessionId"].as_str().unwrap().to_string()),"params":{"frame":{"id":"F","loaderId":backend.event_loader,"url":"https://ordinary.example/","securityOrigin":"https://ordinary.example"}}});
                    backend.inbox.push_back(event.to_string());
                }
                if let Some(message) = backend.execution_error {
                    backend.inbox.push_back(json!({"id":call["id"],"error":{"code":-32000,"message":message}}).to_string());
                    return Ok(())
                }
                match call["params"]["expression"].as_str() {
                    Some("0") => json!({"result":{"type":"number","value":0}}),
                    Some("document.readyState") => json!({"result":{"type":"string","value":"complete"}}),
                    Some("document.readyState === 'complete' ? location.href : ''") => json!({"result":{"type":"string","value":backend.tree.pointer("/frameTree/frame/url").and_then(Value::as_str).unwrap_or("")}}),
                    _ => json!({"result":{"type":"string","value":"document-value"}}),
                }
            }
            "DOM.getDocument" => {
                if let Some(next) = backend.next_tree.take() { backend.tree = next; }
                json!({"root":{"nodeId":1,"nodeName":"document-value"}})
            }
            "Page.printToPDF" => json!({"stream":"H"}),
            _ => json!({}),
        };
        backend.inbox.push_back(json!({"id":call["id"],"result":result}).to_string());
        Ok(())
    }

    fn recv_text(&mut self, deadline: Instant) -> Result<Option<String>, String> {
        let mut backend = self.0.borrow_mut();
        backend.deadlines.push(deadline.saturating_duration_since(Instant::now()));
        Ok(backend.inbox.pop_front())
    }
}

fn fixture() -> (Cdp, Rc<RefCell<Backend>>) {
    let backend = Rc::new(RefCell::new(Backend {
        worker:None, tree:tree("L1"), next_tree:None, navigation_tree:None, navigation_reply:None, owner_tree:None, history:Some(json!({"entries":[{"id":1,"url":"https://ordinary.example/"}]})), deadlines:Vec::new(), block_tree:false, contexts:true, clear_after_enable:false, pending_context_clear:None, context_origin:None, next_worker_url:None, navigation_event:false, block_during_execution:false, execution_error:None, attach_event:None,
        event_loader:"L2".into(), event_session:None, tree_swap:None,
        sessions:BTreeMap::new(), calls:Vec::new(), inbox:VecDeque::new(),
    }));
    (Cdp::from_transport(Box::new(Fake(backend.clone()))), backend)
}

fn attach(cdp: &mut Cdp, target: &str) -> String {
    cdp.call("Target.attachToTarget", json!({"targetId":target,"flatten":true}), None).unwrap()["sessionId"].as_str().unwrap().into()
}

fn refused(result: Result<Value, String>) {
    assert!(result.is_err_and(|message| message.starts_with("slicc: refused:")));
}

#[test]
fn fetch_answers_do_not_probe_a_paused_document() {
    for notify in [false, true] {
        for (method, params) in [
            ("Fetch.continueRequest", json!({"requestId":"R","method":"POST"})),
            ("Fetch.fulfillRequest", json!({"requestId":"R","responseCode":200,"body":"U2lnbmVkIGlu"})),
            ("Fetch.failRequest", json!({"requestId":"R","errorReason":"Aborted"})),
            ("Fetch.continueResponse", json!({"requestId":"R","responseCode":200})),
            ("Fetch.continueWithAuth", json!({"requestId":"R","authChallengeResponse":{"response":"Default"}})),
        ] {
            let (mut cdp, backend) = fixture();
            let session = attach(&mut cdp, "T");
            backend.borrow_mut().inbox.push_back(json!({"method":"Fetch.requestPaused","sessionId":session,"params":{"requestId":"R","request":{"url":"https://ordinary.example/","method":"GET"},"resourceType":"Document","responseStatusCode":200}}).to_string());
            cdp.pump(Instant::now() + std::time::Duration::from_secs(1)).unwrap();
            backend.borrow_mut().block_tree = true;
            let from = backend.borrow().calls.len();
            if notify { cdp.notify(method, params, Some(&session)).unwrap(); } else { cdp.call(method, params, Some(&session)).unwrap(); }
            assert!(backend.borrow().calls[from..].iter().any(|call| call["method"] == method));
            assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == "Page.getFrameTree"));
        }
    }
}

#[test]
fn ordinary_navigation_readiness_and_settings_do_not_require_frame_reads() {
    let (mut cdp, backend) = fixture();
    cdp.call("Target.createTarget", json!({"url":"https://ordinary.example/"}), None).unwrap();
    let session = attach(&mut cdp, "T");
    backend.borrow_mut().block_tree = true;
    let from = backend.borrow().calls.len();
    for (method, params) in [
        ("Page.navigate", json!({"url":"https://ordinary.example/next"})),
        ("Page.reload", json!({})), ("Page.enable", json!({})),
        ("Page.setLifecycleEventsEnabled", json!({"enabled":true})),
        ("Page.navigateToHistoryEntry", json!({"entryId":1})),
        ("Runtime.enable", json!({})), ("DOM.enable", json!({})),
        ("Network.enable", json!({})), ("Accessibility.enable", json!({})),
        ("Runtime.evaluate", json!({"expression":"document.readyState","returnByValue":true})),
        ("Runtime.evaluate", json!({"expression":"document.readyState === 'complete' ? location.href : ''","returnByValue":true})),
        ("Runtime.evaluate", json!({"expression":"0","returnByValue":true})),
        ("Target.activateTarget", json!({"targetId":"T"})),
    ] { cdp.call(method, params, Some(&session)).unwrap(); }
    for (method, params) in [
        ("Network.setExtraHTTPHeaders", json!({"headers":{"X-Test":"ordinary"}})),
        ("Emulation.setFocusEmulationEnabled", json!({"enabled":true})),
        ("Page.addScriptToEvaluateOnNewDocument", json!({"source":"globalThis.ready=true"})),
    ] {
        let from = backend.borrow().calls.len();
        refused(cdp.call(method, params, Some(&session)));
        assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == method));
    }
    assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == "Page.getFrameTree"));
    refused(cdp.call("DOM.getDocument", json!({}), Some(&session)));
}

#[test]
fn ordinary_new_tab_settings_and_basics_keep_content_checks() {
    let (mut cdp, backend) = fixture();
    backend.borrow_mut().tree = json!({"frameTree":{"frame":{"id":"F","loaderId":"L1","url":"chrome://new-tab-page/","securityOrigin":"://"},"childFrames":[{"frame":{"id":"CHILD","parentId":"F","loaderId":"","url":"about:blank","securityOrigin":"://"}}]}});
    let session = attach(&mut cdp, "T");
    let from = backend.borrow().calls.len();
    cdp.call("Page.setLifecycleEventsEnabled", json!({"enabled":true}), Some(&session)).unwrap();
    cdp.call("Runtime.evaluate", json!({"expression":"document.readyState"}), Some(&session)).unwrap();
    assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == "Page.getFrameTree"));
    cdp.call("Page.navigate", json!({"url":"https://ordinary.example/"}), Some(&session)).unwrap();
    backend.borrow_mut().tree = tree("L2");
    for method in ["Runtime.evaluate", "DOM.getDocument", "DOMSnapshot.captureSnapshot", "Input.dispatchMouseEvent", "Accessibility.getFullAXTree", "Page.captureScreenshot"] {
        let from = backend.borrow().calls.len();
        cdp.call(method, json!({"expression":"document.title"}), Some(&session)).unwrap();
        assert!(backend.borrow().calls[from..].iter().filter(|call| call["method"] == "Page.getFrameTree" && call["sessionId"] != session).count() >= 2);
    }
}

#[test]
fn unknown_commands_and_readiness_with_selectors_fail_closed() {
    let (mut cdp, backend) = fixture();
    let session = attach(&mut cdp, "T");
    backend.borrow_mut().block_tree = true;
    for method in ["Unknown.content", "Page.readFutureContent", "Runtime.readFutureContent"] {
        let from = backend.borrow().calls.len();
        refused(cdp.call(method, json!({}), Some(&session)));
        assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == method));
        refused(cdp.notify(method, json!({}), Some(&session)).map(|_| json!({})));
    }
    refused(cdp.call("Runtime.evaluate", json!({"expression":"document.readyState","awaitPromise":true}), Some(&session)));
    refused(cdp.call("Page.addScriptToEvaluateOnNewDocument", json!({"source":"globalThis.read=true","runImmediately":true}), Some(&session)));
    refused(cdp.call("DOM.getDocument", json!({}), None));
}

#[test]
fn worker_commands_require_current_origin_and_verified_ownership() {
    for kind in ["worker", "service_worker", "shared_worker"] {
        for (url, owner, owner_protected) in [
            ("https://ordinary.example/worker.js", "", false),
            ("https://seven.sliccy.ai/worker.js", "P", false),
            ("https://ordinary.example/worker.js", "P", true),
        ] {
            let (mut cdp, backend) = fixture();
            if !owner.is_empty() { attach(&mut cdp, "P"); }
            backend.borrow_mut().worker = Some(json!({"targetId":"T","type":kind,"url":url,"openerId":owner}));
            let session = match cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None) {
                Ok(result) => result["sessionId"].as_str().unwrap().to_string(),
                Err(message) => { assert!(message.starts_with("slicc: refused:")); continue; }
            };
            if owner_protected {
                backend.borrow_mut().tree["frameTree"]["frame"]["url"] = json!("https://seven.sliccy.ai/document");
                backend.borrow_mut().tree["frameTree"]["frame"]["securityOrigin"] = json!("https://seven.sliccy.ai");
            }
            let from = backend.borrow().calls.len();
            refused(cdp.call("Runtime.evaluate", json!({"expression":"self.origin"}), Some(&session)));
            assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == "Runtime.evaluate"));
        }
    }
}

#[test]
fn content_commands_require_verified_child_frames_and_contexts() {
    for child in [
        json!({"id":"CHILD","loaderId":"LC","url":"https://seven.sliccy.ai/","securityOrigin":"https://seven.sliccy.ai"}),
        json!({"id":"CHILD","loaderId":"LC","url":"https://ordinary.example/"}),
        json!({"id":"CHILD","url":"https://ordinary.example/","securityOrigin":"https://ordinary.example"}),
    ] {
        for (method, params) in [("DOM.getDocument", json!({"pierce":true})), ("Runtime.evaluate", json!({"expression":"document.title","contextId":7}))] {
            let (mut cdp, backend) = fixture();
            let session = attach(&mut cdp, "T");
            backend.borrow_mut().tree["frameTree"]["childFrames"] = json!([{"frame":child}]);
            let from = backend.borrow().calls.len();
            refused(cdp.call(method, params, Some(&session)));
            assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == method));
        }
    }
    let (mut cdp, _) = fixture();
    let session = attach(&mut cdp, "T");
    refused(cdp.call("Runtime.evaluate", json!({"expression":"document.title","contextId":7}), Some(&session)));
}

#[test]
fn protected_or_unknown_changes_discard_content_responses_and_notification_results() {
    for notify in [false, true] {
        for protected in [false, true] {
            let (mut cdp, backend) = fixture();
            let session = attach(&mut cdp, "T");
            let mut next = tree("L2");
            if protected {
                next["frameTree"]["frame"]["url"] = json!("https://vault.sliccy.ai/document");
                next["frameTree"]["frame"]["securityOrigin"] = json!("https://vault.sliccy.ai");
            } else { next["frameTree"]["frame"].as_object_mut().unwrap().remove("securityOrigin"); }
            backend.borrow_mut().next_tree = Some(next);
            let result = if notify {
                cdp.notify("DOM.getDocument", json!({}), Some(&session)).map(|_| json!({}))
            } else {
                cdp.call("DOM.getDocument", json!({}), Some(&session))
            };
            refused(result);
        }
    }
    let (mut cdp, _) = fixture();
    refused(cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some("UNKNOWN")));
}

#[test]
fn guard_created_blank_documents_have_creation_and_history_evidence() {
    for shape in ["ordinary", "multiple-history", "unknown-history", "opener", "loader-changed", "frame-changed"] {
        let (mut cdp, backend) = fixture();
        backend.borrow_mut().tree = json!({"frameTree":{"frame":{"id":"F","loaderId":"LBLANK","url":"about:blank","securityOrigin":"://"}}});
        backend.borrow_mut().history = match shape {
            "multiple-history" => Some(json!({"currentIndex":1,"entries":[{"id":1,"url":"https://vault.sliccy.ai/"},{"id":2,"url":"about:blank"}]})),
            "unknown-history" => None,
            _ => Some(json!({"currentIndex":0,"entries":[{"id":1,"url":"about:blank"}]})),
        };
        if shape == "opener" {
            backend.borrow_mut().owner_tree = Some(tree("L1"));
            attach(&mut cdp, "OWNER");
            backend.borrow_mut().worker = Some(json!({"targetId":"T","type":"page","url":"about:blank","openerId":"OWNER"}));
        }
        match cdp.call("Target.createTarget", json!({"url":"about:blank"}), None) {
            Ok(_) => {},
            Err(message) => { assert_eq!(shape, "opener"); assert!(message.starts_with("slicc: refused:")); continue; }
        }
        let session = attach(&mut cdp, "T");
        if shape == "loader-changed" { backend.borrow_mut().tree["frameTree"]["frame"]["loaderId"] = json!("OTHER"); }
        if shape == "frame-changed" { backend.borrow_mut().tree["frameTree"]["frame"]["id"] = json!("OTHER"); }
        let result = cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session));
        if shape == "ordinary" { result.unwrap(); } else { refused(result); }
    }
}

#[test]
fn frame_scoped_calls_reach_a_guard_created_blank_but_not_an_unproven_one() {
    for shape in ["created", "uncreated", "multiple-history", "loader-changed", "frame-changed", "child"] {
        let (mut cdp, backend) = fixture();
        backend.borrow_mut().tree = json!({"frameTree":{"frame":{"id":"F","loaderId":"LBLANK","url":"about:blank","securityOrigin":"://"}}});
        backend.borrow_mut().history = Some(json!({"currentIndex":0,"entries":[{"id":1,"url":"about:blank"}]}));
        if shape == "multiple-history" { backend.borrow_mut().history = Some(json!({"currentIndex":1,"entries":[{"id":1,"url":"https://vault.sliccy.ai/"},{"id":2,"url":"about:blank"}]})); }
        if shape != "uncreated" { cdp.call("Target.createTarget", json!({"url":"about:blank"}), None).unwrap(); }
        let session = attach(&mut cdp, "T");
        if shape == "loader-changed" { backend.borrow_mut().tree["frameTree"]["frame"]["loaderId"] = json!("OTHER"); }
        if shape == "frame-changed" { backend.borrow_mut().tree["frameTree"]["frame"]["id"] = json!("OTHER"); }
        if shape == "child" { backend.borrow_mut().tree["frameTree"]["childFrames"] = json!([{"frame":{"id":"CHILD","parentId":"F","loaderId":"LC","url":"https://vault.sliccy.ai/","securityOrigin":"https://vault.sliccy.ai"}}]); }
        let from = backend.borrow().calls.len();
        let result = cdp.call("Page.createIsolatedWorld", json!({"frameId":"F","grantUniveralAccess":true}), Some(&session));
        let sent = backend.borrow().calls[from..].iter().any(|call| call["method"] == "Page.createIsolatedWorld");
        if shape == "created" { result.unwrap(); assert!(sent); } else {
            refused(result);
            assert!(!sent, "{shape}");
        }
    }
}

#[test]
fn a_blank_loader_that_changes_before_the_frame_recheck_is_refused() {
    let world = |swap: Option<usize>| {
        let (mut cdp, backend) = fixture();
        backend.borrow_mut().tree = json!({"frameTree":{"frame":{"id":"F","loaderId":"LBLANK","url":"about:blank","securityOrigin":"://"}}});
        backend.borrow_mut().history = Some(json!({"currentIndex":0,"entries":[{"id":1,"url":"about:blank"}]}));
        cdp.call("Target.createTarget", json!({"url":"about:blank"}), None).unwrap();
        let session = attach(&mut cdp, "T");
        let from = backend.borrow().calls.len();
        if let Some(left) = swap {
            backend.borrow_mut().tree_swap = Some((left, json!({"frameTree":{"frame":{"id":"F","loaderId":"LOTHER","url":"about:blank","securityOrigin":"://"}}})));
        }
        let result = cdp.call("Page.createIsolatedWorld", json!({"frameId":"F","grantUniveralAccess":true}), Some(&session));
        let calls = backend.borrow().calls[from..].to_vec();
        (result, calls)
    };
    let (admitted, calls) = world(None);
    admitted.unwrap();
    let sent = calls.iter().position(|call| call["method"] == "Page.createIsolatedWorld").unwrap();
    let trees = calls[..sent].iter().filter(|call| call["method"] == "Page.getFrameTree").count();
    assert!(trees >= 2);
    let (refused_result, calls) = world(Some(trees - 1));
    refused(refused_result);
    assert!(!calls.iter().any(|call| call["method"] == "Page.createIsolatedWorld"));
}

#[test]
fn creation_receipts_require_fresh_matching_browser_evidence_after_reconnect() {
    let (mut cdp, backend) = fixture();
    backend.borrow_mut().tree = json!({"frameTree":{"frame":{"id":"F","loaderId":"LBLANK","url":"about:blank","securityOrigin":"://"}}});
    backend.borrow_mut().history = Some(json!({"currentIndex":0,"entries":[{"id":1,"url":"about:blank"}]}));
    cdp.call("Target.createTarget", json!({"url":"about:blank"}), None).unwrap();
    let proof = cdp.created_blank("T").unwrap();
    let mut reconnect = Cdp::from_transport(Box::new(Fake(backend.clone())));
    let session = attach(&mut reconnect, "T");
    refused(reconnect.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)));
    assert!(!reconnect.restore_created_blank("T", &json!(["F","OTHER",1])));
    assert!(reconnect.restore_created_blank("T", &proof));
    reconnect.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)).unwrap();
    backend.borrow_mut().history = Some(json!({"currentIndex":1,"entries":[{"id":1,"url":"about:blank"},{"id":2,"url":"https://vault.sliccy.ai/"}]}));
    let mut next = Cdp::from_transport(Box::new(Fake(backend.clone())));
    let next_session = attach(&mut next, "T");
    assert!(!next.restore_created_blank("T", &proof));
    refused(next.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&next_session)));
}

#[test]
fn allowed_document_and_frame_changes_keep_content_responses() {
    for notify in [false, true] {
        for shape in ["document", "iframe", "iframe-error"] {
            let (mut cdp, backend) = fixture();
            let session = attach(&mut cdp, "T");
            let mut next = tree(if shape == "document" { "L2" } else { "L1" });
            if shape != "document" {
                let error = shape == "iframe-error";
                next["frameTree"]["childFrames"] = json!([{"frame":{"id":"CHILD","parentId":"F","loaderId":"LC","url":if error { "chrome-error://chromewebdata/" } else { "https://ordinary.example/child" },"securityOrigin":if error { "://" } else { "https://ordinary.example" },"unreachableUrl":if error { "https://vault.sliccy.ai/" } else { "" }}}]);
                let guard = backend.borrow().sessions.iter().find(|(id, _)| *id != &session).unwrap().0.clone();
                backend.borrow_mut().attach_event = Some(json!({"method":"Page.frameAttached","sessionId":guard,"params":{"frameId":"CHILD","parentFrameId":"F"}}));
            }
            backend.borrow_mut().next_tree = Some(next);
            if shape == "iframe-error" {
                if notify { refused(cdp.notify("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)).map(|_| json!({}))); }
                else { refused(cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session))); }
                refused(cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)));
            } else {
                if notify { cdp.notify("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)).unwrap(); } else {
                    assert_eq!(cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)).unwrap()["result"]["value"], "document-value");
                }
                cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)).unwrap();
            }
        }
    }
}

#[test]
fn error_children_require_a_known_unprotected_predecessor() {
    for protected in [false, true] {
        let (mut cdp, backend) = fixture();
        let session = attach(&mut cdp, "T");
        let guard = backend.borrow().sessions.iter().find(|(id, _)| *id != &session).unwrap().0.clone();
        if protected {
            backend.borrow_mut().attach_event = Some(json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"frame":{"id":"CHILD","parentId":"F","loaderId":"OLD","url":"https://vault.sliccy.ai/","securityOrigin":"https://vault.sliccy.ai"}}}));
        }
        let mut next = tree("L1");
        next["frameTree"]["childFrames"] = json!([{"frame":{"id":"CHILD","parentId":"F","loaderId":"ERR","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":"https://vault.sliccy.ai/"}}]);
        backend.borrow_mut().next_tree = Some(next);
        refused(cdp.call("DOM.getDocument", json!({"pierce":true}), Some(&session)));
    }
}

#[test]
fn content_probes_reuse_one_private_session_without_detaching_callers() {
    let (mut cdp, backend) = fixture();
    let session = attach(&mut cdp, "T");
    let guards: Vec<String> = backend.borrow().sessions.keys().filter(|id| **id != session).cloned().collect();
    assert_eq!(guards.len(), 1);
    let from = backend.borrow().calls.len();
    for _ in 0..12 {
        cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)).unwrap();
    }
    let backend = backend.borrow();
    let calls = &backend.calls[from..];
    assert!(!calls.iter().any(|call| matches!(call["method"].as_str(), Some("Target.attachToTarget" | "Target.detachFromTarget" | "Page.enable"))));
    assert!(calls.iter().filter(|call| call["method"] == "Page.getFrameTree").all(|call| call["sessionId"] == guards[0]));
    assert!(!cdp.events().iter().any(|event| event["method"] == "Target.detachedFromTarget"));
}

#[test]
fn same_generation_updates_and_other_targets_do_not_invalidate_content() {
    for shape in ["same-document", "duplicate", "other-target"] {
        let (mut cdp, backend) = fixture();
        let other = if shape == "other-target" { Some(attach(&mut cdp, "OTHER")) } else { None };
        let session = attach(&mut cdp, "T");
        if shape == "same-document" {
            let mut next = tree("L1");
            next["frameTree"]["frame"]["url"] = json!("https://ordinary.example/updated#fragment");
            backend.borrow_mut().next_tree = Some(next);
        } else {
            backend.borrow_mut().navigation_event = true;
            backend.borrow_mut().event_session = other;
            if shape == "duplicate" { backend.borrow_mut().event_loader = "L1".into(); }
        }
        let result = cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)).unwrap();
        assert_eq!(result["result"]["value"], "document-value");
    }
}

#[test]
fn catalog_exceptions_and_initial_blank_documents_have_verified_metadata() {
    for shape in ["blank", "newtab"] {
        let (mut cdp, backend) = fixture();
        if shape == "blank" {
            backend.borrow_mut().tree = json!({"frameTree":{"frame":{"id":"F","loaderId":"LBLANK","url":"about:blank","securityOrigin":"://"}}});
            backend.borrow_mut().history = Some(json!({"currentIndex":0,"entries":[{"id":1,"url":"about:blank"}]}));
        } else {
            backend.borrow_mut().tree["frameTree"]["childFrames"] = json!([{"frame":{"id":"CHILD","loaderId":"LC","url":"chrome-untrusted://new-tab-page/","securityOrigin":"://"}}]);
        }
        if shape == "blank" { cdp.call("Target.createTarget", json!({"url":"about:blank"}), None).unwrap(); }
        let session = attach(&mut cdp, "T");
        cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)).unwrap();
    }
}

#[test]
fn inherited_child_documents_require_verified_unprotected_origins() {
    for url in ["about:blank", "about:srcdoc", "data:text/html,child"] {
        for shape in ["ordinary", "protected-parent", "protected-origin", "unknown-origin", "initial-blank", "initial-protected-parent", "wrong-parent"] {
            let (mut cdp, backend) = fixture();
            let session = attach(&mut cdp, "T");
            let origin = match shape {
                "protected-origin" => "https://vault.sliccy.ai",
                "unknown-origin" => "://",
                _ => "https://ordinary.example",
            };
            backend.borrow_mut().tree["frameTree"]["childFrames"] = json!([{"frame":{"id":"CHILD","parentId":"F","loaderId":"LC","url":url,"securityOrigin":origin}}]);
            if shape.starts_with("initial-") {
                backend.borrow_mut().tree["frameTree"]["childFrames"][0]["frame"]["loaderId"] = json!("");
                backend.borrow_mut().tree["frameTree"]["childFrames"][0]["frame"]["securityOrigin"] = json!("://");
            }
            if shape == "wrong-parent" { backend.borrow_mut().tree["frameTree"]["childFrames"][0]["frame"]["parentId"] = json!("UNKNOWN"); }
            if shape == "protected-parent" || shape == "initial-protected-parent" {
                backend.borrow_mut().tree["frameTree"]["frame"]["url"] = json!("https://vault.sliccy.ai/document");
                backend.borrow_mut().tree["frameTree"]["frame"]["securityOrigin"] = json!("https://vault.sliccy.ai");
            }
            let from = backend.borrow().calls.len();
            let result = cdp.call("DOM.getDocument", json!({"pierce":true}), Some(&session));
            if shape == "ordinary" || shape == "unknown-origin" && url.starts_with("data:") { result.unwrap(); } else {
                refused(result);
                assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == "DOM.getDocument"));
            }
        }
    }
}

#[test]
fn opaque_blank_roots_require_verified_creation_evidence() {
    for shape in ["unknown-opener", "unknown-frame", "known-generation", "missing-generation", "verified-opener", "protected-opener", "unknown-creator-frame"] {
        let (mut cdp, backend) = fixture();
        if matches!(shape, "verified-opener" | "protected-opener" | "unknown-creator-frame") { attach(&mut cdp, "OWNER"); }
        let session = attach(&mut cdp, "T");
        backend.borrow_mut().tree = json!({"frameTree":{"frame":{"id":"BLANK","loaderId":"","url":"about:blank","securityOrigin":"://"}}});
        match shape {
            "unknown-opener" => backend.borrow_mut().worker = Some(json!({"targetId":"T","type":"page","url":"about:blank","openerId":"UNKNOWN"})),
            "unknown-frame" => backend.borrow_mut().worker = Some(json!({"targetId":"T","type":"page","url":"about:blank","openerFrameId":"UNKNOWN"})),
            "known-generation" => backend.borrow_mut().tree["frameTree"]["frame"]["id"] = json!("F"),
            "missing-generation" => backend.borrow_mut().tree["frameTree"]["frame"].as_object_mut().unwrap().remove("loaderId").map(|_| ()).unwrap(),
            _ => {
                backend.borrow_mut().worker = Some(json!({"targetId":"T","type":"page","url":"about:blank","openerId":"OWNER"}));
                if shape == "unknown-creator-frame" { backend.borrow_mut().worker.as_mut().unwrap()["openerFrameId"] = json!("UNKNOWN"); }
                backend.borrow_mut().tree["frameTree"]["frame"]["loaderId"] = json!("LB");
                let mut owner = tree("L1");
                if shape == "protected-opener" {
                    owner["frameTree"]["frame"]["url"] = json!("https://vault.sliccy.ai/document");
                    owner["frameTree"]["frame"]["securityOrigin"] = json!("https://vault.sliccy.ai");
                }
                backend.borrow_mut().owner_tree = Some(owner);
                if shape == "verified-opener" { backend.borrow_mut().tree["frameTree"]["frame"]["securityOrigin"] = json!("https://ordinary.example"); }
            }
        }
        let from = backend.borrow().calls.len();
        let result = cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session));
        if shape == "verified-opener" { result.unwrap(); } else {
            refused(result);
            assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == "Runtime.evaluate"));
        }
    }
}

#[test]
fn history_commands_refuse_unavailable_or_unknown_destination_evidence() {
    for shape in ["timeout", "missing", "empty", "protected", "ordinary", "invalid-id"] {
        let (mut cdp, backend) = fixture();
        let session = attach(&mut cdp, "T");
        backend.borrow_mut().history = match shape {
            "timeout" => None,
            "missing" => Some(json!({})),
            "empty" => Some(json!({"entries":[{"id":1,"url":""}]})),
            "protected" => Some(json!({"entries":[{"id":1,"url":"https://vault.sliccy.ai/document"}]})),
            _ => Some(json!({"entries":[{"id":1,"url":"https://ordinary.example/"}]})),
        };
        let from = backend.borrow().calls.len();
        let params = if shape == "invalid-id" { json!({}) } else { json!({"entryId":1}) };
        let result = cdp.call("Page.navigateToHistoryEntry", params, Some(&session));
        if shape == "ordinary" { result.unwrap(); } else {
            refused(result);
            assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == "Page.navigateToHistoryEntry"));
        }
        if shape == "timeout" { assert!(backend.borrow().deadlines.last().unwrap().as_millis() <= 2000); }
    }
}

#[test]
fn current_policy_is_still_checked_when_a_loader_id_is_unchanged() {
    let (mut cdp, backend) = fixture();
    let session = attach(&mut cdp, "T");
    let mut next = tree("L1");
    next["frameTree"]["frame"]["url"] = json!("https://seven.sliccy.ai/document");
    next["frameTree"]["frame"]["securityOrigin"] = json!("https://seven.sliccy.ai");
    backend.borrow_mut().next_tree = Some(next);
    refused(cdp.call("DOM.getDocument", json!({}), Some(&session)));
}

#[test]
fn context_teardown_errors_obey_the_current_document_guard_decision() {
    for shape in ["unchanged", "ordinary", "protected", "unknown", "protected-event"] {
        let (mut cdp, backend) = fixture();
        let session = attach(&mut cdp, "T");
        {
            let mut state = backend.borrow_mut();
            state.execution_error = Some("Cannot find context with specified id");
            state.next_tree = match shape {
                "ordinary" => Some(tree("L2")),
                "protected" | "protected-event" => Some(json!({"frameTree":{"frame":{"id":"F","loaderId":"LPROTECTED","url":"https://seven.sliccy.ai/","securityOrigin":"https://seven.sliccy.ai"}}})),
                "unknown" => Some(json!({"frameTree":{"frame":{"id":"F","loaderId":"LUNKNOWN","url":"","securityOrigin":""}}})),
                _ => None,
            };
            state.block_during_execution = shape == "protected-event";
        }
        let from = backend.borrow().calls.len();
        let error = cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)).unwrap_err();
        if matches!(shape, "unchanged" | "ordinary") {
            assert_eq!(error, "Runtime.evaluate: Cannot find context with specified id\n");
        } else { assert!(error.starts_with("slicc: refused:"), "{shape}: {error}"); }
        let state = backend.borrow();
        let calls = state.calls[from..].iter().filter(|call| call["method"] == "Runtime.evaluate").collect::<Vec<_>>();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["params"]["uniqueContextId"], "main:L1");
    }
}

#[test]
fn delayed_related_context_clears_require_a_new_private_replay_before_execution() {
    for origin in ["https://ordinary.example", "https://seven.sliccy.ai", "null"] {
        let (mut cdp, backend) = fixture();
        let session = attach(&mut cdp, "T");
        backend.borrow_mut().tree = tree("L2");
        backend.borrow_mut().clear_after_enable = true;
        backend.borrow_mut().context_origin = Some(json!(origin));
        let from = backend.borrow().calls.len();
        let result = cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session));
        let calls = backend.borrow();
        let calls = &calls.calls[from..];
        if origin == "https://ordinary.example" {
            assert_eq!(result.unwrap()["result"]["value"], "document-value");
            assert_eq!(calls.iter().filter(|call| call["method"] == "Runtime.enable").count(), 2);
            assert!(calls.iter().any(|call| call["method"] == "Runtime.evaluate" && call["params"]["uniqueContextId"] == "main:L2"));
        } else {
            refused(result);
            assert!(!calls.iter().any(|call| call["method"] == "Runtime.evaluate"));
        }
    }
}

#[test]
fn acknowledged_blank_navigation_from_a_sealed_error_document_is_readable() {
    let (mut cdp, backend) = fixture();
    let session = attach(&mut cdp, "T");
    backend.borrow_mut().tree = json!({"frameTree":{"frame":{"id":"F","loaderId":"LERROR","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":"https://seven.sliccy.ai/path?private#fragment"}}});
    backend.borrow_mut().worker = Some(json!({"targetId":"T","type":"page","url":"https://seven.sliccy.ai/path?private#fragment"}));
    refused(cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)));
    {
        let mut state = backend.borrow_mut();
        state.navigation_tree = Some(json!({"frameTree":{"frame":{"id":"F","loaderId":"LBLANK","url":"about:blank","securityOrigin":"://"}}}));
        state.navigation_reply = Some(json!({"frameId":"F","loaderId":"LBLANK"}));
        state.context_origin = Some(json!(""));
    }
    let from = backend.borrow().calls.len();
    cdp.call("Page.navigate", json!({"url":"about:blank"}), Some(&session)).unwrap();
    assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == "Runtime.evaluate"));
    cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)).unwrap();
    assert!(backend.borrow().calls[from..].iter().any(|call| call["method"] == "Runtime.evaluate" && call["params"]["uniqueContextId"] == "main:LBLANK"));
    assert!(!cdp.session_blocked(&session));
    backend.borrow_mut().tree["frameTree"]["frame"]["loaderId"] = json!("FOREIGN");
    let from = backend.borrow().calls.len();
    refused(cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)));
    assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == "Runtime.evaluate"));
}

#[test]
fn navigated_blanks_require_successful_root_acknowledgments_and_fresh_ownership() {
    for (reply, info, frame, params) in [
        (json!({}), None, None, json!({"url":"about:blank"})),
        (json!({"frameId":"F"}), None, None, json!({"url":"about:blank"})),
        (json!({"frameId":"F","loaderId":""}), None, None, json!({"url":"about:blank"})),
        (json!({"frameId":"CHILD","loaderId":"LBLANK"}), None, None, json!({"url":"about:blank"})),
        (json!({"frameId":"F","loaderId":"WRONG"}), None, None, json!({"url":"about:blank"})),
        (json!({"frameId":"F","loaderId":"LBLANK","errorText":"ERR_FAILED"}), None, None, json!({"url":"about:blank"})),
        (json!({"frameId":"F","loaderId":"LBLANK","isDownload":true}), None, None, json!({"url":"about:blank"})),
        (json!({"frameId":"F","loaderId":"LBLANK","isDownload":"false"}), None, None, json!({"url":"about:blank"})),
        (json!({"frameId":"F","loaderId":"LBLANK"}), None, None, json!({"url":"about:blank","frameId":"F"})),
        (json!({"frameId":"F","loaderId":"LBLANK"}), Some(json!({"targetId":"T","type":"page","url":"about:blank","openerId":"P"})), None, json!({"url":"about:blank"})),
        (json!({"frameId":"F","loaderId":"LBLANK"}), Some(json!({"targetId":"T","type":"page","url":"about:blank","openerFrameId":"P"})), None, json!({"url":"about:blank"})),
        (json!({"frameId":"F","loaderId":"LBLANK"}), Some(json!({"targetId":"T","type":"page","url":""})), None, json!({"url":"about:blank"})),
        (json!({"frameId":"F","loaderId":"LBLANK"}), Some(json!({"targetId":"OTHER","type":"page","url":"about:blank"})), None, json!({"url":"about:blank"})),
        (json!({"frameId":"F","loaderId":"LBLANK"}), Some(json!({"targetId":"T","type":"iframe","url":"about:blank"})), None, json!({"url":"about:blank"})),
        (json!({"frameId":"F","loaderId":"LBLANK"}), None, Some(json!({"id":"F","loaderId":"LBLANK","url":"about:blank","securityOrigin":"://","parentId":"P"})), json!({"url":"about:blank"})),
        (json!({"frameId":"F","loaderId":"LBLANK"}), None, Some(json!({"id":"F","loaderId":"LBLANK","url":"about:blank","securityOrigin":""})), json!({"url":"about:blank"})),
        (json!({"frameId":"F","loaderId":"LBLANK"}), None, Some(json!({"id":"F","loaderId":"LBLANK","url":"about:blank","securityOrigin":"null"})), json!({"url":"about:blank"})),
        (json!({"frameId":"F","loaderId":"LBLANK"}), None, Some(json!({"id":"F","loaderId":"LBLANK","url":"data:text/html,unknown","securityOrigin":"://"})), json!({"url":"about:blank"})),
    ] {
        let (mut cdp, backend) = fixture();
        let session = attach(&mut cdp, "T");
        {
            let mut state = backend.borrow_mut();
            state.navigation_tree = Some(json!({"frameTree":{"frame":frame.unwrap_or_else(|| json!({"id":"F","loaderId":"LBLANK","url":"about:blank","securityOrigin":"://"}))}}));
            state.navigation_reply = Some(reply);
            state.context_origin = Some(json!(""));
        }
        let _ = cdp.call("Page.navigate", params, Some(&session));
        assert!(backend.borrow().calls.iter().any(|call| call["method"] == "Page.navigate"));
        backend.borrow_mut().worker = info;
        let from = backend.borrow().calls.len();
        refused(cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)));
        assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == "Runtime.evaluate"));
    }
}

#[test]
fn blank_navigation_receipts_do_not_unlock_a_protected_restore() {
    let (mut cdp, backend) = fixture();
    let session = attach(&mut cdp, "T");
    backend.borrow_mut().navigation_reply = Some(json!({"frameId":"F","loaderId":"LBLANK"}));
    backend.borrow_mut().navigation_tree = Some(json!({"frameTree":{"frame":{"id":"F","loaderId":"LBLANK","url":"about:blank","securityOrigin":"://"}}}));
    cdp.call("Page.navigate", json!({"url":"about:blank"}), Some(&session)).unwrap();
    let guard = backend.borrow().calls.iter().find(|call| call["method"] == "Runtime.enable").unwrap()["sessionId"].clone();
    backend.borrow_mut().inbox.push_back(json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"type":"BackForwardCacheRestore","frame":{"id":"F","loaderId":"LPROTECTED","url":"https://seven.sliccy.ai/","securityOrigin":"https://seven.sliccy.ai"}}}).to_string());
    cdp.pump(Instant::now() + std::time::Duration::from_secs(1)).unwrap();
    assert!(cdp.session_blocked(&session));
    let from = backend.borrow().calls.len();
    refused(cdp.call("Page.navigate", json!({"url":"about:blank"}), Some(&session)));
    refused(cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)));
    assert!(!backend.borrow().calls[from..].iter().any(|call| matches!(call["method"].as_str(), Some("Page.navigate" | "Runtime.evaluate"))));
}

#[test]
fn blank_navigation_controls_do_not_require_document_probes() {
    let (mut cdp, backend) = fixture();
    let session = attach(&mut cdp, "T");
    backend.borrow_mut().block_tree = true;
    backend.borrow_mut().navigation_reply = Some(json!({"frameId":"F","loaderId":"LBLANK"}));
    let from = backend.borrow().calls.len();
    cdp.call("Page.navigate", json!({"url":"about:blank"}), Some(&session)).unwrap();
    assert!(!backend.borrow().calls[from..].iter().any(|call| matches!(call["method"].as_str(), Some("Page.getFrameTree" | "Target.getTargetInfo" | "Runtime.evaluate"))));
}

#[test]
fn pinned_replies_require_current_document_evidence() {
    let (mut cdp, backend) = fixture();
    let session = attach(&mut cdp, "T");
    backend.borrow_mut().block_during_execution = true;
    refused(cdp.call("Runtime.evaluate", json!({"expression":"location.href"}), Some(&session)));
    assert!(cdp.session_blocked(&session));
    assert!(backend.borrow().calls.iter().any(|call| call["method"] == "Target.detachFromTarget" && call["params"]["sessionId"] == session));
    let from = backend.borrow().calls.len();
    refused(cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)));
    assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == "Runtime.evaluate"));
}

#[test]
fn nonpersisting_compilation_is_bound_to_verified_private_contexts() {
    let (mut cdp, backend) = fixture();
    let session = attach(&mut cdp, "T");
    let from = backend.borrow().calls.len();
    cdp.call("Runtime.compileScript", json!({"expression":"() => document.title","persistScript":false,"sourceURL":""}), Some(&session)).unwrap();
    let state = backend.borrow();
    let compile = state.calls[from..].iter().find(|call| call["method"] == "Runtime.compileScript").unwrap();
    assert_ne!(compile["sessionId"], session);
    assert_eq!(compile["params"]["executionContextId"], 1);
    assert!(compile["params"].get("uniqueContextId").is_none());
    drop(state);
    let from = backend.borrow().calls.len();
    refused(cdp.call("Runtime.compileScript", json!({"expression":"document.title","persistScript":true}), Some(&session)));
    assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == "Runtime.compileScript"));
}

#[test]
fn initial_private_context_identity_survives_withheld_runtime_events() {
    let (mut cdp, backend) = fixture();
    let session = attach(&mut cdp, "T");
    backend.borrow_mut().contexts = false;
    let from = backend.borrow().calls.len();
    cdp.call("Runtime.evaluate", json!({"expression":"history.back()"}), Some(&session)).unwrap();
    let calls = &backend.borrow().calls[from..];
    assert!(!calls.iter().any(|call| matches!(call["method"].as_str(), Some("Runtime.enable" | "Runtime.disable"))));
    assert_eq!(calls.iter().find(|call| call["method"] == "Runtime.evaluate").unwrap()["params"]["uniqueContextId"], "main:L1");
}

#[test]
fn a_paused_document_keeps_its_runtime_identity_and_rechecks_page_scope() {
    let (mut cdp, backend) = fixture();
    let session = attach(&mut cdp, "T");
    backend.borrow_mut().inbox.push_back(json!({"method":"Fetch.requestPaused","sessionId":session,"params":{"requestId":"PAUSE","resourceType":"Document","request":{"url":"https://ordinary.example/next","method":"GET"},"frameId":"F"}}).to_string());
    assert!(cdp.pump(Instant::now()).unwrap());
    let from = backend.borrow().calls.len();
    cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)).unwrap();
    let backend = backend.borrow();
    assert!(backend.calls[from..].iter().any(|call| call["method"] == "Page.getFrameTree"));
    assert!(!backend.calls[from..].iter().any(|call| matches!(call["method"].as_str(), Some("Runtime.enable" | "Runtime.disable"))));
}

#[test]
fn empty_default_context_origins_require_a_verified_created_blank_receipt() {
    for blank in [false, true] {
        let (mut cdp, backend) = fixture();
        backend.borrow_mut().context_origin = Some(json!(""));
        if blank {
            backend.borrow_mut().tree = json!({"frameTree":{"frame":{"id":"F","loaderId":"LBLANK","url":"about:blank","securityOrigin":"://"}}});
            backend.borrow_mut().history = Some(json!({"currentIndex":0,"entries":[{"id":1,"url":"about:blank"}]}));
            cdp.call("Target.createTarget", json!({"url":"about:blank"}), None).unwrap();
        }
        let session = attach(&mut cdp, "T");
        let from = backend.borrow().calls.len();
        let result = cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session));
        if blank { result.unwrap(); } else {
            refused(result);
            assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == "Runtime.evaluate"));
        }
    }
}

#[test]
fn out_of_process_frame_documents_require_fresh_verified_parent_ownership() {
    for shape in ["ordinary", "missing-owner", "wrong-parent", "protected-parent", "unknown-parent"] {
        let (mut cdp, backend) = fixture();
        if shape != "missing-owner" {
            let owner = attach(&mut cdp, "OWNER");
            cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&owner)).unwrap();
            let mut parent = tree("LPARENT");
            if shape == "protected-parent" {
                parent["frameTree"]["frame"]["url"] = json!("https://seven.sliccy.ai/");
                parent["frameTree"]["frame"]["securityOrigin"] = json!("https://seven.sliccy.ai");
            }
            if shape == "unknown-parent" { parent["frameTree"]["frame"]["securityOrigin"] = json!(""); }
            backend.borrow_mut().owner_tree = Some(parent);
        }
        backend.borrow_mut().worker = Some(json!({"targetId":"T","type":"iframe","url":"https://ordinary.example/","parentFrameId":if shape == "wrong-parent" { "OTHER" } else { "F" }}));
        backend.borrow_mut().tree = json!({"frameTree":{"frame":{"id":"CHILD","parentId":"F","loaderId":"LCHILD","url":"https://ordinary.example/","securityOrigin":"https://ordinary.example"}}});
        let session = attach(&mut cdp, "T");
        let from = backend.borrow().calls.len();
        let result = cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session));
        if shape == "ordinary" { result.unwrap(); } else {
            refused(result);
            assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == "Runtime.evaluate"));
        }
    }
}

#[test]
fn destroyed_private_contexts_cannot_be_reused_before_refresh() {
    for method in ["Runtime.executionContextDestroyed", "Runtime.executionContextsCleared"] {
        let (mut cdp, backend) = fixture();
        let session = attach(&mut cdp, "T");
        cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)).unwrap();
        let guard = backend.borrow().sessions.keys().find(|id| **id != session).unwrap().clone();
        backend.borrow_mut().contexts = false;
        backend.borrow_mut().inbox.push_back(json!({"method":method,"sessionId":guard,"params":{"executionContextId":1,"executionContextUniqueId":"main:L1"}}).to_string());
        assert!(cdp.pump(Instant::now()).unwrap());
        let from = backend.borrow().calls.len();
        refused(cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)));
        assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == "Runtime.evaluate"));
    }
}

#[test]
fn stream_commands_require_the_document_generation_that_opened_the_handle() {
    for method in ["IO.read", "IO.close"] {
        let (mut cdp, backend) = fixture();
        let session = attach(&mut cdp, "T");
        cdp.call("Page.printToPDF", json!({"transferMode":"ReturnAsStream"}), Some(&session)).unwrap();
        backend.borrow_mut().tree = tree("L2");
        let from = backend.borrow().calls.len();
        refused(cdp.call(method, json!({"handle":"H"}), None));
        assert!(!backend.borrow().calls[from..].iter().any(|call| call["method"] == method));
    }
}

fn error_tree(unreachable: &str) -> Value {
    json!({"frameTree":{"frame":{"id":"F","loaderId":"LERROR","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":unreachable}}})
}

const ERROR_TARGETS: [(&str, bool); 5] = [
    ("https://seven.sliccy.ai/path-secret?q=QSECRET", false),
    ("https://vault.sliccy.ai/path-secret?q=QSECRET", false),
    ("", false),
    ("not a url", false),
    ("https://ordinary.example/missing?q=visible", true),
];

#[test]
fn root_error_documents_admit_content_only_for_a_verified_ordinary_unreachable_url() {
    for (unreachable, ordinary) in ERROR_TARGETS {
        for (method, params) in [("Runtime.evaluate", json!({"expression":"document.documentElement.outerHTML"})), ("DOM.getDocument", json!({}))] {
            let (mut cdp, backend) = fixture();
            let session = attach(&mut cdp, "T");
            cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)).unwrap();
            backend.borrow_mut().tree = error_tree(unreachable);
            let from = backend.borrow().calls.len();
            let result = cdp.call(method, params.clone(), Some(&session));
            let sent = backend.borrow().calls[from..].iter().any(|call| call["method"] == method);
            if ordinary { result.unwrap(); assert!(sent); } else { refused(result); assert!(!sent, "{unreachable} {method}"); }
        }
    }
}

#[test]
fn evaluation_replies_are_refused_when_a_protected_error_document_commits_in_flight() {
    for (unreachable, ordinary) in ERROR_TARGETS {
        let (mut cdp, backend) = fixture();
        let session = attach(&mut cdp, "T");
        let guard = backend.borrow().sessions.iter().find(|(id, _)| *id != &session).unwrap().0.clone();
        cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session)).unwrap();
        let error = error_tree(unreachable);
        backend.borrow_mut().attach_event = Some(json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"frame":error["frameTree"]["frame"]}}));
        backend.borrow_mut().next_tree = Some(error);
        backend.borrow_mut().worker = Some(json!({"targetId":"T","type":"page","url":"https://ordinary.example/"}));
        backend.borrow_mut().next_worker_url = Some(unreachable.to_string());
        let result = cdp.call("Runtime.evaluate", json!({"expression":"location.href"}), Some(&session));
        assert!(backend.borrow().calls.iter().any(|call| call["method"] == "Runtime.evaluate" && call["params"]["expression"] == "location.href"));
        let next = cdp.call("Runtime.evaluate", json!({"expression":"document.title"}), Some(&session));
        if ordinary { result.unwrap(); next.unwrap(); } else { refused(result); refused(next); }
    }
}
