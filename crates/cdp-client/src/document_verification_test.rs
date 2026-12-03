use super::*;
use super::super::Transport;
use std::time::Instant;

struct Unused;

impl Transport for Unused {
    fn send_text(&mut self, _: &str) -> Result<(), String> { panic!("unexpected transport call") }
    fn recv_text(&mut self, _: Instant) -> Result<Option<String>, String> { panic!("unexpected transport read") }
}

fn client() -> Cdp { Cdp::from_transport(Box::new(Unused)) }

fn bounds_node(id: &str) -> Value {
    let mut node = json!({"frame":{"id":id,"loaderId":"L","url":"https://ordinary.test/","securityOrigin":"https://ordinary.test"}});
    node["frame"]["id"] = json!(id);
    node
}

fn bounds_chain(depth: usize) -> Value {
    let mut node = bounds_node(&format!("D{depth}"));
    for level in (1..depth).rev() {
        let mut parent = bounds_node(&format!("D{level}"));
        parent["childFrames"] = json!([node]);
        node = parent;
    }
    json!({"frameTree":node})
}

fn bounds_fan(children: usize) -> Value {
    let mut root = bounds_node("ROOT");
    root["childFrames"] = Value::Array((0..children).map(|index| bounds_node(&format!("W{index}"))).collect());
    json!({"frameTree":root})
}

#[test]
fn tree_bounds_accept_the_limit_and_refuse_one_past_it() {
    assert!(tree_bounded(&bounds_chain(MAX_TREE_DEPTH)["frameTree"]));
    assert!(!tree_bounded(&bounds_chain(MAX_TREE_DEPTH + 1)["frameTree"]));
    assert!(tree_bounded(&bounds_fan(MAX_TREE_NODES - 1)["frameTree"]));
    assert!(!tree_bounded(&bounds_fan(MAX_TREE_NODES)["frameTree"]));
}

#[test]
fn deep_or_wide_frame_trees_are_refused_instead_of_walked() {
    let cdp = client();
    let deep = bounds_chain(MAX_TREE_DEPTH + 1);
    let deepest = format!("D{}", MAX_TREE_DEPTH + 1);
    assert!(!cdp.document_tree_verified(&deep, None));
    assert!(!cdp.document_tree_verified(&deep, Some(&deepest)));
    assert!(Cdp::document_frame(&deep["frameTree"], &deepest).is_none());
    let wide = bounds_fan(MAX_TREE_NODES);
    assert!(!cdp.document_tree_verified(&wide, None));
    assert!(Cdp::document_frame(&wide["frameTree"], "W0").is_none());
    let ok = bounds_chain(MAX_TREE_DEPTH);
    assert!(cdp.document_tree_verified(&ok, Some(&format!("D{MAX_TREE_DEPTH}"))));
    assert!(Cdp::document_frame(&ok["frameTree"], &format!("D{MAX_TREE_DEPTH}")).is_some());
}

#[test]
fn the_selected_document_is_judged_by_its_own_fields_and_never_by_its_ancestors() {
    let mut cdp = client();
    cdp.protect_origins(&["https://catalog.ordinary.test"]);
    let ordinary = bounds_chain(3);
    assert!(cdp.document_tree_verified(&ordinary, Some("D3")));
    let selected = "/frameTree/childFrames/0/childFrames/0/frame";
    for path in ["/frameTree/frame", "/frameTree/childFrames/0/frame", selected] {
        for url in ["https://seven.sliccy.ai/", "https://vault.sliccy.ai/", "https://catalog.ordinary.test/", "chrome-extension://extension/page", "chrome-error://chromewebdata/", "about:srcdoc", "data:text/html,x"] {
            let mut tree = ordinary.clone();
            let frame = tree.pointer_mut(path).unwrap();
            frame["url"] = json!(url);
            frame["securityOrigin"] = json!(url::Url::parse(url).unwrap().origin().ascii_serialization());
            assert_eq!(cdp.document_tree_verified(&tree, Some("D3")), path != selected, "{path}: {url}");
        }
        for (key, value) in [("url", ""), ("url", "unknown"), ("id", ""), ("loaderId", ""), ("securityOrigin", "https://different.test"), ("unreachableUrl", "https://ordinary.test/")] {
            let mut tree = ordinary.clone();
            tree.pointer_mut(path).unwrap()[key] = json!(value);
            assert_eq!(cdp.document_tree_verified(&tree, Some("D3")), path != selected, "{path}: {key}");
        }
    }
    assert!(!cdp.document_tree_verified(&ordinary, Some("missing")));
}

