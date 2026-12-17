const FRESH_MARKS: [&str; 4] = ["FRESHPATH", "FRESHTOKEN", "FRESHQUERY", "FRESHFRAGMENT"];

fn fresh_failed_urls() -> [(&'static str, &'static str); 3] {
    [
        ("https://seven.sliccy.ai/os/FRESHPATH?token=FRESHTOKEN&q=FRESHQUERY#FRESHFRAGMENT", "https://seven.sliccy.ai"),
        ("https://user:FRESHTOKEN@vault.sliccy.ai/FRESHPATH/?FRESHQUERY#FRESHFRAGMENT", "https://vault.sliccy.ai"),
        ("http://[FRESHPATH?FRESHTOKEN#FRESHFRAGMENT", ""),
    ]
}

fn fresh_error_tree(loader: &str, failed: &str) -> Value {
    let mut frame = own_error_frame(loader, failed);
    frame["name"] = json!("FRESHTOKEN");
    frame["securityOriginDetails"] = json!({"isLocalhost":false});
    frame["gatedAPIFeatures"] = json!([]);
    frame["adFrameStatus"] = json!({"adFrameType":"none","explanations":["FRESHTOKEN"]});
    frame["domainAndRegistry"] = json!("FRESHPATH.sliccy.ai");
    json!({"frameTree":{"frame":frame,"resources":[
        {"url":failed,"type":"Document","mimeType":"text/html"},
        {"url":"https://seven.sliccy.ai/FRESHPATH.png?token=FRESHTOKEN","type":"Image","mimeType":"image/png"},
        {"url":"https://ordinary.example/app.js?v=FRESHQUERY","type":"Script","mimeType":"text/javascript"}
    ]}})
}

fn assert_fresh_clean(value: &Value, label: &str) {
    let text = value.to_string();
    for mark in FRESH_MARKS { assert!(!text.contains(mark), "{label}: {text}"); }
}

fn leave_tab_on_failed_navigation(failed: &str) -> std::rc::Rc<std::cell::RefCell<PopupState>> {
    let start = own_info("https://example.test/start", "start");
    let state = own_state(start.clone(), PopupFrame::Frame(json!({
        "id":"T","loaderId":"L0","url":"https://example.test/start","securityOrigin":"https://example.test","mimeType":"text/html"
    })));
    let mut first = own_client_from(state.clone(), &start);
    let client = first.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap()["sessionId"].as_str().unwrap().to_string();
    let tree = fresh_error_tree("L1", failed);
    {
        let mut state = state.borrow_mut();
        state.popup = own_info(failed, "blocked");
        state.frame = PopupFrame::Tree(tree.clone());
    }
    let guard = first.guards["T"].clone();
    first.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":own_info(failed, "blocked")}}));
    for session in [guard.as_str(), client.as_str()] {
        first.absorb(json!({"method":"Page.frameNavigated","sessionId":session,"params":{"frame":tree["frameTree"]["frame"],"type":"Navigation"}}));
    }
    assert!(first.sealed_session(&client), "{failed}");
    drop(first);
    state.borrow_mut().sessions.clear();
    state
}

fn fresh_reader(state: &std::rc::Rc<std::cell::RefCell<PopupState>>, failed: &str) -> (Cdp, String) {
    let mut cdp = own_client_from(state.clone(), &own_info(failed, "blocked"));
    let reply = cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap();
    let session = reply["sessionId"].as_str().unwrap().to_string();
    assert!(cdp.sealed_session(&session), "{failed}");
    (cdp, session)
}

#[test]
fn fresh_processes_read_both_trees_of_a_tab_left_on_a_failed_protected_navigation() {
    for (failed, origin) in fresh_failed_urls() {
        let state = leave_tab_on_failed_navigation(failed);
        for method in ["Page.getFrameTree", "Page.getResourceTree"] {
            let (mut cdp, session) = fresh_reader(&state, failed);
            let mark = cdp.events().len();
            let result = cdp.call(method, json!({}), Some(&session)).unwrap_or_else(|e| panic!("{method} {failed}: {e}"));
            let tree = &result["frameTree"];
            assert_eq!(tree["frame"], json!({"id":"T","loaderId":"L1","url":POPUP_ERROR,"securityOrigin":"://","unreachableUrl":origin}), "{method} {failed}");
            let keys: Vec<_> = tree.as_object().unwrap().keys().cloned().collect();
            assert_eq!(keys, if method == "Page.getResourceTree" { vec!["frame", "resources"] } else { vec!["frame"] }, "{method} {failed}");
            if method == "Page.getResourceTree" { assert_eq!(tree["resources"], json!([])); }
            assert_eq!(result.as_object().unwrap().len(), 1, "{result}");
            assert_fresh_clean(&result, method);
            for event in &cdp.events()[mark..] { assert_fresh_clean(event, method); }
            assert!(cdp.sealed_session(&session) && cdp.content_blocked(&session), "{method} {failed}");
            for (read, params) in [("Runtime.evaluate", json!({"expression":"document.body.innerHTML"})), ("DOM.getDocument", json!({})), ("Page.captureScreenshot", json!({}))] {
                let refused = cdp.call(read, params, Some(&session)).unwrap_err();
                assert!(refused.starts_with("slicc: refused:"), "{read} {failed}: {refused}");
                assert!(FRESH_MARKS.iter().all(|mark| !refused.contains(mark)), "{refused}");
            }
        }
    }
}

