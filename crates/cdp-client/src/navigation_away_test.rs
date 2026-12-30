const AWAY_ORIGIN: &str = "https://seven.sliccy.ai";
const AWAY_ORDINARY: &str = "https://ordinary.example/recovered";
const AWAY_TARGET: &str = "TAB";

#[derive(Clone, Copy, PartialEq)]
enum AwayCommit {
    Ordinary,
    Unwitnessed,
    AckOnly,
    Person,
    StaleLoader,
    Protected,
}

struct AwayState {
    info: Value,
    tree: Value,
    commit: AwayCommit,
    attached: usize,
    fetching: std::collections::BTreeSet<String>,
    calls: Vec<Value>,
}

struct AwayBrowser {
    inbox: VecDeque<String>,
    state: std::rc::Rc<std::cell::RefCell<AwayState>>,
}

impl Transport for AwayBrowser {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(text).unwrap();
        let mut state = self.state.borrow_mut();
        state.calls.push(call.clone());
        let session = call["sessionId"].as_str().unwrap_or("").to_string();
        let reply = |result: Value| {
            let mut message = json!({"id":call["id"],"result":result});
            if !session.is_empty() { message["sessionId"] = json!(session); }
            message.to_string()
        };
        let event = |method: &str, params: Value| json!({"method":method,"sessionId":session,"params":params}).to_string();
        let target = state.info["targetId"].as_str().unwrap().to_string();
        let url = state.info["url"].as_str().unwrap_or("").to_string();
        let origin = url::Url::parse(&url).map(|url| url.origin().ascii_serialization()).unwrap_or_default();
        let frame_id = state.tree.pointer("/frameTree/frame/id").cloned().unwrap_or(json!(target));
        let loader = state.tree.pointer("/frameTree/frame/loaderId").cloned().unwrap_or(json!("L"));
        let method = call["method"].as_str().unwrap();
        let result = match method {
            "Target.getTargetInfo" if call["params"]["targetId"].is_null() && session.is_empty() => json!({"targetInfo":{"targetId":"BROWSER","type":"browser","url":""}}),
            "Target.getTargetInfo" => json!({"targetInfo":state.info}),
            "Target.getTargets" => json!({"targetInfos":[state.info]}),
            "Target.attachToTarget" => {
                state.attached += 1;
                let id = format!("S{}", state.attached);
                self.inbox.push_back(json!({"method":"Target.attachedToTarget","params":{"sessionId":id,"targetInfo":state.info,"waitingForDebugger":false}}).to_string());
                json!({"sessionId":id})
            }
            "Page.getFrameTree" => state.tree.clone(),
            "Fetch.enable" => {
                state.fetching.insert(session.clone());
                json!({})
            }
            "Page.getNavigationHistory" => json!({"currentIndex":0,"entries":[{"id":1,"url":url,"userTypedURL":"","title":"","transitionType":"typed"}]}),
            "Runtime.enable" => {
                self.inbox.push_back(event("Runtime.executionContextCreated", json!({"context":{"id":1,"uniqueId":format!("default:{target}:{}", loader.as_str().unwrap_or("")),"origin":origin,"name":"","auxData":{"frameId":frame_id,"isDefault":true}}})));
                json!({})
            }
            "Page.createIsolatedWorld" => {
                self.inbox.push_back(event("Runtime.executionContextCreated", json!({"context":{"id":7,"uniqueId":format!("world:{}", frame_id.as_str().unwrap_or("")),"origin":origin,"name":call["params"]["worldName"],"auxData":{"frameId":call["params"]["frameId"],"isDefault":false}}})));
                json!({"executionContextId":7})
            }
            "Runtime.evaluate" if call["params"]["expression"] == "document.readyState" => json!({"result":{"type":"string","value":"complete"}}),
            "Runtime.evaluate" => json!({"result":{"type":"string","value":"fake-eval"}}),
            "Page.navigate" => {
                let destination = call["params"]["url"].as_str().unwrap().to_string();
                if state.fetching.contains(&session) && state.commit != AwayCommit::Unwitnessed {
                    self.inbox.push_back(event("Fetch.requestPaused", json!({"requestId":"NAV","frameId":frame_id,"resourceType":"Document","request":{"url":destination,"method":"GET","headers":{}}})));
                }
                let (committed, new_loader) = match state.commit {
                    AwayCommit::Ordinary | AwayCommit::Unwitnessed => (destination.clone(), "NEW"),
                    AwayCommit::StaleLoader => (destination.clone(), loader.as_str().unwrap_or("L1")),
                    AwayCommit::Protected => (format!("{AWAY_ORIGIN}/private"), "NEW"),
                    AwayCommit::Person => {
                        self.inbox.push_back(json!({"id":call["id"],"sessionId":session,"error":{"code":-32000,"message":"WIRETEXT","data":"person-answers"}}).to_string());
                        return Ok(());
                    }
                    AwayCommit::AckOnly => {
                        self.inbox.push_back(reply(json!({"frameId":frame_id,"loaderId":"NEW"})));
                        return Ok(());
                    }
                };
                let security = url::Url::parse(&committed).unwrap().origin().ascii_serialization();
                let frame = json!({"id":frame_id,"loaderId":new_loader,"url":committed,"securityOrigin":security});
                state.info["url"] = json!(committed);
                state.tree = json!({"frameTree":{"frame":frame}});
                self.inbox.push_back(reply(json!({"frameId":frame_id,"loaderId":new_loader})));
                self.inbox.push_back(event("Page.frameNavigated", json!({"frame":frame,"type":"Navigation"})));
                self.inbox.push_back(event("Page.loadEventFired", json!({"timestamp":1})));
                return Ok(());
            }
            _ => json!({}),
        };
        self.inbox.push_back(reply(result));
        Ok(())
    }

    fn recv_text(&mut self, _: Instant) -> Result<Option<String>, String> {
        Ok(self.inbox.pop_front())
    }
}