#[test]
fn route_attestation_keeps_missing_failed_and_malformed_evidence_closed() {
    for version in [json!({"slicc":{"route":"link"}}), json!({"slicc":{"route":""}}), json!({"slicc":{"route":{"kind":"bios"}}}), json!({"slicc":{"route":false}}), json!({"slicc":false}), json!([])] {
        assert!(Cdp::document_version_attested(Ok(version.clone())), "{version}");
    }
    assert!(Cdp::document_version_attested(Err("unavailable".into())));
    for version in [json!({}), json!({"slicc":null}), json!({"slicc":{}}), json!({"slicc":{"route":{}}})] {
        assert!(!Cdp::document_version_attested(Ok(version.clone())), "{version}");
    }
}

const INSTALL: &str = "Page.addScriptToEvaluateOnNewDocument";

struct Wire {
    sent: std::rc::Rc<std::cell::RefCell<Vec<Value>>>,
    inbox: std::collections::VecDeque<String>,
    during: (&'static str, Vec<Value>),
    replies: std::collections::VecDeque<(Value, Option<Value>)>,
}

impl Transport for Wire {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let command: Value = serde_json::from_str(text).unwrap();
        self.sent.borrow_mut().push(command.clone());
        if command["method"] == self.during.0 {
            for event in self.during.1.drain(..) { self.inbox.push_back(event.to_string()); }
        }
        let result = if let Some((reply, event)) = self.replies.pop_front() {
            if let Some(event) = event { self.inbox.push_back(event.to_string()); }
            reply
        } else if command["method"] == "Page.getFrameTree" {
            attach_tree()
        } else if command["method"] == INSTALL { json!({"identifier":"1"}) } else { json!({}) };
        self.inbox.push_back(json!({"id":command["id"],"sessionId":command["sessionId"],"result":result}).to_string());
        Ok(())
    }

    fn recv_text(&mut self, _: Instant) -> Result<Option<String>, String> { Ok(self.inbox.pop_front()) }
}

fn attach_child() -> Value {
    json!({"id":"CHILD","parentId":"ROOT","loaderId":"LCHILD","url":"https://ordinary.test/child","securityOrigin":"https://ordinary.test"})
}

fn attach_tree() -> Value {
    json!({"frameTree":{"frame":{"id":"ROOT","loaderId":"LROOT","url":"https://ordinary.test/","securityOrigin":"https://ordinary.test"},"childFrames":[{"frame":attach_child()}]}})
}

fn attach_client(during_tree: Vec<Value>) -> (Cdp, std::rc::Rc<std::cell::RefCell<Vec<Value>>>) {
    client_with_events("Page.getFrameTree", during_tree)
}

fn client_with_events(method: &'static str, events: Vec<Value>) -> (Cdp, std::rc::Rc<std::cell::RefCell<Vec<Value>>>) {
    wire_client(method, events, Default::default())
}

fn wire_client(method: &'static str, events: Vec<Value>, replies: std::collections::VecDeque<(Value, Option<Value>)>) -> (Cdp, std::rc::Rc<std::cell::RefCell<Vec<Value>>>) {
    let sent = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    (Cdp::from_transport(Box::new(Wire { sent: sent.clone(), inbox: Default::default(), during: (method, events), replies })), sent)
}