#[test]
fn a_fresh_tree_read_keeps_its_parameter_and_document_checks() {
    let (failed, _) = fresh_failed_urls()[0];
    let state = leave_tab_on_failed_navigation(failed);
    let tree = fresh_error_tree("L1", failed);
    for method in ["Page.getFrameTree", "Page.getResourceTree"] {
        let (mut cdp, session) = fresh_reader(&state, failed);
        assert_refused(cdp.call(method, json!({"depth":1}), Some(&session)));
        assert!(cdp.call(method, json!({}), Some(&session)).is_ok(), "{method}");
        for (key, value) in [("loaderId", json!("L2")), ("id", json!("OTHER")), ("unreachableUrl", json!("https://vault.sliccy.ai/other")), ("securityOrigin", json!("https://seven.sliccy.ai")), ("url", json!(failed)), ("url", json!("https://example.test/ordinary"))] {
            let (mut cdp, session) = fresh_reader(&state, failed);
            let mut changed = tree.clone();
            changed["frameTree"]["frame"][key] = value;
            state.borrow_mut().frame = PopupFrame::Tree(changed);
            let refused = cdp.call(method, json!({}), Some(&session)).unwrap_err();
            assert!(refused.starts_with("slicc: refused:"), "{method} {key}: {refused}");
            assert!(FRESH_MARKS.iter().all(|mark| !refused.contains(mark)), "{refused}");
            state.borrow_mut().frame = PopupFrame::Tree(tree.clone());
        }
    }
}

fn fresh_state_outcomes() -> Vec<(String, String)> {
    let (failed, _) = fresh_failed_urls()[0];
    let tree = fresh_error_tree("L1", failed);
    let started = |url: &str, loader: &str| json!({"method":"Page.frameStartedNavigating","params":{"frameId":"T","url":url,"loaderId":loader,"navigationType":"differentDocument"}});
    let live = |key: &str, value: Value| { let mut t = tree.clone(); t["frameTree"]["frame"][key] = value; PopupFrame::Tree(t) };
    let cases: Vec<(&str, Option<Value>, Option<PopupFrame>, Option<(&str, Value)>)> = vec![
        ("settled", None, None, None),
        ("pending ordinary navigation", Some(started("https://example.test/next", "L2")), None, None),
        ("pending protected navigation", Some(started("https://vault.sliccy.ai/next", "L2")), None, None),
        ("client navigate in flight", None, None, Some(("Page.navigate", json!({"url":"https://example.test/next"})))),
        ("same loader, other failed URL", None, Some(live("unreachableUrl", json!("https://vault.sliccy.ai/other?FRESHTOKEN"))), None),
        ("same loader, non-opaque origin", None, Some(live("securityOrigin", json!("https://seven.sliccy.ai"))), None),
        ("same loader, ordinary failed URL", None, Some(live("unreachableUrl", json!("https://ordinary.example/FRESHPATH"))), None),
        ("unobserved new loader", None, Some(live("loaderId", json!("L2"))), None),
    ];
    let mut out = Vec::new();
    for (label, event, frame, command) in cases {
        for method in ["Page.getFrameTree", "Page.getResourceTree"] {
            let state = leave_tab_on_failed_navigation(failed);
            let mut cdp = own_client_from(state.clone(), &own_info(failed, "blocked"));
            let session = cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap()["sessionId"].as_str().unwrap().to_string();
            let guard = cdp.guards["T"].clone();
            if let Some(mut event) = event.clone() { event["sessionId"] = json!(guard); cdp.absorb(event); }
            if let Some((name, params)) = command.clone() { let _ = cdp.call(name, params, Some(&session)); }
            if let Some(frame) = frame.clone() { state.borrow_mut().frame = frame; }
            let outcome = match cdp.call(method, json!({}), Some(&session)) {
                Ok(result) => format!("answer {}", result["frameTree"]["frame"]),
                Err(error) if error.starts_with("slicc: refused:") => "refused".to_string(),
                Err(error) => format!("error {error}"),
            };
            for mark in FRESH_MARKS { assert!(!outcome.contains(mark), "{label} {method}: {outcome}"); }
            out.push((format!("{label} / {method}"), outcome));
        }
    }
    out
}