fn away_sealed_tree() -> Value {
    json!({"frameTree":{"frame":{"id":"top","loaderId":"L1","url":"https://seven.sliccy.ai","unreachableUrl":"https://seven.sliccy.ai","securityOrigin":""}}})
}

fn away_error_tree(failed: &str, origin: &str) -> Value {
    json!({"frameTree":{"frame":{"id":"top","loaderId":"ERROR","url":"chrome-error://chromewebdata/","unreachableUrl":failed,"securityOrigin":origin}}})
}

fn away_client(info_url: &str, tree: Value, commit: AwayCommit) -> (Cdp, std::rc::Rc<std::cell::RefCell<AwayState>>) {
    let state = std::rc::Rc::new(std::cell::RefCell::new(AwayState {
        info: json!({"targetId":AWAY_TARGET,"type":"page","url":info_url,"title":info_url,"attached":false,"canAccessOpener":false,"browserContextId":"CTX"}),
        tree, commit, attached: 0, fetching: std::collections::BTreeSet::new(), calls: Vec::new(),
    }));
    let cdp = Cdp::from_transport(Box::new(AwayBrowser { inbox: VecDeque::new(), state: state.clone() }));
    (cdp, state)
}

fn away_document(frame: &str, loader: &str, url: &str, unreachable: &str) -> super::MainDocument {
    super::MainDocument {
        frame_id: frame.into(), loader_id: loader.into(), proof_frame_id: String::new(), proof_loader_id: String::new(),
        url: url.into(), origin: String::new(), unreachable_url: unreachable.into(), navigating: false, navigation_url: String::new(), previous: false, probed: false,
    }
}

fn away_sent(state: &std::rc::Rc<std::cell::RefCell<AwayState>>, method: &str) -> usize {
    state.borrow().calls.iter().filter(|call| call["method"] == method).count()
}

fn away_methods(state: &std::rc::Rc<std::cell::RefCell<AwayState>>) -> Vec<String> {
    state.borrow().calls.iter().map(|call| call["method"].as_str().unwrap().to_string()).collect()
}

