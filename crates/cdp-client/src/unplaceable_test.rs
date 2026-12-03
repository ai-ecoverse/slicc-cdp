use super::{Cdp, Transport, UNPLACEABLE};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Instant;

const SEVEN: &str = "slicc: refused: target is on seven's origin\n";

struct Crest {
    inbox: VecDeque<String>,
    attached: usize,
    script: Rc<RefCell<Script>>,
}

#[derive(Default)]
struct Script {
    children: Vec<Value>,
    contexts: Vec<(&'static str, &'static str)>,
    fail_enable: bool,
    failed_replies: usize,
    during_call: Option<Value>,
    forwarded: usize,
}

fn context_event(session: &str, id: usize, frame: &str, origin: &str) -> Value {
    json!({"method":"Runtime.executionContextCreated","sessionId":session,"params":{"context":{
        "id":id,"uniqueId":format!("{frame}-{id}"),"origin":origin,"name":"",
        "auxData":{"frameId":frame,"isDefault":true,"type":"default"}
    }}})
}

impl Transport for Crest {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(text).unwrap();
        let mut script = self.script.borrow_mut();
        let result = match call["method"].as_str().unwrap() {
            "Target.attachToTarget" => {
                self.attached += 1;
                json!({ "sessionId": format!("S{}", self.attached) })
            }
            "Target.getTargetInfo" => json!({ "targetInfo": page() }),
            "Target.getTargets" => json!({ "targetInfos": [page()] }),
            "Page.getFrameTree" => json!({ "frameTree": {
                "frame": { "id": "T", "loaderId": "L", "url": "https://ordinary.test/", "securityOrigin": "https://ordinary.test" },
                "childFrames": script.children,
            } }),
            "Runtime.enable" if script.fail_enable => {
                script.failed_replies += 1;
                self.inbox.push_back(json!({"id":call["id"],"sessionId":call["sessionId"],"error":{"code":-32000,"message":"fixture replay failed"}}).to_string());
                return Ok(());
            }
            "Runtime.enable" => {
                for (index, (frame, origin)) in script.contexts.iter().enumerate() {
                    self.inbox.push_back(context_event(call["sessionId"].as_str().unwrap(), index + 1, frame, origin).to_string());
                }
                json!({})
            }
            "Runtime.callFunctionOn" => {
                script.forwarded += 1;
                if let Some(event) = script.during_call.take() { self.inbox.push_back(event.to_string()); }
                json!({})
            }
            "Page.createIsolatedWorld" => json!({ "executionContextId": 9 }),
            "Runtime.evaluate" => json!({ "result": { "type": "string", "value": "hidden" } }),
            "Browser.getWindowForTarget" => json!({ "windowId": 1, "bounds": { "windowState": "normal" } }),
            _ => json!({}),
        };
        self.inbox.push_back(json!({ "id": call["id"], "sessionId": call["sessionId"], "result": result }).to_string());
        Ok(())
    }

    fn recv_text(&mut self, _: Instant) -> Result<Option<String>, String> {
        Ok(self.inbox.pop_front())
    }
}

fn page() -> Value {
    json!({ "targetId": "T", "type": "page", "url": "https://ordinary.test/", "title": "", "browserContextId": "CTX" })
}

fn child(id: &str, url: &str, origin: &str) -> Value {
    json!({ "frame": { "id": id, "parentId": "T", "loaderId": format!("L{id}"), "url": url, "securityOrigin": origin } })
}

fn sandboxed() -> Value {
    child("SANDBOX", "about:blank", "null")
}

fn seven() -> Value {
    child("SEVEN", "https://seven.sliccy.ai/app", "https://seven.sliccy.ai")
}

fn ordinary() -> Value {
    child("PLAIN", "https://ordinary.test/child", "https://ordinary.test")
}

fn crest(children: Vec<Value>) -> (Cdp, String) {
    peer(children, Vec::new())
}

fn peer(children: Vec<Value>, contexts: Vec<(&'static str, &'static str)>) -> (Cdp, String) {
    scripted(Rc::new(RefCell::new(Script { children, contexts, ..Default::default() })))
}