#[test]
fn fresh_tree_reads_answer_or_refuse_each_page_state() {
    let answer = |origin: &str| format!("answer {}", json!({"id":"T","loaderId":"L1","securityOrigin":"://","unreachableUrl":origin,"url":POPUP_ERROR}));
    let expected = [
        ("settled", answer("https://seven.sliccy.ai")),
        ("pending ordinary navigation", "refused".to_string()),
        ("pending protected navigation", "refused".to_string()),
        ("client navigate in flight", answer("https://seven.sliccy.ai")),
        ("same loader, other failed URL", "refused".to_string()),
        ("same loader, non-opaque origin", "refused".to_string()),
        ("same loader, ordinary failed URL", "refused".to_string()),
        ("unobserved new loader", "refused".to_string()),
    ];
    let outcomes = fresh_state_outcomes();
    assert_eq!(outcomes.len(), expected.len() * 2);
    for ((label, outcome), (state, want)) in outcomes.iter().zip(expected.iter().flat_map(|row| [row, row])) {
        assert!(label.starts_with(state), "{label}");
        assert_eq!(outcome, want, "{label}");
    }
}

struct FailingGuardReads {
    peer: Box<dyn Transport>,
    enabled: std::collections::BTreeSet<String>,
    reads: usize,
    fail: Vec<usize>,
    inbox: VecDeque<String>,
}

impl Transport for FailingGuardReads {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(text).unwrap();
        let session = call["sessionId"].as_str().unwrap_or("").to_string();
        if call["method"] == "Runtime.enable" { self.enabled.insert(session.clone()); }
        if call["method"] == "Page.getFrameTree" && self.enabled.contains(&session) {
            self.reads += 1;
            if self.fail.contains(&self.reads) {
                self.inbox.push_back(json!({"id":call["id"],"sessionId":session,"error":{"code":-32000,"message":"FRESHTOKEN read failed"}}).to_string());
                return Ok(());
            }
        }
        self.peer.send_text(text)
    }

    fn recv_text(&mut self, deadline: Instant) -> Result<Option<String>, String> {
        match self.inbox.pop_front() {
            Some(reply) => Ok(Some(reply)),
            None => self.peer.recv_text(deadline),
        }
    }
}

fn reader_with_failing_guard_reads(failed: &str, fail: Vec<usize>) -> (Cdp, String, String) {
    let state = leave_tab_on_failed_navigation(failed);
    let mut cdp = own_client_from(state, &own_info(failed, "blocked"));
    let peer = std::mem::replace(&mut cdp.ws, Box::new(Pending { inbox: VecDeque::new(), answer: |_| vec![] }));
    cdp.ws = Box::new(FailingGuardReads { peer, enabled: std::collections::BTreeSet::new(), reads: 0, fail, inbox: VecDeque::new() });
    let session = cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap()["sessionId"].as_str().unwrap().to_string();
    let guard = cdp.guards["T"].clone();
    (cdp, session, guard)
}

#[test]
fn a_failed_private_read_refuses_without_changing_later_reads() {
    for (failed, origin) in fresh_failed_urls() {
        for method in ["Page.getFrameTree", "Page.getResourceTree"] {
            let (mut cdp, session, _) = reader_with_failing_guard_reads(failed, vec![1]);
            let result = cdp.call(method, json!({}), Some(&session)).unwrap_or_else(|e| panic!("{method} {failed}: {e}"));
            assert_eq!(result["frameTree"]["frame"], json!({"id":"T","loaderId":"L1","url":POPUP_ERROR,"securityOrigin":"://","unreachableUrl":origin}), "{method}");
            assert_fresh_clean(&result, method);
            let (mut cdp, session, _) = reader_with_failing_guard_reads(failed, vec![1, 3]);
            let refused = cdp.call(method, json!({}), Some(&session)).unwrap_err();
            assert!(refused.starts_with("slicc: refused:") && !refused.contains("FRESHTOKEN"), "{refused}");
            assert_eq!(cdp.call(method, json!({}), Some(&session)).unwrap()["frameTree"]["frame"]["unreachableUrl"], origin);
        }
    }
}

struct SplitReplies {
    peer: Box<dyn Transport>,
    client: std::rc::Rc<std::cell::RefCell<Option<(String, Value)>>>,
    inbox: VecDeque<String>,
}