#[test]
fn navigate_away_accepts_the_published_sealed_start_and_verifies_the_replacement() {
    for known in [false, true] {
        let (mut cdp, state) = away_client(AWAY_ORIGIN, away_sealed_tree(), AwayCommit::Ordinary);
        if known { cdp.documents.insert(AWAY_TARGET.into(), away_document("top", "L1", AWAY_ORIGIN, AWAY_ORIGIN)); }
        assert_eq!(cdp.navigate_away(AWAY_TARGET, AWAY_ORDINARY), Ok(true), "{known}");
        let calls = state.borrow().calls.clone();
        let navigations: Vec<&Value> = calls.iter().filter(|call| call["method"] == "Page.navigate").collect();
        assert_eq!(navigations.len(), 1, "{known}");
        assert_eq!(navigations[0]["params"], json!({"url":AWAY_ORDINARY}), "{known}");
        let session = navigations[0]["sessionId"].as_str().unwrap();
        let own: Vec<&str> = calls.iter().filter(|call| call["sessionId"] == session).map(|call| call["method"].as_str().unwrap()).collect();
        assert_eq!(own, ["Page.getFrameTree", "Page.enable", "Page.navigate"], "{known}");
        let detached = calls.iter().position(|call| call["method"] == "Target.detachFromTarget" && call["params"]["sessionId"] == session).unwrap();
        assert!(calls[..detached].iter().all(|call| !call["method"].as_str().unwrap().starts_with("Fetch.")), "{known}");
        assert!(calls[detached..].iter().any(|call| call["method"] == "Target.getTargetInfo"), "{known}");
        assert_eq!(cdp.finish_navigation_away(), Ok(AWAY_TARGET.to_string()), "{known}");
    }
}

#[test]
fn navigate_away_refuses_near_misses_of_the_sealed_start_before_navigating() {
    let frame = |edit: &dyn Fn(&mut Value)| {
        let mut tree = away_sealed_tree();
        edit(&mut tree);
        tree
    };
    let cases: Vec<(&str, &str, Value)> = vec![
        ("empty root", AWAY_ORIGIN, frame(&|tree| tree["frameTree"]["frame"]["id"] = json!(""))),
        ("empty loader", AWAY_ORIGIN, frame(&|tree| tree["frameTree"]["frame"]["loaderId"] = json!(""))),
        ("missing loader", AWAY_ORIGIN, frame(&|tree| { tree["frameTree"]["frame"].as_object_mut().unwrap().remove("loaderId"); })),
        ("disagreeing pair", AWAY_ORIGIN, frame(&|tree| tree["frameTree"]["frame"]["unreachableUrl"] = json!("https://vault.sliccy.ai"))),
        ("failed path", AWAY_ORIGIN, frame(&|tree| tree["frameTree"]["frame"]["unreachableUrl"] = json!("https://seven.sliccy.ai/secret"))),
        ("path pair", AWAY_ORIGIN, frame(&|tree| {
            tree["frameTree"]["frame"]["url"] = json!("https://seven.sliccy.ai/secret");
            tree["frameTree"]["frame"]["unreachableUrl"] = json!("https://seven.sliccy.ai/secret");
        })),
        ("slash pair", AWAY_ORIGIN, frame(&|tree| {
            tree["frameTree"]["frame"]["url"] = json!("https://seven.sliccy.ai/");
            tree["frameTree"]["frame"]["unreachableUrl"] = json!("https://seven.sliccy.ai/");
        })),
        ("error spelling", AWAY_ORIGIN, frame(&|tree| tree["frameTree"]["frame"]["securityOrigin"] = json!("://"))),
        ("live origin", AWAY_ORIGIN, frame(&|tree| tree["frameTree"]["frame"]["securityOrigin"] = json!("https://seven.sliccy.ai"))),
        ("missing origin", AWAY_ORIGIN, frame(&|tree| { tree["frameTree"]["frame"].as_object_mut().unwrap().remove("securityOrigin"); })),
        ("same address", AWAY_ORIGIN, json!({"frameTree":{"frame":{"id":"top","loaderId":"L1","url":"https://seven.sliccy.ai","securityOrigin":"https://seven.sliccy.ai"}}})),
        ("no failed address", AWAY_ORIGIN, frame(&|tree| { tree["frameTree"]["frame"].as_object_mut().unwrap().remove("unreachableUrl"); })),
        ("unprotected origin", AWAY_ORIGIN, frame(&|tree| {
            tree["frameTree"]["frame"]["url"] = json!("https://ordinary.example");
            tree["frameTree"]["frame"]["unreachableUrl"] = json!("https://ordinary.example");
        })),
        ("other protected target", "https://vault.sliccy.ai", away_sealed_tree()),
        ("extra field", AWAY_ORIGIN, frame(&|tree| tree["frameTree"]["frame"]["name"] = json!("private"))),
        ("parent", AWAY_ORIGIN, frame(&|tree| tree["frameTree"]["frame"]["parentId"] = json!("top"))),
        ("descendant", AWAY_ORIGIN, frame(&|tree| tree["frameTree"]["childFrames"] = json!([{"frame":{"id":"child","parentId":"top","loaderId":"C1","url":"about:blank","securityOrigin":"://"}}]))),
        ("resources", AWAY_ORIGIN, frame(&|tree| tree["frameTree"]["resources"] = json!([]))),
        ("outer field", AWAY_ORIGIN, frame(&|tree| tree["extra"] = json!(true))),
    ];
    for (label, info, tree) in cases {
        let (mut cdp, state) = away_client(info, tree, AwayCommit::Ordinary);
        assert!(cdp.navigate_away(AWAY_TARGET, AWAY_ORDINARY).is_err(), "{label}");
        assert_eq!(away_sent(&state, "Page.navigate"), 0, "{label}");
        assert_eq!(away_sent(&state, "Page.enable"), 0, "{label}");
        assert_eq!(away_sent(&state, "Fetch.enable"), 0, "{label}");
        assert!(cdp.finish_navigation_away().is_err(), "{label}");
    }
}