fn scripted(script: Rc<RefCell<Script>>) -> (Cdp, String) {
    let mut cdp = Cdp::from_transport(Box::new(Crest { inbox: VecDeque::new(), attached: 0, script }));
    let session = crate::cdp::attach(&mut cdp, "T").unwrap();
    (cdp, session)
}

fn scoped(children: Vec<Value>) -> Result<Value, String> {
    let (mut cdp, session) = crest(children);
    cdp.call("DOM.getDocument", json!({}), Some(&session))
}

fn forward(children: Vec<Value>) -> Result<(), String> {
    let (mut cdp, session) = crest(children);
    cdp.bring_forward(&session).map(|_| ())
}

fn resize(children: Vec<Value>) -> Result<Value, String> {
    let (mut cdp, session) = crest(children);
    cdp.call("Browser.setWindowBounds", json!({ "windowId": 1, "bounds": { "width": 800, "height": 600 } }), Some(&session))
}

#[test]
fn a_sandboxed_opaque_frame_is_ordinary_and_never_unplaceable() {
    let srcdoc = child("SRCDOC", "about:srcdoc", "null");
    for children in [vec![ordinary(), sandboxed()], vec![srcdoc.clone(), sandboxed()], vec![srcdoc]] {
        assert!(scoped(children.clone()).is_ok());
        assert!(forward(children.clone()).is_ok());
        assert!(resize(children).is_ok());
    }
    assert!(UNPLACEABLE.starts_with("slicc: refused: ") && !UNPLACEABLE.contains("seven"));
}

#[test]
fn an_empty_or_unproven_opaque_origin_is_unplaceable_too() {
    for origin in ["", "://"] {
        let frame = child("ODD", "https://ordinary.test/odd", origin);
        assert_eq!(scoped(vec![frame.clone()]).unwrap_err(), UNPLACEABLE, "{origin}");
        assert_eq!(forward(vec![frame]).unwrap_err(), UNPLACEABLE, "{origin}");
    }
}

#[test]
fn a_seven_frame_keeps_the_seven_text_wherever_it_sits_beside_an_unplaceable_one() {
    for children in [vec![seven()], vec![sandboxed(), seven()], vec![seven(), sandboxed()]] {
        assert_eq!(scoped(children.clone()).unwrap_err(), SEVEN);
        assert_eq!(forward(children.clone()).unwrap_err(), SEVEN);
        assert_eq!(resize(children).unwrap_err(), SEVEN);
    }
    let mut nested = sandboxed();
    let mut inner = seven();
    inner["frame"]["parentId"] = json!("SANDBOX");
    nested["childFrames"] = json!([inner]);
    assert_eq!(scoped(vec![nested.clone()]).unwrap_err(), SEVEN);
    assert_eq!(forward(vec![nested]).unwrap_err(), SEVEN);
    let unplaceable_seven = child("SEVENNULL", "https://seven.sliccy.ai/app", "null");
    assert_eq!(scoped(vec![unplaceable_seven.clone()]).unwrap_err(), SEVEN);
    assert_eq!(forward(vec![unplaceable_seven]).unwrap_err(), SEVEN);
}

#[test]
fn other_frame_faults_keep_the_old_text_and_ordinary_pages_stay_admitted() {
    let mut unloaded = ordinary();
    unloaded["frame"]["loaderId"] = json!("null");
    assert_eq!(scoped(vec![unloaded.clone()]).unwrap_err(), SEVEN);
    assert_eq!(forward(vec![unloaded]).unwrap_err(), SEVEN);
    assert!(scoped(vec![ordinary()]).is_ok());
    assert!(forward(vec![ordinary()]).is_ok());
    assert!(resize(vec![ordinary()]).is_ok());
}

#[test]
fn a_closed_connection_still_names_itself_over_an_unplaceable_frame() {
    let (mut cdp, _) = crest(vec![sandboxed()]);
    cdp.unplaceable.set(true);
    assert_eq!(cdp.document_refusal(), UNPLACEABLE);
    cdp.closed = Some("websocket closed 1006\n".to_string());
    assert_eq!(cdp.document_refusal(), "websocket closed 1006\n");
}