impl Transport for SplitReplies {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(text).unwrap();
        if let Some((session, tree)) = self.client.borrow().as_ref() {
            if call["sessionId"] == session.as_str() && matches!(call["method"].as_str(), Some("Page.getFrameTree" | "Page.getResourceTree")) {
                self.inbox.push_back(json!({"id":call["id"],"sessionId":session,"result":tree}).to_string());
                return Ok(());
            }
        }
        self.peer.send_text(text)
    }

    fn recv_text(&mut self, deadline: Instant) -> Result<Option<String>, String> {
        match self.inbox.pop_front() {
            Some(reply) => Ok(Some(reply)),
            None => self.peer.recv_text(deadline),
        }
    }
}

struct MatrixTab {
    state: std::rc::Rc<std::cell::RefCell<PopupState>>,
    cdp: Cdp,
    session: String,
    guard: String,
    split: std::rc::Rc<std::cell::RefCell<Option<(String, Value)>>>,
}

const MATRIX_ORDINARY_FAILED: &str = "http://ordinary.invalid/FRESHPATH?FRESHQUERY#FRESHFRAGMENT";

fn matrix_fixtures() -> Vec<(&'static str, &'static str)> {
    vec![
        ("seven", fresh_failed_urls()[0].0),
        ("vault credentials", fresh_failed_urls()[1].0),
        ("unparseable", fresh_failed_urls()[2].0),
        ("file", "file:///etc/FRESHPATH?FRESHTOKEN"),
        ("browser settings", "chrome://settings/passwords?FRESHTOKEN"),
        ("extension", "chrome-extension://abcdefghijklmnopabcdefghijklmnop/FRESHPATH.html?FRESHTOKEN"),
        ("about alias", "about:settings"),
        ("view-source", "view-source:https://seven.sliccy.ai/FRESHPATH?FRESHTOKEN"),
        ("normalized origin", "https://SEVEN.sliccy.ai.:8443/private/FRESHPATH?FRESHTOKEN#FRESHFRAGMENT"),
        ("no failed URL", ""),
        ("ordinary failure, sealed child", MATRIX_ORDINARY_FAILED),
        ("sealed root, ordinary child", fresh_failed_urls()[0].0),
    ]
}

fn matrix_tree(fixture: &str, loader: &str, failed: &str) -> Value {
    let mut tree = fresh_error_tree(loader, failed);
    let child = |frame: Value, resources: Value| json!({"frame":frame,"resources":resources});
    match fixture {
        "ordinary failure, sealed child" => {
            tree["frameTree"]["childFrames"] = json!([child(
                json!({"id":"CHILD","parentId":"T","loaderId":"LC","url":POPUP_ERROR,"securityOrigin":"://","unreachableUrl":fresh_failed_urls()[0].0}),
                json!([{"url":"https://seven.sliccy.ai/child.png?FRESHTOKEN","type":"Image","mimeType":"image/png"}]),
            )]);
        }
        "sealed root, ordinary child" => {
            tree["frameTree"]["childFrames"] = json!([child(
                json!({"id":"CHILD","parentId":"T","loaderId":"LC","url":"https://example.test/child","securityOrigin":"https://example.test","name":"FRESHTOKEN"}),
                json!([
                    {"url":"https://example.test/child.js","type":"Script","mimeType":"text/javascript"},
                    {"url":"https://vault.sliccy.ai/asset?FRESHTOKEN","type":"Image","mimeType":"image/png"}
                ]),
            )]);
        }
        _ => {}
    }
    tree
}