#[test]
fn navigate_away_refuses_an_unprotected_projection_on_a_sealed_record() {
    let tree = json!({"frameTree":{"frame":{"id":"top","loaderId":"L1","url":"https://ordinary.example","unreachableUrl":"https://ordinary.example","securityOrigin":""}}});
    let (mut cdp, state) = away_client("https://ordinary.example", tree, AwayCommit::Ordinary);
    cdp.documents.insert(AWAY_TARGET.into(), away_document("top", "L1", "chrome-error://chromewebdata/", ""));
    assert!(cdp.navigate_away(AWAY_TARGET, AWAY_ORDINARY).is_err());
    assert_eq!(away_sent(&state, "Target.attachToTarget"), 1);
    assert_eq!(away_sent(&state, "Page.enable"), 0);
    assert_eq!(away_sent(&state, "Page.navigate"), 0);
}

#[test]
fn navigate_away_keeps_the_sealed_start_on_the_base_path_for_an_unbound_page() {
    for (label, info) in [("ordinary", "https://ordinary.example/page"), ("same origin as the destination", "https://ordinary.example")] {
        let (mut cdp, state) = away_client(info, away_sealed_tree(), AwayCommit::Ordinary);
        assert_eq!(cdp.navigate_away(AWAY_TARGET, AWAY_ORDINARY), Ok(false), "{label}");
        assert_eq!(away_sent(&state, "Target.attachToTarget"), 0, "{label}");
        assert_eq!(away_sent(&state, "Page.navigate"), 0, "{label}");
    }
}

#[test]
fn navigate_away_refuses_a_sealed_start_with_stale_identity() {
    for label in ["known loader", "known root", "known document loader", "session owner"] {
        let (mut cdp, state) = away_client(AWAY_ORIGIN, away_sealed_tree(), AwayCommit::Ordinary);
        match label {
            "known loader" => { cdp.document_versions.insert((AWAY_TARGET.into(), "top".into()), "L0".into()); }
            "known root" => { cdp.documents.insert(AWAY_TARGET.into(), away_document("previous", "L1", AWAY_ORIGIN, AWAY_ORIGIN)); }
            "known document loader" => { cdp.documents.insert(AWAY_TARGET.into(), away_document("top", "L0", AWAY_ORIGIN, AWAY_ORIGIN)); }
            _ => { cdp.session_targets.insert("S1".into(), "elsewhere".into()); }
        }
        assert!(cdp.navigate_away(AWAY_TARGET, AWAY_ORDINARY).is_err(), "{label}");
        assert_eq!(away_sent(&state, "Page.enable"), 0, "{label}");
        assert_eq!(away_sent(&state, "Page.navigate"), 0, "{label}");
    }
}

