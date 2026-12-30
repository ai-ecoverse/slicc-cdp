mod navigation_held {
    use super::{Cdp, Transport};
    use serde_json::{json, Value};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::time::Instant;

    const START: &str = "https://example.test/start";
    const NEXT: &str = "https://example.test/next";
    const HELD: &str = "slicc: refused: this page or frame is protected";

    #[derive(Clone, PartialEq)]
    enum Mode {
        Plain,
        Held(String),
        HeldFail(String),
        LateAfterCommit,
        EvidenceFirst,
        Duplicate,
        Subframe,
        DetachFirst,
        Asked(Value),
    }

    struct State {
        mode: Mode,
        url: String,
        loader: String,
        attached: usize,
        sessions: Vec<String>,
        fetching: Vec<String>,
        navigate: Option<(Value, String)>,
        continues: usize,
        released: bool,
        calls: Vec<Value>,
    }

    struct HeldBrowser {
        inbox: VecDeque<String>,
        state: Rc<RefCell<State>>,
    }

    fn frame(url: &str, loader: &str) -> Value {
        let origin = url::Url::parse(url).unwrap().origin().ascii_serialization();
        json!({"id":"T","loaderId":loader,"url":url,"securityOrigin":origin})
    }

    fn pause(session: &str, request: &str, frame: &str, url: &str) -> String {
        json!({"method":"Fetch.requestPaused","sessionId":session,"params":{"requestId":request,"networkId":"NET","frameId":frame,"resourceType":"Document","request":{"url":url,"method":"GET","headers":{}}}}).to_string()
    }

    impl HeldBrowser {
        fn commit(&mut self, state: &mut State) {
            let Some((id, session)) = state.navigate.take() else { return };
            state.released = true;
            state.url = NEXT.into();
            state.loader = "L2".into();
            self.inbox.push_back(json!({"id":id,"sessionId":session,"result":{"frameId":"T","loaderId":"L2"}}).to_string());
            for peer in state.sessions.clone() {
                self.inbox.push_back(json!({"method":"Page.frameNavigated","sessionId":peer,"params":{"frame":frame(NEXT, "L2"),"type":"Navigation"}}).to_string());
                self.inbox.push_back(json!({"method":"Page.loadEventFired","sessionId":peer,"params":{"timestamp":1}}).to_string());
            }
        }
    }

    impl Transport for HeldBrowser {
        fn send_text(&mut self, text: &str) -> Result<(), String> {
            let call: Value = serde_json::from_str(text).unwrap();
            let state = self.state.clone();
            let mut state = state.borrow_mut();
            state.calls.push(call.clone());
            let session = call["sessionId"].as_str().unwrap_or("").to_string();
            let reply = |result: Value| {
                let mut message = json!({"id":call["id"],"result":result});
                if !session.is_empty() { message["sessionId"] = json!(session); }
                message.to_string()
            };
            let refuse = |text: &str| json!({"id":call["id"],"sessionId":session,"error":{"code":-32000,"message":text}}).to_string();
            let info = json!({"targetId":"T","type":"page","url":state.url,"title":"","attached":false,"canAccessOpener":false,"browserContextId":"CTX"});
            let method = call["method"].as_str().unwrap();
            let result = match method {
                "Target.getTargetInfo" if call["params"]["targetId"].is_null() && session.is_empty() => json!({"targetInfo":{"targetId":"BROWSER","type":"browser","url":""}}),
                "Target.getTargetInfo" => json!({"targetInfo":info}),
                "Target.getTargets" => json!({"targetInfos":[info]}),
                "Target.attachToTarget" => {
                    state.attached += 1;
                    let id = format!("A{}", state.attached);
                    state.sessions.push(id.clone());
                    self.inbox.push_back(json!({"method":"Target.attachedToTarget","params":{"sessionId":id,"targetInfo":info,"waitingForDebugger":false}}).to_string());
                    json!({"sessionId":id})
                }
                "Target.detachFromTarget" => {
                    let gone = call["params"]["sessionId"].as_str().unwrap_or("").to_string();
                    state.sessions.retain(|id| *id != gone);
                    json!({})
                }
                "Page.getFrameTree" => json!({"frameTree":{"frame":frame(&state.url.clone(), &state.loader.clone())}}),
                "Runtime.enable" => {
                    let origin = url::Url::parse(&state.url).unwrap().origin().ascii_serialization();
                    self.inbox.push_back(json!({"method":"Runtime.executionContextCreated","sessionId":session,"params":{"context":{"id":1,"uniqueId":format!("default:T:{}", state.loader),"origin":origin,"name":"","auxData":{"frameId":"T","isDefault":true}}}}).to_string());
                    json!({})
                }
                "Fetch.enable" => {
                    if call["params"]["patterns"].to_string().contains("Document") { state.fetching.push(session.clone()); }
                    json!({})
                }
                "Fetch.disable" => {
                    state.fetching.retain(|id| *id != session);
                    self.inbox.push_back(reply(json!({})));
                    self.commit(&mut state);
                    return Ok(());
                }
                "Runtime.evaluate" => json!({"result":{"type":"string","value":"complete"}}),
                "Page.navigate" => {
                    state.navigate = Some((call["id"].clone(), session.clone()));
                    let guard = state.fetching.first().cloned().unwrap();
                    let url = call["params"]["url"].as_str().unwrap().to_string();
                    match &state.mode {
                        Mode::Asked(error) => {
                            self.inbox.push_back(json!({"method":"Page.javascriptDialogOpening","sessionId":session,"params":{"frameId":"T","url":START,"type":"beforeunload","message":""}}).to_string());
                            self.inbox.push_back(json!({"id":call["id"],"sessionId":session,"error":error}).to_string());
                        }
                        Mode::Duplicate => {
                            self.inbox.push_back(pause(&guard, "R1", "T", &url));
                            self.inbox.push_back(pause(&guard, "R1", "T", &url));
                        }
                        Mode::Subframe => {
                            self.inbox.push_back(pause(&guard, "CHILD", "CHILDFRAME", "https://example.test/frame"));
                            self.inbox.push_back(pause(&guard, "R1", "T", &url));
                        }
                        _ => self.inbox.push_back(pause(&guard, "R1", "T", &url)),
                    }
                    return Ok(());
                }
                "Fetch.continueRequest" | "Fetch.failRequest" => {
                    state.continues += 1;
                    let request = call["params"]["requestId"].as_str().unwrap_or("").to_string();
                    match state.mode.clone() {
                        Mode::Plain | Mode::Asked(_) => {
                            self.inbox.push_back(reply(json!({})));
                            self.commit(&mut state);
                        }
                        Mode::Held(text) => self.inbox.push_back(refuse(&text)),
                        Mode::HeldFail(text) => {
                            if method == "Fetch.continueRequest" {
                                self.inbox.push_back(reply(json!({})));
                                self.inbox.push_back(pause(&session, "R2", "T", "https://seven.sliccy.ai/private"));
                            } else {
                                self.inbox.push_back(refuse(&text));
                            }
                        }
                        Mode::LateAfterCommit => {
                            self.commit(&mut state);
                            self.inbox.push_back(refuse("slicc: refused: this session has no record of that request. Use a request ID reported to this session."));
                        }
                        Mode::EvidenceFirst => {
                            self.inbox.push_back(json!({"method":"Network.responseReceived","sessionId":session,"params":{"requestId":"NET","loaderId":"L2","type":"Document","response":{"url":NEXT,"status":200,"statusText":"OK","headers":{},"mimeType":"text/html"}}}).to_string());
                            self.inbox.push_back(refuse("Invalid InterceptionId."));
                            self.commit(&mut state);
                        }
                        Mode::Duplicate => {
                            if state.continues == 1 { self.inbox.push_back(reply(json!({}))); }
                            else {
                                self.inbox.push_back(refuse("slicc: refused: this session has no record of that request. Use a request ID reported to this session."));
                                self.commit(&mut state);
                            }
                        }
                        Mode::Subframe => {
                            if request == "CHILD" { self.inbox.push_back(refuse(HELD)); }
                            else {
                                self.inbox.push_back(reply(json!({})));
                                self.commit(&mut state);
                            }
                        }
                        Mode::DetachFirst => {
                            self.inbox.push_back(json!({"method":"Target.detachedFromTarget","params":{"sessionId":session,"targetId":"T"}}).to_string());
                            self.inbox.push_back(refuse(&format!("No tab attached for sessionId: {session}. Attach to a target first.")));
                            self.commit(&mut state);
                        }
                    }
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

    fn client(mode: Mode) -> (Cdp, String, Rc<RefCell<State>>) {
        let state = Rc::new(RefCell::new(State {
            mode, url: START.into(), loader: "L1".into(), attached: 0, sessions: Vec::new(), fetching: Vec::new(),
            navigate: None, continues: 0, released: false, calls: Vec::new(),
        }));
        let mut cdp = Cdp::from_transport(Box::new(HeldBrowser { inbox: VecDeque::new(), state: state.clone() }));
        let attached = cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap();
        let session = attached["sessionId"].as_str().unwrap().to_string();
        cdp.call("Page.enable", json!({}), Some(&session)).unwrap();
        assert_eq!(state.borrow().fetching.len(), 1);
        assert_ne!(state.borrow().fetching[0], session);
        (cdp, session, state)
    }

    fn navigate(mode: Mode) -> (Result<Value, String>, Rc<RefCell<State>>) {
        let (mut cdp, session, state) = client(mode);
        let result = cdp.call("Page.navigate", json!({"url":NEXT}), Some(&session));
        (result, state)
    }

    fn answers(state: &Rc<RefCell<State>>) -> Vec<String> {
        state.borrow().calls.iter().filter_map(|call| call["method"].as_str()).filter(|method| matches!(*method, "Fetch.continueRequest" | "Fetch.failRequest" | "Fetch.fulfillRequest")).map(str::to_string).collect()
    }

    #[test]
    fn plain_navigation_through_the_guard_pause_is_unchanged() {
        let (result, state) = navigate(Mode::Plain);
        assert_eq!(result.unwrap(), json!({"frameId":"T","loaderId":"L2"}));
        assert_eq!(answers(&state), ["Fetch.continueRequest"]);
    }

    #[test]
    fn a_leave_page_question_left_to_the_person_is_what_the_navigation_reports() {
        let person = json!({"code":-32000,"message":"WIRETEXT","data":"person-answers"});
        let asked = |error: Value| navigate(Mode::Asked(error)).0.unwrap_err();
        let told = "Error: The page is asking the person whether to leave it. Wait for them to answer.\n";
        assert_eq!(asked(person), told);
        for data in [Value::Null, json!("other"), json!({"reason":"person-answers"})] {
            assert_eq!(asked(json!({"code":-32000,"message":"plain","data":data})), "Page.navigate: plain\n");
        }
    }

    #[test]
    fn a_refused_guard_continue_ends_the_navigation_with_the_refusal_and_sends_nothing_more() {
        let (mut cdp, session, state) = client(Mode::Held(HELD.into()));
        let result = cdp.call("Page.navigate", json!({"url":NEXT}), Some(&session));
        assert_eq!(result.unwrap_err(), format!("slicc: navigation held: slicc's Fetch.continueRequest for the document request was refused: {HELD}\n"));
        assert_eq!(answers(&state), ["Fetch.continueRequest"]);
        assert!(!state.borrow().released);
        assert!(state.borrow().navigate.is_some());
        let guard = state.borrow().fetching[0].clone();
        let mark = state.borrow().calls.len();
        drop(cdp);
        let after: Vec<(String, String)> = state.borrow().calls[mark..].iter().map(|call| (call["method"].as_str().unwrap_or("").to_string(), call["sessionId"].as_str().unwrap_or("").to_string())).collect();
        assert!(state.borrow().released);
        assert!(after.contains(&("Fetch.disable".to_string(), guard)), "{after:?}");
        assert!(!after.iter().any(|(method, _)| matches!(method.as_str(), "Fetch.continueRequest" | "Fetch.failRequest")), "{after:?}");
    }

    #[test]
    fn a_refused_guard_fail_ends_the_navigation_with_the_refusal() {
        let (result, state) = navigate(Mode::HeldFail("slicc: refused: this request wasn’t seen, so it could be seven’s or the vault’s".into()));
        assert_eq!(result.unwrap_err(), "slicc: navigation held: slicc's Fetch.failRequest for the document request was refused: slicc: refused: this request wasn’t seen, so it could be seven’s or the vault’s\n");
        assert_eq!(answers(&state), ["Fetch.continueRequest", "Fetch.failRequest"]);
    }

    #[test]
    fn a_refusal_naming_a_protected_address_is_redacted() {
        let text = "slicc: refused: https://seven.sliccy.ai/private?token=HELD_SECRET#HELD_SECRET is protected";
        let (result, _) = navigate(Mode::Held(text.into()));
        let message = result.unwrap_err();
        assert!(message.starts_with("slicc: navigation held: slicc's Fetch.continueRequest for the document request was refused: "), "{message}");
        assert!(!message.contains("HELD_SECRET") && !message.contains("seven.sliccy.ai/private"), "{message}");
    }

    #[test]
    fn an_error_for_an_answer_the_client_no_longer_owns_does_not_fail_a_committing_navigation() {
        let mut failures = Vec::new();
        for mode in [Mode::LateAfterCommit, Mode::EvidenceFirst, Mode::Duplicate, Mode::Subframe, Mode::DetachFirst] {
            let label = match &mode {
                Mode::LateAfterCommit => "late after commit",
                Mode::EvidenceFirst => "response seen before the error",
                Mode::Duplicate => "duplicate answer",
                Mode::Subframe => "subframe pause",
                _ => "session detached before the error",
            };
            let detach = mode == Mode::DetachFirst;
            let (result, state) = navigate(mode);
            let held = result.as_ref().is_err_and(|message| message.starts_with("slicc: navigation held"));
            if held || !detach && result != Ok(json!({"frameId":"T","loaderId":"L2"})) || !state.borrow().released {
                failures.push(format!("{label}: {result:?}"));
            }
        }
        assert!(failures.is_empty(), "{failures:?}");
    }
}