fn matrix_tab(fixture: &str, start: &str, failed: &str) -> MatrixTab {
    let info = own_info("https://example.test/start", "start");
    let state = own_state(info.clone(), PopupFrame::Frame(json!({"id":"T","loaderId":"L0","url":"https://example.test/start","securityOrigin":"https://example.test","mimeType":"text/html"})));
    let mut first = own_client_from(state.clone(), &info);
    let first_session = first.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap()["sessionId"].as_str().unwrap().to_string();
    let tree = matrix_tree(fixture, "L1", failed);
    let reported = if failed.is_empty() { POPUP_ERROR } else { failed };
    {
        let mut state = state.borrow_mut();
        state.popup = own_info(reported, "blocked");
        state.frame = PopupFrame::Tree(tree.clone());
    }
    let first_guard = first.guards["T"].clone();
    first.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":own_info(reported, "blocked")}}));
    for peer in [first_guard.as_str(), first_session.as_str()] {
        first.absorb(json!({"method":"Page.frameNavigated","sessionId":peer,"params":{"frame":tree["frameTree"]["frame"],"type":"Navigation"}}));
    }
    let split = std::rc::Rc::new(std::cell::RefCell::new(None));
    if start == "first process" {
        let peer = std::mem::replace(&mut first.ws, Box::new(Pending { inbox: VecDeque::new(), answer: |_| vec![] }));
        first.ws = Box::new(SplitReplies { peer, client: split.clone(), inbox: VecDeque::new() });
        return MatrixTab { state, cdp: first, session: first_session, guard: first_guard, split };
    }
    drop(first);
    state.borrow_mut().sessions.clear();
    let mut cdp = own_client_from(state.clone(), &own_info(reported, "blocked"));
    let fail = if start == "failed attach read" { vec![1] } else { vec![] };
    let peer = std::mem::replace(&mut cdp.ws, Box::new(Pending { inbox: VecDeque::new(), answer: |_| vec![] }));
    let reads = Box::new(FailingGuardReads { peer, enabled: std::collections::BTreeSet::new(), reads: 0, fail, inbox: VecDeque::new() });
    cdp.ws = Box::new(SplitReplies { peer: reads, client: split.clone(), inbox: VecDeque::new() });
    let session = cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap()["sessionId"].as_str().unwrap().to_string();
    let guard = cdp.guards["T"].clone();
    if start == "observed commit" {
        for peer in [guard.clone(), session.clone()] {
            cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":peer,"params":{"frame":tree["frameTree"]["frame"],"type":"Navigation"}}));
        }
    }
    MatrixTab { state, cdp, session, guard, split }
}

enum MatrixStep {
    Guard(Value),
    Client(Value),
    Browser(Value),
    Live(Value),
    Info(Value),
    Both(Value),
    ClientReply(Value),
    NewProcess,
    Forget,
    Read,
}

const MATRIX_EVENTS: [&str; 52] = [
    "baseline",
    "repeated reads",
    "commit, same document",
    "same-document navigation",
    "commit, origin only",
    "commit and live root, origin only",
    "commit, same loader, other failed URL",
    "commit, same loader, ordinary document",
    "commit, no loader",
    "commit, loader null",
    "commit, loader ://",
    "commit, new parent",
    "commit, another root frame",
    "commit, child frame",
    "successor, error page",
    "successor, origin only",
    "successor, ordinary page",
    "successor, empty URL",
    "successor, empty security origin",
    "successor, no failed URL",
    "successor, URL not a string",
    "successor, null security origin",
    "successor, loader null",
    "notice, same document",
    "notice, origin only",
    "notice, other failed URL",
    "notice, no loader",
    "notice, new loader",
    "notice, new parent",
    "frame attached under a new parent",
    "detach, root frame",
    "detach, child frame",
    "crash, private session",
    "crash, browser scope",
    "other observer, contradicting notice",
    "unrelated session commit",
    "session forget",
    "new guard",
    "same loader full change, both observers and live",
    "same loader ordinary document, both observers and live",
    "same loader ordinary failure, both observers and live",
    "new root frame, both observers and live",
    "notice ordinary document and live",
    "origin only, both observers and live",
    "notice and live other failed origin",
    "client-only successor and live",
    "private-only successor and live",
    "client reply full URL over origin-only private read",
    "client reply without failed URL",
    "client reply with other loader",
    "client reply with extra root key",
    "client reply with extra child",
];