#[test]
fn navigate_away_from_a_sealed_start_needs_a_fresh_ordinary_commit() {
    for commit in [AwayCommit::AckOnly, AwayCommit::StaleLoader, AwayCommit::Protected] {
        let (mut cdp, state) = away_client(AWAY_ORIGIN, away_sealed_tree(), commit);
        assert!(cdp.navigate_away(AWAY_TARGET, AWAY_ORDINARY).is_err());
        assert_eq!(away_sent(&state, "Page.navigate"), 1);
        assert!(cdp.finish_navigation_away().is_err());
    }
}

#[test]
fn navigate_away_from_a_sealed_start_refuses_a_protected_destination_before_attaching() {
    let (mut cdp, state) = away_client(AWAY_ORIGIN, away_sealed_tree(), AwayCommit::Ordinary);
    assert!(cdp.navigate_away(AWAY_TARGET, "https://vault.sliccy.ai/next").is_err());
    assert_eq!(away_sent(&state, "Target.attachToTarget"), 0);
}

#[test]
fn navigate_away_keeps_a_raw_error_start_on_the_direct_path() {
    let failed = "https://seven.sliccy.ai/private?token=SECRET";
    for (label, commit) in [("witnessed", AwayCommit::Ordinary), ("unwitnessed", AwayCommit::Unwitnessed)] {
        let (mut cdp, state) = away_client(failed, away_error_tree(failed, "://"), commit);
        let result = cdp.navigate_away(AWAY_TARGET, AWAY_ORDINARY);
        let methods = away_methods(&state);
        let navigate = methods.iter().position(|method| method == "Page.navigate").unwrap();
        assert!(methods[..navigate].iter().any(|method| method == "Fetch.enable"), "{label}");
        if commit == AwayCommit::Ordinary {
            assert_eq!(result, Ok(true), "{label}");
            assert_eq!(away_sent(&state, "Fetch.continueRequest"), 1, "{label}");
        } else {
            assert!(result.is_err(), "{label}");
            assert!(cdp.finish_navigation_away().is_err(), "{label}");
        }
    }
}

#[test]
fn navigate_away_tells_the_agent_when_the_person_has_to_answer() {
    let (mut cdp, _) = away_client(AWAY_ORIGIN, away_sealed_tree(), AwayCommit::Person);
    let told = Err("Error: The page is asking the person whether to leave it. Wait for them to answer.\n".to_string());
    assert_eq!(cdp.navigate_away(AWAY_TARGET, AWAY_ORDINARY).map(drop), told);
    assert!(cdp.protected_targets.contains(AWAY_TARGET));
    assert_eq!(cdp.finish_navigation_away().map(drop), told);
}

#[test]
fn navigate_away_admits_no_other_start_to_the_delegated_path() {
    let failed = "https://seven.sliccy.ai/private?token=SECRET";
    let cases: Vec<(&str, &str, Value)> = vec![
        ("raw error with an empty origin", failed, away_error_tree(failed, "")),
        ("raw error with an origin-only failed address", AWAY_ORIGIN, away_error_tree(AWAY_ORIGIN, "")),
        ("projection with the error document", AWAY_ORIGIN, json!({"frameTree":{"frame":{"id":"top","loaderId":"L1","url":"chrome-error://chromewebdata/","unreachableUrl":"https://seven.sliccy.ai","securityOrigin":""}}})),
        ("projection with an error spelling origin", AWAY_ORIGIN, json!({"frameTree":{"frame":{"id":"top","loaderId":"L1","url":"https://seven.sliccy.ai","unreachableUrl":"https://seven.sliccy.ai","securityOrigin":"://"}}})),
    ];
    for (label, info, tree) in cases {
        let (mut cdp, state) = away_client(info, tree, AwayCommit::Unwitnessed);
        let result = cdp.navigate_away(AWAY_TARGET, AWAY_ORDINARY);
        let methods = away_methods(&state);
        match methods.iter().position(|method| method == "Page.navigate") {
            Some(navigate) => assert!(methods[..navigate].iter().any(|method| method == "Fetch.enable"), "{label}: {methods:?}"),
            None => assert_eq!(away_sent(&state, "Page.enable"), 0, "{label}: {methods:?}"),
        }
        assert!(result.is_err(), "{label}");
        assert!(cdp.finish_navigation_away().is_err(), "{label}");
    }
}