fn child_committed_during_tree_read() -> Value {
    json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":attach_child()}})
}

fn seal(cdp: &mut Cdp) {
    cdp.guards.insert("PAGE".into(), "PRIVATE".into());
    cdp.guard_sessions.insert("PRIVATE".into());
    cdp.session_targets.insert("PRIVATE".into(), "PAGE".into());
    cdp.session_targets.insert("S".into(), "PAGE".into());
    cdp.documents.insert("PAGE".into(), super::super::MainDocument {
        frame_id: "ROOT".into(),
        loader_id: String::new(),
        proof_frame_id: String::new(),
        proof_loader_id: String::new(),
        url: "chrome-error://chromewebdata/".into(),
        origin: "://".into(),
        unreachable_url: "https://vault.sliccy.ai/".into(),
        navigating: false,
        navigation_url: String::new(),
        previous: false,
        probed: false,
    });
}

fn attach_then_install(cdp: &mut Cdp) -> Result<Value, String> {
    let frame = cdp.eval_attach_document("S", "CHILD")?;
    cdp.raw_call(INSTALL, json!({"source":"globalThis.__slicc_eval_attach = true","runImmediately":false}), Some("S"), std::time::Duration::from_secs(1))?;
    Ok(frame)
}

fn methods(sent: &std::rc::Rc<std::cell::RefCell<Vec<Value>>>) -> Vec<String> {
    sent.borrow().iter().filter_map(|command| command["method"].as_str().map(str::to_string)).collect()
}

fn assert_refused_and_uninstalled(cdp: &mut Cdp, sent: &std::rc::Rc<std::cell::RefCell<Vec<Value>>>, case: &str) {
    let refused = attach_then_install(cdp).unwrap_err();
    assert!(refused.starts_with("slicc: refused:"), "{case}: {refused}");
    let methods = methods(sent);
    assert!(methods.iter().all(|method| matches!(method.as_str(), "Page.getFrameTree" | "Target.getTargetInfo")), "{case}: {methods:?}");
    assert!(methods.iter().any(|method| method == "Page.getFrameTree"), "{case}: {methods:?}");
}

#[test]
fn eval_attach_refuses_when_the_frame_epoch_moves_during_the_tree_read() {
    let (mut cdp, sent) = attach_client(vec![child_committed_during_tree_read()]);
    assert!(!cdp.content_blocked("S"));
    assert_refused_and_uninstalled(&mut cdp, &sent, "epoch");
    assert!(!cdp.content_blocked("S"));
}

#[test]
fn eval_attach_refuses_a_content_blocked_target_with_a_stable_epoch() {
    let (mut cdp, sent) = attach_client(Vec::new());
    seal(&mut cdp);
    assert!(cdp.content_blocked("S") && !cdp.session_blocked("S"));
    assert_refused_and_uninstalled(&mut cdp, &sent, "sealed");
    for (case, block) in [("blocked", (|cdp: &mut Cdp| { cdp.blocked.insert("S".into()); }) as fn(&mut Cdp)), ("guard", |cdp: &mut Cdp| { cdp.guard_sessions.insert("S".into()); })] {
        let (mut cdp, sent) = attach_client(Vec::new());
        block(&mut cdp);
        assert!(cdp.content_blocked("S"), "{case}");
        let refused = attach_then_install(&mut cdp).unwrap_err();
        assert!(refused.starts_with("slicc: refused:"), "{case}: {refused}");
        assert!(!methods(&sent).iter().any(|method| method == INSTALL), "{case}");
    }
}

#[test]
fn eval_attach_refuses_when_the_epoch_moves_and_the_target_is_content_blocked() {
    let (mut cdp, sent) = attach_client(vec![child_committed_during_tree_read()]);
    seal(&mut cdp);
    assert_refused_and_uninstalled(&mut cdp, &sent, "both");
}