#[test]
fn an_in_process_protected_child_locks_its_page_and_opaque_children_stay_ordinary() {
    let cases = [
        (child("PO", "https://example.test/child", "https://vault.sliccy.ai"), true),
        (seven(), true),
        (child("CB", "about:blank", "null"), false),
        (child("SD", "about:srcdoc", "null"), false),
        (child("DA", "data:text/html,x", "null"), false),
    ];
    for (frame, protected) in cases {
        let id = frame["frame"]["id"].as_str().unwrap().to_string();
        let (mut cdp, session) = crest(vec![frame]);
        assert_eq!(cdp.call("DOM.getDocument", json!({"pierce":true}), Some(&session)).is_err(), protected, "{id}");
        for (method, params) in [("Accessibility.getFullAXTree", json!({})), ("DOM.describeNode", json!({"backendNodeId":1}))] {
            let answer = cdp.call(method, params, Some(&session));
            assert_eq!(answer.is_err_and(|error| error.starts_with("slicc: refused: ")), protected, "{id} {method}");
        }
        let tree = cdp.call("Page.getFrameTree", json!({}), Some(&session)).unwrap().to_string();
        let own = cdp.call("Accessibility.getFullAXTree", json!({"frameId": id}), Some(&session));
        let shot = cdp.call("Page.captureScreenshot", json!({}), Some(&session));
        if protected {
            assert!(!tree.contains("/child") && !tree.contains("/app"), "{id}: {tree}");
            assert!(own.is_err_and(|error| error.starts_with("slicc: refused: ")), "{id}");
            assert!(shot.is_err_and(|error| error.starts_with("slicc: refused: ")), "{id}");
        } else {
            assert!(tree.contains(&format!("\"id\":\"{id}\"")), "{id}: {tree}");
            assert!(shot.is_ok(), "{id}: {shot:?}");
        }
    }
}

#[test]
fn an_unproven_child_does_not_lock_the_verified_root_or_authorize_the_child() {
    for (url, origin, loader) in [("about:srcdoc", "", "LC"), ("about:srcdoc", "://", "LC"), ("", "", "")] {
        let mut frame = child("CHILD", url, origin);
        frame["frame"]["loaderId"] = json!(loader);
        let (mut cdp, session) = crest(vec![frame]);
        let until = Instant::now() + super::DOCUMENT_CHECK;
        let proof = cdp.prepare("Runtime.evaluate", &json!({"expression":"document.title"}), Some(&session), until).unwrap();
        assert!(proof.iter().any(|(_, state)| state.frames.contains_key("T") && !state.frames.contains_key("CHILD")));
        assert!(cdp.call("Page.createIsolatedWorld", json!({"frameId":"CHILD"}), Some(&session)).is_err_and(|error| error.starts_with("slicc: refused:")));
        assert!(cdp.call("DOM.getDocument", json!({"pierce":true}), Some(&session)).is_err());
        assert!(!cdp.is_protected_target("T") && !cdp.is_protected_target("CHILD"));
    }
}

#[test]
fn context_origin_proof_is_required_at_every_frame_depth() {
    let mut parent = ordinary();
    let mut inner = child("INNER", "about:blank", "null");
    inner["frame"]["parentId"] = json!("PLAIN");
    parent["childFrames"] = json!([inner]);
    let (mut cdp, session) = crest(vec![parent]);
    let (_, state) = cdp.verify_page_scope_state(Some(&session)).unwrap();
    for frame in ["T", "PLAIN", "INNER"] {
        assert!(state.frames.contains_key(frame));
        let mut proof = super::ContextProof { id:7, frame:frame.into(), loader:Some(state.frames[frame][0].clone()), name:String::new(), origin:String::new(), default:false };
        assert!(!cdp.execution_origin_verified(&session, "T", &state, &proof));
        cdp.created_contexts.insert((session.clone(), 7));
        assert!(cdp.execution_origin_verified(&session, "T", &state, &proof));
        proof.origin = "null".into();
        assert!(!cdp.execution_origin_verified(&session, "T", &state, &proof));
        proof.default = true;
        assert!(!cdp.execution_origin_verified(&session, "T", &state, &proof));
        cdp.created_contexts.remove(&(session.clone(), 7));
    }
}