fn matrix_steps(event: &str, fixture: &str, failed: &str) -> Vec<MatrixStep> {
    use MatrixStep::*;
    let base = matrix_tree(fixture, "L1", failed)["frameTree"]["frame"].clone();
    let edit = |frame: &Value, changes: &[(&str, Value)]| {
        let mut frame = frame.clone();
        for (key, value) in changes {
            if value.is_null() && *key != "securityOrigin" { frame.as_object_mut().unwrap().remove(*key); } else { frame[*key] = value.clone(); }
        }
        frame
    };
    let with = |changes: &[(&str, Value)]| edit(&base, changes);
    let commit = |frame: Value| json!({"method":"Page.frameNavigated","params":{"frame":frame,"type":"Navigation"}});
    let notice = |frame: Value| json!({"method":"Page.documentOpened","params":{"frame":frame}});
    let origin = |url: &str| url::Url::parse(url).ok().map(|u| u.origin().ascii_serialization()).filter(|o| o != "null").unwrap_or_default();
    let failed_origin = json!(origin(failed));
    let changed = json!("https://seven.sliccy.ai/changed/FRESHPATH?FRESHTOKEN");
    let ordinary_doc = |loader: &str| json!({"id":"T","loaderId":loader,"url":"https://example.test/after","securityOrigin":"https://example.test","mimeType":"text/html"});
    let live_with = |loader: &str, changes: &[(&str, Value)]| {
        let mut tree = matrix_tree(fixture, loader, failed);
        tree["frameTree"]["frame"] = edit(&tree["frameTree"]["frame"], changes);
        tree
    };
    let successor = |changes: &[(&str, Value)]| vec![Live(matrix_tree(fixture, "L2", failed)), Both(commit(edit(&matrix_tree(fixture, "L2", failed)["frameTree"]["frame"], changes)))];
    match event {
        "baseline" => vec![],
        "repeated reads" => vec![Read],
        "commit, same document" => vec![Guard(commit(base.clone()))],
        "same-document navigation" => vec![Guard(json!({"method":"Page.navigatedWithinDocument","params":{"frameId":"T","url":format!("{POPUP_ERROR}#same"),"navigationType":"fragment"}}))],
        "commit, origin only" => vec![Guard(commit(with(&[("unreachableUrl", failed_origin.clone())])))],
        "commit and live root, origin only" => vec![Live(live_with("L1", &[("unreachableUrl", failed_origin.clone())])), Guard(commit(with(&[("unreachableUrl", failed_origin.clone())])))],
        "commit, same loader, other failed URL" => vec![Guard(commit(with(&[("unreachableUrl", changed.clone())])))],
        "commit, same loader, ordinary document" => vec![Guard(commit(ordinary_doc("L1")))],
        "commit, no loader" => vec![Guard(commit(with(&[("loaderId", Value::Null)])))],
        "commit, loader null" => vec![Guard(commit(with(&[("loaderId", json!("null"))])))],
        "commit, loader ://" => vec![Guard(commit(with(&[("loaderId", json!("://"))])))],
        "commit, new parent" => vec![Guard(commit(with(&[("parentId", json!("TOP"))])))],
        "commit, another root frame" => vec![Guard(commit(with(&[("id", json!("OTHER")), ("loaderId", json!("L3"))])))],
        "commit, child frame" => {
            let child = json!({"id":"EXTRA","parentId":"T","loaderId":"LE","url":"https://example.test/extra","securityOrigin":"https://example.test"});
            let mut tree = matrix_tree(fixture, "L1", failed);
            let mut children = tree["frameTree"]["childFrames"].as_array().cloned().unwrap_or_default();
            children.push(json!({"frame":child.clone(),"resources":[]}));
            tree["frameTree"]["childFrames"] = json!(children);
            vec![Live(tree), Guard(json!({"method":"Page.frameAttached","params":{"frameId":"EXTRA","parentFrameId":"T"}})), Guard(commit(child))]
        }
        "successor, error page" => successor(&[]),
        "successor, origin only" => successor(&[("unreachableUrl", failed_origin.clone())]),
        "successor, ordinary page" => vec![Live(json!({"frameTree":{"frame":ordinary_doc("L2"),"resources":[]}})), Info(own_info("https://example.test/after", "after")), Both(commit(ordinary_doc("L2")))],
        "successor, empty URL" => successor(&[("url", json!(""))]),
        "successor, empty security origin" => successor(&[("securityOrigin", json!(""))]),
        "successor, no failed URL" => successor(&[("unreachableUrl", Value::Null)]),
        "successor, URL not a string" => successor(&[("url", json!(5))]),
        "successor, null security origin" => successor(&[("securityOrigin", Value::Null)]),
        "successor, loader null" => successor(&[("loaderId", json!("null"))]),
        "notice, same document" => vec![Guard(notice(base.clone()))],
        "notice, origin only" => vec![Guard(notice(with(&[("unreachableUrl", failed_origin.clone())])))],
        "notice, other failed URL" => vec![Guard(notice(with(&[("unreachableUrl", changed.clone())])))],
        "notice, no loader" => vec![Guard(notice(with(&[("loaderId", Value::Null)])))],
        "notice, new loader" => vec![Guard(notice(with(&[("loaderId", json!("L2"))])))],
        "notice, new parent" => vec![Guard(notice(with(&[("parentId", json!("TOP"))])))],
        "frame attached under a new parent" => vec![Guard(json!({"method":"Page.frameAttached","params":{"frameId":"T","parentFrameId":"TOP"}}))],
        "detach, root frame" => vec![Guard(json!({"method":"Page.frameDetached","params":{"frameId":"T","reason":"remove"}}))],
        "detach, child frame" => vec![Guard(json!({"method":"Page.frameDetached","params":{"frameId":"CHILD","reason":"remove"}}))],
        "crash, private session" => vec![Guard(json!({"method":"Inspector.targetCrashed","params":{}}))],
        "crash, browser scope" => vec![Browser(json!({"method":"Target.targetCrashed","params":{"targetId":"T","status":"crashed","errorCode":1}}))],
        "other observer, contradicting notice" => vec![Client(notice(with(&[("unreachableUrl", changed.clone())])))],
        "unrelated session commit" => vec![Browser(json!({"method":"Page.frameNavigated","sessionId":"UNRELATED","params":{"frame":base.clone(),"type":"Navigation"}}))],
        "session forget" => vec![Forget],
        "new guard" => vec![NewProcess],
        "same loader full change, both observers and live" => vec![Live(live_with("L1", &[("unreachableUrl", changed.clone())])), Both(commit(with(&[("unreachableUrl", changed.clone())])))],
        "same loader ordinary document, both observers and live" => vec![Live(json!({"frameTree":{"frame":ordinary_doc("L1"),"resources":[]}})), Info(own_info("https://example.test/after", "after")), Both(commit(ordinary_doc("L1")))],
        "same loader ordinary failure, both observers and live" => vec![Live(live_with("L1", &[("unreachableUrl", json!(MATRIX_ORDINARY_FAILED))])), Info(own_info(MATRIX_ORDINARY_FAILED, "failed")), Both(commit(with(&[("unreachableUrl", json!(MATRIX_ORDINARY_FAILED))])))],
        "new root frame, both observers and live" => vec![Live(live_with("L2", &[("id", json!("T2"))])), Both(commit(edit(&matrix_tree(fixture, "L2", failed)["frameTree"]["frame"], &[("id", json!("T2"))])))],
        "notice ordinary document and live" => vec![Live(json!({"frameTree":{"frame":ordinary_doc("L1"),"resources":[]}})), Guard(notice(ordinary_doc("L1")))],
        "origin only, both observers and live" => vec![Live(live_with("L1", &[("unreachableUrl", failed_origin.clone())])), Both(commit(with(&[("unreachableUrl", failed_origin.clone())])))],
        "notice and live other failed origin" => vec![Live(live_with("L1", &[("unreachableUrl", json!("https://vault.sliccy.ai"))])), Guard(notice(with(&[("unreachableUrl", json!("https://vault.sliccy.ai"))])))],
        "client-only successor and live" => vec![Live(matrix_tree(fixture, "L2", failed)), Client(commit(matrix_tree(fixture, "L2", failed)["frameTree"]["frame"].clone()))],
        "private-only successor and live" => vec![Live(matrix_tree(fixture, "L2", failed)), Guard(commit(matrix_tree(fixture, "L2", failed)["frameTree"]["frame"].clone()))],
        "client reply full URL over origin-only private read" => vec![ClientReply(matrix_tree(fixture, "L1", failed)), Live(live_with("L1", &[("unreachableUrl", failed_origin.clone())]))],
        "client reply without failed URL" => vec![ClientReply(live_with("L1", &[("unreachableUrl", Value::Null)]))],
        "client reply with other loader" => vec![ClientReply(live_with("L9", &[]))],
        "client reply with extra root key" => { let mut tree = matrix_tree(fixture, "L1", failed); tree["frameTree"]["extra"] = json!("FRESHTOKEN"); vec![ClientReply(tree)] }
        "client reply with extra child" => {
            let mut tree = matrix_tree(fixture, "L1", failed);
            let mut children = tree["frameTree"]["childFrames"].as_array().cloned().unwrap_or_default();
            children.push(json!({"frame":{"id":"GHOST","parentId":"T","loaderId":"LG","url":"https://example.test/ghost","securityOrigin":"https://example.test"},"resources":[]}));
            tree["frameTree"]["childFrames"] = json!(children);
            vec![ClientReply(tree)]
        }
        _ => unreachable!("{event}"),
    }
}

