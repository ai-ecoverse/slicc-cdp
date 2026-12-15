use super::{Cdp, Transport, UNPLACEABLE};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::time::Instant;

const SEVEN: &str = "slicc: refused: target is on seven's origin\n";

struct Crest {
    inbox: VecDeque<String>,
    children: Vec<Value>,
    attached: usize,
}

impl Transport for Crest {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(text).unwrap();
        let result = match call["method"].as_str().unwrap() {
            "Target.attachToTarget" => {
                self.attached += 1;
                json!({ "sessionId": format!("S{}", self.attached) })
            }
            "Target.getTargetInfo" => json!({ "targetInfo": page() }),
            "Target.getTargets" => json!({ "targetInfos": [page()] }),
            "Page.getFrameTree" => json!({ "frameTree": {
                "frame": { "id": "T", "loaderId": "L", "url": "https://ordinary.test/", "securityOrigin": "https://ordinary.test" },
                "childFrames": self.children,
            } }),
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
    let mut cdp = Cdp::from_transport(Box::new(Crest { inbox: VecDeque::new(), children, attached: 0 }));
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
        let mut proof = super::ContextProof { id:7, frame:frame.into(), loader:Some(state.frames[frame][0].clone()), name:String::new(), origin:String::new(), default:false, generation:1 };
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
    cdp.paused.push_back(cdp.stamp_pause(super::Paused { session_id:session.clone(), ..Default::default() }));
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