#[test]
fn traversal_requires_typed_positive_placement_and_does_not_unlock_content() {
    let (mut cdp, session) = crest(vec![seven()]);
    assert!(matches!(cdp.eval_attach_placement(&session, "SEVEN", "T", "LSEVEN").unwrap(), super::FramePlacement::WithheldOwnOrigin));
    assert!(matches!(cdp.eval_attach_placement(&session, "SEVEN", "T", "OLD").unwrap(), super::FramePlacement::Unverified));
    assert!(cdp.call("DOM.getDocument", json!({}), Some(&session)).is_err());
}

#[test]
fn g2r6_origin_probe_preserves_ordinary_events() {
    let (mut cdp, session) = crest(Vec::new());
    cdp.origin_probing = true;
    cdp.absorb(json!({"sessionId":session,"method":"Log.entryAdded","params":{}}));
    cdp.origin_probing = false;
    cdp.flush_probe_events();
    assert!(cdp.events().iter().any(|event| event["method"] == "Log.entryAdded"));
}

#[test]
fn g2r5_queued_pause_checks_blocked_before_release() {
    let (mut cdp, session) = crest(Vec::new());
    cdp.paused.push_back(super::Paused { session_id:session.clone(), ..Default::default() });
    cdp.blocked.insert(session.clone());
    assert!(cdp.next_paused(Some(&session), std::time::Duration::ZERO).is_err());
}

#[test]
fn g2_events_of_an_abandoned_protected_target_are_dropped() {
    let (mut cdp, session) = crest(Vec::new());
    cdp.absorb(json!({"sessionId":session,"method":"Log.entryAdded","params":{}}));
    assert!(cdp.events().iter().any(|event| event["method"] == "Log.entryAdded"));
    cdp.abandoned.insert("T".into());
    cdp.protected_targets.insert("T".into());
    let before = cdp.events().len();
    cdp.absorb(json!({"sessionId":session,"method":"Log.entryAdded","params":{}}));
    assert!(!cdp.events()[before..].iter().any(|event| event["method"] == "Log.entryAdded"));
}

fn sandbox_peer() -> (Cdp, String, Rc<RefCell<Script>>) {
    let script = Rc::new(RefCell::new(Script {
        children:vec![child("SB", "about:blank", "://")], contexts:vec![("T", "https://ordinary.test"), ("SB", "://")], ..Default::default()
    }));
    let (cdp, session) = scripted(script.clone());
    (cdp, session, script)
}

#[test]
fn a_retained_child_positive_survives_opaque_replay_until_the_loader_changes() {
    for tree_only in [false, true] {
        let (mut cdp, session, script) = sandbox_peer();
        let read = |cdp: &mut Cdp| cdp.call("DOM.getDocument", json!({}), Some(&session));
        assert!(read(&mut cdp).is_ok());
        let guard = cdp.guards["T"].clone();
        if tree_only { script.borrow_mut().children[0]["frame"]["securityOrigin"] = json!("https://vault.sliccy.ai"); }
        else { cdp.absorb(context_event(&guard, 17, "SB", "https://seven.sliccy.ai")); }
        assert_eq!(read(&mut cdp).unwrap_err(), SEVEN);
        script.borrow_mut().children[0]["frame"]["securityOrigin"] = json!("://");
        script.borrow_mut().children[0]["frame"]["loaderId"] = json!("UNCONFIRMED");
        cdp.raw_call("Page.getFrameTree", json!({}), Some(&session), super::DOCUMENT_CHECK).unwrap();
        script.borrow_mut().children[0]["frame"]["loaderId"] = json!("LSB");
        cdp.absorb(json!({"sessionId":guard,"method":"Runtime.executionContextsCleared","params":{}}));
        assert_eq!(read(&mut cdp).unwrap_err(), SEVEN);
        assert!(cdp.context_proofs.values().any(|proof| proof.frame == "SB" && proof.origin == "://"));
        script.borrow_mut().fail_enable = true;
        assert!(read(&mut cdp).is_err());
        assert!(script.borrow().failed_replies > 0);
        script.borrow_mut().fail_enable = false;
        script.borrow_mut().contexts.clear();
        assert_eq!(read(&mut cdp).unwrap_err(), SEVEN);
        script.borrow_mut().contexts.push(("SB", "://"));
        script.borrow_mut().children[0]["frame"]["loaderId"] = json!("NEW");
        assert!(read(&mut cdp).is_ok());
    }
}