fn matrix_label(text: &str) -> bool {
    text.is_empty() || text == "about:blank" || text.split_once("://").is_some_and(|(scheme, rest)| !scheme.is_empty() && !rest.contains(['/', '?', '#', '@']))
}

fn matrix_normalized(cdp: &Cdp, session: &str, reply: Result<Value, String>) -> Value {
    let Ok(mut result) = reply else { return json!({"refused": reply.unwrap_err()}) };
    let root = &mut result["frameTree"]["frame"];
    let failed = root.get("unreachableUrl").and_then(Value::as_str).map(str::to_owned);
    if root["url"] == POPUP_ERROR && root["securityOrigin"] == "://" && root.get("parentId").is_none() {
        if let Some(failed) = failed.filter(|f| matrix_label(f)) {
            let label = if cdp.content_blocked(session) { Some(failed) } else { cdp.document_locked(session).then(|| "chrome-error://chromewebdata".to_string()) };
            if let Some(label) = label {
                root["url"] = json!(label);
                root["unreachableUrl"] = json!(label);
                root["securityOrigin"] = json!("");
            }
        }
    }
    result
}

fn matrix_canonical(value: &Value) -> String {
    fn sort(value: &Value) -> Value {
        match value {
            Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), sort(v))).collect::<std::collections::BTreeMap<_, _>>().into_iter().collect()),
            Value::Array(items) => Value::Array(items.iter().map(sort).collect()),
            other => other.clone(),
        }
    }
    serde_json::to_string(&sort(value)).unwrap()
}