#[test]
fn eval_attach_replays_only_for_a_committed_ordinary_root_with_the_requested_loader() {
    let load = json!({"sessionId":"S","method":"Page.loadEventFired","params":{"timestamp":1}});
    let (mut cdp, sent) = client_with_events("Runtime.disable", vec![load]);
    cdp.session_targets.insert("S".into(), "PAGE".into());
    cdp.targets.insert("PAGE".into(), json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/"}));
    let quiet = |cdp: &mut Cdp, loader, case| {
        let replay = cdp.eval_attach_replay_contexts("S", loader);
        assert_eq!(replay, Ok(None), "{case}: {:?}", methods(&sent));
        assert!(sent.borrow().is_empty(), "{case}: {:?}", methods(&sent));
    };
    let root = &attach_tree()["frameTree"]["frame"];
    cdp.main_commit("S", root);
    quiet(&mut cdp, "OTHER", "loader mismatch");
    cdp.documents.get_mut("PAGE").unwrap().navigating = true;
    quiet(&mut cdp, "LROOT", "navigating");

    let error = json!({"id":"ROOT","loaderId":"ERR","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":"https://vault.sliccy.ai/"});
    cdp.main_commit("S", &error);
    assert!(cdp.sealed_session("S"));
    quiet(&mut cdp, "ERR", "sealed root");
    cdp.main_commit("S", &json!({"id":"ROOT","loaderId":"BLANK","url":"about:blank","securityOrigin":""}));
    cdp.note_origin_read("PAGE", true, None);
    assert!(cdp.failed_read_session("S"));
    quiet(&mut cdp, "BLANK", "failed origin read");

    cdp.main_commit("S", root);
    let mut child = error;
    child["id"] = json!("CHILD");
    child["parentId"] = json!("ROOT");
    cdp.absorb(json!({"sessionId":"S","method":"Page.frameNavigated","params":{"frame":child}}));
    assert!(!cdp.content_blocked("S") && cdp.sealed_event_session("S"));
    quiet(&mut cdp, "LROOT", "sealed child on ordinary root");
    cdp.absorb(child_committed_during_tree_read());

    let before = cdp.events().len();
    assert_eq!(cdp.eval_attach_replay_contexts("S", "LROOT"), Ok(Some(before + 1)));
    assert_eq!(cdp.events()[before]["method"], "Page.loadEventFired");
    assert_eq!(methods(&sent), ["Runtime.disable", "Runtime.enable"]);
    assert!(sent.borrow().iter().all(|call| call["sessionId"] == "S"));
}

#[test]
fn eval_attach_replay_measures_the_private_tree_while_the_client_has_a_sealed_child() {
    let mut sealed = attach_tree();
    let frame = &mut sealed["frameTree"]["childFrames"][0]["frame"];
    frame["url"] = json!("chrome-error://chromewebdata/");
    frame["securityOrigin"] = json!("://");
    frame["unreachableUrl"] = json!("https://vault.sliccy.ai/");
    let child_commit = json!({"sessionId":"OOP","method":"Page.frameNavigated","params":{"frame":frame}});
    let omitted = json!({"frameTree":{"frame":sealed["frameTree"]["frame"]}});
    let mut listed = sealed.clone();
    listed["frameTree"]["childFrames"][0]["frame"]["unreachableUrl"] = json!("https://ordinary.test/missing");
    let page = json!({"targetId":"PAGE","type":"page","url":"https://ordinary.test/"});
    let sibling = json!({"targetId":"SIBLING","parentFrameId":"ROOT","type":"iframe","url":"https://ordinary.test/"});
    let replies = [
        (json!({"targetInfos":[page,sibling]}), None),
        (listed, None),
        (json!({"frameTree":bounds_node("SIBLING")}), Some(child_commit.clone())),
        (json!({"targetInfos":[page]}), None),
        (omitted, None),
    ];
    let (mut cdp, sent) = wire_client("", Vec::new(), replies.into());
    cdp.targets.insert("PAGE".into(), page);
    cdp.targets.insert("SIBLING".into(), sibling);
    cdp.page_scope_owners.insert("ROOT".into(), "PAGE".into());
    cdp.session_targets.insert("S".into(), "PAGE".into());
    cdp.session_targets.insert("OOP".into(), "CHILD".into());
    cdp.guards.insert("SIBLING".into(), "GS".into());
    cdp.guard_sessions.insert("GS".into());
    cdp.guards.insert("PAGE".into(), "G".into());
    cdp.guard_sessions.insert("G".into());
    cdp.main_commit("G", &sealed["frameTree"]["frame"]);
    cdp.absorb(child_commit);
    cdp.record_frames(&sealed, "S");
    cdp.runtime_preparing = true;
    for present in [true, false] {
        cdp.runtime_probe.clear();
        assert!(cdp.frame_verified("ROOT") && cdp.sealed_event_session("S"));
        assert!(cdp.sealed_children.contains_key("CHILD"));
        let replay = cdp.eval_attach_replay_contexts("S", "LROOT").unwrap();
        assert!(cdp.runtime_probe.iter().any(|p| p["category"] == "page-proof-complete"));
        assert_eq!(cdp.eval_attach_committed_root("S", "LROOT"), Some("ROOT"));
        assert_eq!(replay, (!present).then_some(cdp.events().len()));
        let commands = sent.take();
        let observed: Vec<_> = commands.iter().map(|c| (c["method"].as_str().unwrap(), c["sessionId"].as_str())).collect();
        let mut expected = vec![("Target.getTargets", None), ("Page.getFrameTree", Some("G"))];
        if present { expected.push(("Page.getFrameTree", Some("GS"))); }
        else { expected.extend([("Runtime.disable", Some("S")), ("Runtime.enable", Some("S"))]); }
        assert_eq!(observed, expected);
    }
}

fn commit_frame(cdp: &mut Cdp, session: &str, frame: &Value) {
    cdp.absorb(json!({"sessionId":session,"method":"Page.frameNavigated","params":{"frame":frame}}));
}

fn private_tree(cdp: &mut Cdp, tree: &Value) -> Result<(), String> {
    cdp.confirm_child_retirements("G", tree);
    cdp.verify_document_order(tree, Some("G"))
}

fn missing_sealed_child_after_root_change() -> (Cdp, Value, Value) {
    let (mut cdp, _) = client_with_events("", Vec::new());
    cdp.session_targets.insert("S".into(), "PAGE".into());
    cdp.guards.insert("PAGE".into(), "G".into());
    cdp.guard_sessions.insert("G".into());
    let root = bounds_node("ROOT")["frame"].clone();
    let mut next = root.clone();
    next["loaderId"] = json!("NEXT");
    let child = json!({"id":"CHILD","parentId":"ROOT","loaderId":"ERR","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":"https://vault.sliccy.ai/"});
    let fresh = json!({"frameTree":{"frame":next}});
    commit_frame(&mut cdp, "S", &root);
    commit_frame(&mut cdp, "G", &next);
    commit_frame(&mut cdp, "S", &child);
    assert!(private_tree(&mut cdp, &fresh).is_err());
    commit_frame(&mut cdp, "S", &next);
    (cdp, fresh, child)
}

#[test]
fn missing_sealed_child_needs_a_replacement_on_its_own_stream_and_the_current_private_tree() {
    let (mut cdp, fresh, child) = missing_sealed_child_after_root_change();
    let key = ("PAGE".into(), "S".into(), "CHILD".into());
    let mut present = fresh.clone();
    present["frameTree"]["childFrames"] = json!([{"frame":child}]);
    private_tree(&mut cdp, &present).unwrap();
    assert!(cdp.unchecked_documents.contains_key(&key));
    assert!(private_tree(&mut cdp, &fresh).is_err());
    assert!(cdp.unchecked_documents.contains_key(&key));
    commit_frame(&mut cdp, "S", &child);
    commit_frame(&mut cdp, "S", &fresh["frameTree"]["frame"]);
    assert!(private_tree(&mut cdp, &fresh).is_err());
    cdp.absorb(json!({"sessionId":"S","method":"Page.frameDetached","params":{"frameId":"CHILD","reason":"remove"}}));
    private_tree(&mut cdp, &fresh).unwrap();
}

#[test]
fn missing_sealed_child_with_a_live_iframe_owner_is_not_retired_on_root_change() {
    for target in ["CHILD", "IFRAME"] {
        let (mut cdp, fresh, _) = missing_sealed_child_after_root_change();
        cdp.absorb(json!({"method":"Target.targetCreated","params":{"targetInfo":{"targetId":target,"type":"iframe","parentFrameId":"ROOT","url":"https://ordinary.test/"}}}));
        if target != "CHILD" { cdp.iframe_own_frames.insert("CHILD".into(), target.into()); }
        assert!(private_tree(&mut cdp, &fresh).is_err(), "live {target}");
        cdp.absorb(json!({"method":"Target.targetDestroyed","params":{"targetId":target}}));
        private_tree(&mut cdp, &fresh).unwrap();
    }
}

#[test]
fn a_peer_remove_receipt_cannot_retire_a_sealed_child_that_is_still_present() {
    for presence in ["tree", "target", "alias"] {
        let (mut cdp, fresh, child) = missing_sealed_child_after_root_change();
        commit_frame(&mut cdp, "S", &child);
        cdp.absorb(json!({"sessionId":"G","method":"Page.frameDetached","params":{"frameId":"CHILD","reason":"remove"}}));
        cdp.confirm_child_retirements("S", &fresh);
        let key = ("PAGE".into(), "S".into(), "CHILD".into());
        assert!(cdp.unchecked_documents[&key].retirement.is_some());
        if presence == "tree" {
            let mut present = fresh.clone();
            present["frameTree"]["childFrames"] = json!([{"frame":child}]);
            private_tree(&mut cdp, &present).unwrap();
        } else {
            let target = if presence == "target" { "CHILD" } else { "OOPIF" };
            cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":{"targetId":target,"type":"iframe","parentFrameId":"ROOT","url":"https://ordinary.test/"}}}));
            if presence == "alias" { cdp.note_iframe_own_frame(target, "CHILD"); }
        }
        assert!(private_tree(&mut cdp, &fresh).is_err(), "{presence}");
        assert!(cdp.unchecked_documents.contains_key(&key));
    }
}

#[test]
fn private_child_commit_after_peer_removal_survives_a_private_omission() {
    let (mut cdp, fresh, child) = missing_sealed_child_after_root_change();
    cdp.absorb(json!({"sessionId":"S","method":"Page.frameDetached","params":{"frameId":"CHILD","reason":"remove"}}));
    commit_frame(&mut cdp, "G", &child);
    assert!(private_tree(&mut cdp, &fresh).is_err());
    assert!(cdp.unchecked_documents.contains_key(&("PAGE".into(), "G".into(), "CHILD".into())));
    assert!(cdp.document_locked("S"));
}

#[test]
fn a_private_listing_of_another_child_loader_does_not_cancel_the_root_change() {
    let (mut cdp, fresh, mut child) = missing_sealed_child_after_root_change();
    child["loaderId"] = json!("REPLACED");
    let mut present = fresh.clone();
    present["frameTree"]["childFrames"] = json!([{"frame":child}]);
    assert!(private_tree(&mut cdp, &present).is_err());
    private_tree(&mut cdp, &fresh).unwrap();
}

#[test]
fn eval_attach_installs_when_the_epoch_is_stable_and_the_target_is_not_blocked() {
    let (mut cdp, sent) = attach_client(Vec::new());
    let frame = attach_then_install(&mut cdp).unwrap();
    assert_eq!(frame, attach_child());
    assert_eq!(methods(&sent), ["Page.getFrameTree", INSTALL]);
}