#[test]
fn a_protected_default_context_invalidates_the_pending_execution_reply() {
    for origin in ["://", "https://vault.sliccy.ai"] {
        let (mut cdp, session, script) = sandbox_peer();
        script.borrow_mut().during_call = Some(context_event(&cdp.guards["T"], 19, "SB", origin));
        cdp.worlds.reply(&session, "Runtime.evaluate", &json!({"result":{"type":"object","objectId":"fixture"}}));
        let answer = cdp.call("Runtime.callFunctionOn", json!({"objectId":"fixture","functionDeclaration":"function(){}"}), Some(&session));
        assert_eq!(script.borrow().forwarded, 1);
        if origin == "://" { assert!(answer.is_ok()); } else { assert_eq!(answer.unwrap_err(), SEVEN); }
    }
}

#[test]
fn an_exposed_context_selector_still_needs_its_own_placeable_child() {
    for origin in ["://", "null", "https://ordinary.test"] {
        let (mut cdp, session) = peer(vec![child("SB", "about:srcdoc", "://")], vec![("T", "https://ordinary.test"), ("SB", origin)]);
        cdp.call("Runtime.enable", json!({}), Some(&session)).unwrap();
        cdp.call("DOM.getDocument", json!({}), Some(&session)).unwrap();
        for selector in [json!({"contextId":2}), json!({"uniqueContextId":"SB-2"})] {
            let mut params = selector;
            params["expression"] = json!("1");
            assert!(cdp.worlds.reason(&session, "Runtime.evaluate", &params).is_none());
            let answer = cdp.call("Runtime.evaluate", params, Some(&session));
            if origin == "https://ordinary.test" { assert!(answer.is_ok(), "{answer:?}"); }
            else { assert!(answer.is_err(), "{origin}"); }
        }
    }
}

#[test]
fn a_failed_replay_does_not_admit_the_page() {
    let (mut cdp, session, script) = sandbox_peer();
    let guard = cdp.guards["T"].clone();
    script.borrow_mut().fail_enable = true;
    cdp.absorb(json!({"sessionId":guard,"method":"Runtime.executionContextsCleared","params":{}}));
    assert!(cdp.call("DOM.getDocument", json!({}), Some(&session)).is_err());
    assert!(script.borrow().failed_replies > 0);
}

#[test]
fn page_only_admission_is_not_previous_document_history_or_failed_origin_proof() {
    let (mut cdp, session, script) = sandbox_peer();
    let read = |cdp: &mut Cdp| cdp.call("DOM.getDocument", json!({}), Some(&session));
    read(&mut cdp).unwrap();
    assert_eq!(cdp.frames["SB"][1], "://");
    assert!(!cdp.frame_decisions.contains_key("SB"));
    script.borrow_mut().children[0]["frame"]["unreachableUrl"] = json!("https://ordinary.test/gone");
    assert_eq!(read(&mut cdp).unwrap_err(), UNPLACEABLE);
    script.borrow_mut().children[0]["frame"]["url"] = json!("chrome-error://chromewebdata/");
    assert_eq!(read(&mut cdp).unwrap_err(), UNPLACEABLE);
    assert!(!cdp.frame_decisions.contains_key("SB"));
}

#[test]
fn an_initial_blank_loader_is_not_a_lost_loader() {
    let script = Rc::new(RefCell::new(Script::default()));
    let (mut cdp, session) = scripted(script.clone());
    let mut initial = child("SB", "about:blank", "://");
    initial["frame"]["loaderId"] = json!("");
    script.borrow_mut().children.push(initial);
    script.borrow_mut().contexts.push(("SB", "://"));
    let read = |cdp: &mut Cdp| cdp.call("DOM.getDocument", json!({}), Some(&session));
    read(&mut cdp).unwrap();
    script.borrow_mut().children[0]["frame"]["loaderId"] = json!("LSB");
    read(&mut cdp).unwrap();
    script.borrow_mut().children[0]["frame"]["loaderId"] = json!("");
    assert!(read(&mut cdp).is_err());
    assert_eq!(cdp.document_versions[&("T".to_string(), "SB".to_string())], "LSB");
}