fn matrix_cells() -> Vec<(String, String)> {
    let mut cells = Vec::new();
    for (fixture, failed) in matrix_fixtures() {
        let events: &[&str] = if matches!(fixture, "seven" | "unparseable" | "file" | "ordinary failure, sealed child" | "sealed root, ordinary child") { &MATRIX_EVENTS } else { &MATRIX_EVENTS[..4] };
        for event in events {
            for start in ["first process", "fresh", "failed attach read", "observed commit"] {
                for method in ["Page.getFrameTree", "Page.getResourceTree"] {
                    let mut tab = matrix_tab(fixture, start, failed);
                    for step in matrix_steps(event, fixture, failed) {
                        match step {
                            MatrixStep::Guard(mut value) => { value["sessionId"] = json!(tab.guard); tab.cdp.absorb(value); }
                            MatrixStep::Client(mut value) => { value["sessionId"] = json!(tab.session); tab.cdp.absorb(value); }
                            MatrixStep::Browser(value) => tab.cdp.absorb(value),
                            MatrixStep::Live(tree) => tab.state.borrow_mut().frame = PopupFrame::Tree(tree),
                            MatrixStep::Info(info) => {
                                tab.state.borrow_mut().popup = info.clone();
                                tab.cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":info}}));
                            }
                            MatrixStep::Both(frame_event) => {
                                for peer in [tab.guard.clone(), tab.session.clone()] {
                                    let mut value = frame_event.clone();
                                    value["sessionId"] = json!(peer);
                                    tab.cdp.absorb(value);
                                }
                            }
                            MatrixStep::ClientReply(tree) => *tab.split.borrow_mut() = Some((tab.session.clone(), tree)),
                            MatrixStep::NewProcess => {
                                let reported = if failed.is_empty() { POPUP_ERROR } else { failed };
                                tab.state.borrow_mut().sessions.clear();
                                let mut cdp = own_client_from(tab.state.clone(), &own_info(reported, "blocked"));
                                tab.session = cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap()["sessionId"].as_str().unwrap().to_string();
                                tab.guard = cdp.guards["T"].clone();
                                tab.cdp = cdp;
                            }
                            MatrixStep::Forget => tab.cdp.absorb(json!({"method":"Target.detachedFromTarget","params":{"sessionId":tab.guard.clone()}})),
                            MatrixStep::Read => { let _ = tab.cdp.call(method, json!({}), Some(&tab.session)); }
                        }
                    }
                    let reply = tab.cdp.call(method, json!({}), Some(&tab.session));
                    let normalized = matrix_normalized(&tab.cdp, &tab.session, reply);
                    cells.push((format!("{fixture} | {event} | {start} | {method}"), matrix_canonical(&normalized)));
                }
            }
        }
    }
    cells
}

const MATRIX_ORIGIN_MAIN_DIGEST: &str = "c690227fa16ba6dae0f1d48273071775475842a86e35d8cad8106ce8a1ff6a77";

fn engine_forced_refusal(fixture: &str, event: &str, start: &str, method: &str) -> bool {
    event == "client reply without failed URL" && !(fixture == "ordinary failure, sealed child" && start == "failed attach read")
        || fixture == "no failed URL" && method == "Page.getFrameTree"
        || matches!(fixture, "file" | "unparseable") && event == "origin only, both observers and live"
        || matches!(fixture, "file" | "unparseable") && event == "commit and live root, origin only" && matches!(start, "fresh" | "failed attach read")
}

#[test]
fn sealed_tree_reads_match_origin_main_across_the_event_matrix() {
    let mut digest = String::new();
    let mut forced = 0;
    let mut kept = 0;
    for (label, reply) in matrix_cells() {
        let parts: Vec<&str> = label.split(" | ").collect();
        if engine_forced_refusal(parts[0], parts[1], parts[2], parts[3]) {
            forced += 1;
            assert_eq!(reply, matrix_canonical(&json!({"refused":"slicc: refused: target is on seven's origin\n"})), "{label}");
        } else {
            kept += 1;
            digest.push_str(&format!("{label} => {reply}\n"));
        }
    }
    assert_eq!((kept, forced), (2226, 78));
    assert_eq!(crate::hash::sha256_hex(digest.as_bytes()), MATRIX_ORIGIN_MAIN_DIGEST, "\n{digest}");
}