#[test]
fn opaque_default_contexts_admit_page_reads_but_known_protected_frames_lock() {
    let surfaces = [
        ("DOM.getDocument", json!({})),
        ("DOM.getDocument", json!({"pierce":true})),
        ("Page.captureScreenshot", json!({})),
        ("Page.printToPDF", json!({})),
        ("CSS.getComputedStyleForNode", json!({"nodeId":1})),
        ("DOM.getDocument", json!({"depth":-1})),
        ("Input.dispatchMouseEvent", json!({"type":"mouseMoved","x":1,"y":1})),
        ("Accessibility.getFullAXTree", json!({})),
        ("DOMSnapshot.captureSnapshot", json!({"computedStyles":[]})),
        ("Page.getFrameTree", json!({})),
    ];
    let page = ("T", "https://ordinary.test");
    for url in ["about:blank", "about:srcdoc"] {
        let sandboxed = || child("SB", url, "://");
        let cases: Vec<(Vec<Value>, Vec<(&str, &str)>, Option<&str>)> = vec![
            (vec![sandboxed()], vec![page, ("SB", "://")], None),
            (vec![sandboxed()], vec![page, ("SB", "null")], None),
            (vec![sandboxed()], vec![page, ("SB", "://"), ("SB", "null")], None),
            (vec![sandboxed()], vec![page, ("SB", "https://ordinary.test")], None),
            (vec![sandboxed(), ordinary()], vec![page, ("SB", "://")], None),
            (vec![sandboxed()], vec![page], Some(UNPLACEABLE)),
            (vec![sandboxed()], vec![page, ("SB", "")], Some(UNPLACEABLE)),
            (vec![sandboxed()], vec![page, ("SB", "://"), ("SB", "")], Some(UNPLACEABLE)),
            (vec![sandboxed()], vec![page, ("SB", "https://seven.sliccy.ai")], Some(SEVEN)),
            (vec![sandboxed()], vec![page, ("SB", "://"), ("SB", "https://seven.sliccy.ai")], Some(SEVEN)),
            (vec![sandboxed()], vec![page, ("SB", "https://seven.sliccy.ai"), ("SB", "://")], Some(SEVEN)),
            (vec![sandboxed()], vec![page, ("SB", "https://vault.sliccy.ai"), ("SB", "null")], Some(SEVEN)),
            (vec![sandboxed()], vec![page, ("SB", "null"), ("SB", "https://vault.sliccy.ai")], Some(SEVEN)),
            (vec![child("SB", "blob:https://vault.sliccy.ai/id", "://")], vec![page, ("SB", "://")], Some(SEVEN)),
            (vec![child("SB", url, "https://seven.sliccy.ai")], vec![page, ("SB", "://")], Some(SEVEN)),
            (vec![sandboxed(), seven()], vec![page, ("SB", "://")], Some(SEVEN)),
        ];
        for (children, contexts, refused) in cases {
            let label = format!("{url} {contexts:?} {}", children.len());
            for (method, params) in &surfaces {
                let (mut cdp, session) = peer(children.clone(), contexts.clone());
                let answer = cdp.call(method, params.clone(), Some(&session));
                match (refused, method) {
                    (Some(_), &"Page.getFrameTree") => assert!(answer.is_ok(), "{label} {method}: {answer:?}"),
                    (Some(text), _) => assert_eq!(answer.unwrap_err(), text, "{label} {method}"),
                    (None, _) => assert!(answer.is_ok(), "{label} {method}: {answer:?}"),
                }
            }
            let (mut cdp, session) = peer(children.clone(), contexts.clone());
            assert_eq!(cdp.bring_forward(&session).err().as_deref(), refused, "{label}");
            let (mut cdp, session) = peer(children, contexts);
            let until = Instant::now() + super::DOCUMENT_CHECK;
            let proof = cdp.prepare("Runtime.evaluate", &json!({"expression":"document.title"}), Some(&session), until);
            if refused == Some(SEVEN) { assert_eq!(proof.unwrap_err(), SEVEN, "{label}"); }
            else { assert!(proof.unwrap().iter().any(|(_, state)| state.frames.contains_key("T")), "{label}"); }
        }
    }
}
