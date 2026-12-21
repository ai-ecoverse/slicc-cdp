struct SubscriptionWire {
    peer: Box<dyn Transport>,
    drop_next_resume_reply: bool,
    sent: Rc<RefCell<Vec<Value>>>,
    inbox: VecDeque<String>,
}

impl Transport for SubscriptionWire {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(text).unwrap();
        self.sent.borrow_mut().push(call.clone());
        if call["method"] == "Debugger.resume" && std::mem::take(&mut self.drop_next_resume_reply) {
            return Ok(());
        }
        let result = match call["method"].as_str() {
            Some("Page.createIsolatedWorld") => Some(json!({"executionContextId":8})),
            Some("Debugger.disable") => Some(json!({"unexpected":"cleanup-witness"})),
            _ => None,
        };
        if let Some(result) = result {
            self.inbox.push_back(json!({"id":call["id"],"sessionId":call["sessionId"],"result":result}).to_string());
            return Ok(());
        }
        if call["method"] == "Debugger.enable" {
            self.inbox.push_back(
                subscription_script(call["sessionId"].as_str().unwrap(), "replay", "https://example.test/file.js")
                    .to_string(),
            );
        }
        self.peer.send_text(text)
    }

    fn recv_text(&mut self, deadline: Instant) -> Result<Option<String>, String> {
        if let Some(event) = self.inbox.pop_front() {
            return Ok(Some(event));
        }
        self.peer.recv_text(deadline)
    }
}

fn subscription_context(cdp: &mut Cdp, session: &str, unique: &str, name: &str, origin: &str) {
    cdp.absorb(json!({"method":"Runtime.executionContextCreated","sessionId":session,"params":{"context":{"id":8,"uniqueId":unique,"origin":origin,"name":name,"auxData":{"frameId":"T","isDefault":name.is_empty()}}}}));
}

fn subscription_script(session: &str, id: &str, url: &str) -> Value {
    json!({"method":"Debugger.scriptParsed","sessionId":session,"params":{"executionContextId":8,"scriptId":id,"url":url}})
}

fn subscription_pause(session: &str, id: &str) -> Value {
    json!({"method":"Debugger.paused","sessionId":session,"params":{"reason":"other","callFrames":[{"callFrameId":"call","location":{"scriptId":id},"functionName":"witness"}]}})
}

fn subscription_binding(session: &str, name: &str) -> Value {
    json!({"method":"Runtime.bindingCalled","sessionId":session,"params":{"executionContextId":8,"name":name,"payload":"binding-witness"}})
}

fn subscription_seed() -> (Cdp, Rc<RefCell<PopupState>>, String, Rc<RefCell<Vec<Value>>>) {
    subscription_seed_with_resume_timeout(false)
}

fn subscription_seed_with_resume_timeout(drop_next_resume_reply: bool) -> (Cdp, Rc<RefCell<PopupState>>, String, Rc<RefCell<Vec<Value>>>) {
    let info = own_info("https://example.test/", "ordinary");
    let state = own_state(
        info.clone(),
        PopupFrame::Frame(json!({"id":"T","loaderId":"L0","url":info["url"],"securityOrigin":"https://example.test"})),
    );
    let mut cdp = own_client_from(state.clone(), &info);
    let session = cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap()["sessionId"]
        .as_str()
        .unwrap()
        .to_string();
    let sent = Rc::new(RefCell::new(Vec::new()));
    let peer = std::mem::replace(&mut cdp.ws, Box::new(Pending { inbox: VecDeque::new(), answer: |_| vec![] }));
    cdp.ws = Box::new(SubscriptionWire { peer, drop_next_resume_reply, sent: sent.clone(), inbox: VecDeque::new() });
    cdp.call("Runtime.enable", json!({}), Some(&session)).unwrap();
    subscription_context(&mut cdp, &session, "ordinary", "", "https://example.test");
    (cdp, state, session, sent)
}

fn assert_binding_never_sent(cdp: &mut Cdp, s: &str, sent: &RefCell<Vec<Value>>, params: Value) {
    let from = sent.borrow().len();
    let call = cdp.call("Runtime.addBinding", params.clone(), Some(s));
    let notify = cdp.notify("Runtime.addBinding", params.clone(), Some(s));
    assert!(call.is_err_and(|e| e.starts_with("slicc: refused:")), "call: {params}");
    assert!(notify.is_err_and(|e| e.starts_with("slicc: refused:")), "notify: {params}");
    assert!(sent.borrow()[from..].iter().all(|c| c["method"] != "Runtime.addBinding"));
}

#[test]
fn binding_registration_is_refused_before_the_wire_even_for_a_verified_context() {
    let (mut cdp, _, s, sent) = subscription_seed();
    for name in ["probe", "atob"] {
        for params in [json!({"name":name}), json!({"name":name,"executionContextId":8})] {
            assert_binding_never_sent(&mut cdp, &s, &sent, params);
        }
    }
}

#[test]
fn neither_a_current_nor_a_future_world_name_confines_a_binding() {
    let (mut cdp, _, s, sent) = subscription_seed();
    cdp.absorb(json!({"method":"Runtime.executionContextDestroyed","sessionId":s,"params":{"executionContextId":8,"executionContextUniqueId":"ordinary"}}));
    subscription_context(&mut cdp, &s, "isolated", "current", "https://example.test");
    for name in ["current", "future"] {
        assert_binding_never_sent(&mut cdp, &s, &sent, json!({"name":"probe","executionContextName":name}));
    }
}

#[test]
fn an_empty_world_name_is_refused_like_every_other_binding_form() {
    let (mut cdp, _, s, sent) = subscription_seed();
    for params in [
        json!({"name":"probe","executionContextName":""}),
        json!({"name":"probe","executionContextId":8,"executionContextName":""}),
    ] {
        assert_eq!(cdp.call("Runtime.addBinding", params.clone(), Some(&s)).unwrap_err(), super::PERSISTENT, "call: {params}");
        assert_eq!(cdp.notify("Runtime.addBinding", params.clone(), Some(&s)).unwrap_err(), super::PERSISTENT, "notify: {params}");
        assert_binding_never_sent(&mut cdp, &s, &sent, params);
    }
}

#[test]
fn ordinary_debugger_delivers_replay_pauses_and_cleanup() {
    let (mut cdp, _, s, sent) = subscription_seed();
    let prior = cdp.events.len();
    cdp.call_enable("Debugger.enable", json!({}), Some(&s)).unwrap();
    assert!(cdp.events[prior..].contains(&subscription_script(&s, "replay", "https://example.test/file.js")));
    cdp.absorb(subscription_pause(&s, "replay"));
    assert!(cdp.events[prior..].contains(&subscription_pause(&s, "replay")));
    cdp.call("Debugger.resume", json!({}), Some(&s)).unwrap();
    cdp.absorb(subscription_binding(&s, "placed"));
    assert!(!cdp.events[prior..].contains(&subscription_binding(&s, "placed")));
    cdp.absorb(json!({"method":"Runtime.executionContextsCleared","sessionId":s,"params":{}}));
    subscription_context(&mut cdp, &s, "next-context", "later", "https://example.test");
    let current = cdp.events.len();
    cdp.absorb(subscription_binding(&s, "placed"));
    cdp.absorb(subscription_pause(&s, "replay"));
    assert_eq!(cdp.events.len(), current, "numeric context ID reuse must not transfer the old script");
    assert!(cdp.call("Debugger.getScriptSource", json!({"scriptId":"replay"}), Some(&s)).is_err());
    let params = json!({"name":"placed"});
    cdp.notify("Runtime.removeBinding", params.clone(), Some(&s)).unwrap();
    assert!(sent.borrow().iter().any(|c| c["sessionId"] == s && c["method"] == "Runtime.removeBinding" && c["params"] == params));
    cdp.notify("Debugger.disable", json!({}), Some(&s)).unwrap();
    let prior = cdp.events.len();
    cdp.absorb(subscription_binding(&s, "placed"));
    cdp.absorb(subscription_script(&s, "after", "https://example.test/after.js"));
    assert_eq!(cdp.events.len(), prior);
}

#[test]
fn script_metadata_controls_both_parse_and_later_pause_delivery() {
    let ordinary = "https://example.test/resource.js";
    for (alias, display, embedder, symbols, protect_later, parse, pause) in [
        (false, ordinary, ordinary, ordinary, false, true, true),
        (true, ordinary, POPUP_SEVEN, ordinary, false, false, false),
        (true, ordinary, "not a URL", ordinary, false, false, false),
        (true, ordinary, ordinary, POPUP_SEVEN, false, false, false),
        (true, "bundle.js", "", ordinary, false, true, true),
        (true, POPUP_SEVEN, ordinary, ordinary, false, true, true),
        (false, ordinary, ordinary, ordinary, true, true, false),
    ] {
        let (mut cdp, _, s, sent) = subscription_seed();
        cdp.call("Debugger.enable", json!({}), Some(&s)).unwrap();
        let mut parsed = subscription_script(&s, "current", display);
        parsed["params"]["hasSourceURL"] = json!(alias);
        parsed["params"]["embedderName"] = json!(embedder);
        parsed["params"]["sourceMapURL"] = json!("./metadata.map");
        parsed["params"]["debugSymbols"] = json!([
            {"type":"EmbeddedDWARF"}, {"type":"ExternalDWARF","externalURL":symbols}
        ]);
        let mut paused = subscription_pause(&s, "current");
        paused["params"]["callFrames"][0]["url"] = json!(display);
        paused["params"]["asyncStackTrace"] = json!({"callFrames":[{"scriptId":"current","url":display}]});
        let mark = cdp.events.len();
        let wire = sent.borrow().len();
        cdp.absorb(parsed);
        if protect_later { cdp.protect_resource(&s, embedder); }
        cdp.absorb(paused);
        let events = &cdp.events[mark..];
        assert_eq!(events.iter().any(|e| e["method"] == "Debugger.scriptParsed"), parse, "{display} / {embedder}");
        assert_eq!(events.iter().any(|e| e["method"] == "Debugger.paused"), pause, "{display} / {embedder}");
        assert_eq!(sent.borrow()[wire..].iter().filter(|c| c["sessionId"] == s && c["method"] == "Debugger.resume").count(), usize::from(!pause));
    }
}

#[test]
fn public_pause_is_released_if_a_lock_arrives_before_client_resume() {
    let (mut cdp, _, s, sent) = subscription_seed();
    cdp.call("Debugger.enable", json!({}), Some(&s)).unwrap();
    let mut mapped = subscription_script(&s, "mapped", "https://example.test/a.js");
    mapped["params"]["sourceMapURL"] = json!("./a.map");
    cdp.absorb(mapped.clone());
    assert!(cdp.events.contains(&mapped));
    mapped["params"]["sourceMapURL"] = json!(POPUP_SEVEN);
    cdp.absorb(mapped.clone());
    assert!(!cdp.events.contains(&mapped));
    cdp.absorb(subscription_pause(&s, "replay"));
    assert!(cdp.events.contains(&subscription_pause(&s, "replay")));
    let prior = sent.borrow().len();
    let guard = cdp.guards["T"].clone();
    cdp.absorb(json!({"method":"Page.frameStartedNavigating","sessionId":guard,"params":{"frameId":"T","url":POPUP_SEVEN,"loaderId":"LP"}}));
    assert!(cdp.call("Debugger.resume", json!({}), Some(&s)).is_err());
    assert_eq!(
        sent.borrow()[prior..].iter().filter(|c| c["method"] == "Debugger.resume" && c["sessionId"] == s).count(),
        1
    );
}

#[test]
fn public_pause_resume_ack_consumes_only_the_shown_pause() {
    let (mut cdp, _, s, sent) = subscription_seed();
    for params in [json!({"extra":0}), json!({"maxScriptsCacheSize":-1}), json!({"maxScriptsCacheSize":"0"})] {
        assert!(cdp.call("Debugger.enable", params, Some(&s)).is_err());
    }
    assert!(sent.borrow().iter().all(|c| c["method"] != "Debugger.enable"));
    cdp.call("Debugger.enable", json!({"maxScriptsCacheSize":0}), Some(&s)).unwrap();
    let paused = subscription_pause(&s, "replay");
    let resumed = json!({"method":"Debugger.resumed","sessionId":s,"params":{}});
    cdp.absorb(paused.clone());
    assert!(cdp.events.contains(&paused));
    cdp.call("Debugger.resume", json!({}), Some(&s)).unwrap();
    let wire = sent.borrow().len();
    assert!(cdp.notify("Debugger.resume", json!({}), Some(&s)).is_err());
    assert!(sent.borrow()[wire..].iter().all(|c| c["method"] != "Debugger.resume"));
    let mark = cdp.events.len();
    cdp.absorb(resumed.clone());
    cdp.absorb(resumed.clone());
    assert_eq!(cdp.events[mark..].iter().filter(|e| **e == resumed).count(), 1);
    cdp.absorb(paused);
    cdp.call("Debugger.resume", json!({}), Some(&s)).unwrap();
    let wire = sent.borrow().len();
    let guard = cdp.guards["T"].clone();
    cdp.absorb(json!({"method":"Page.frameStartedNavigating","sessionId":guard,"params":{"frameId":"T","url":POPUP_SEVEN,"loaderId":"LP"}}));
    assert!(cdp.document_locked(&s));
    assert!(sent.borrow()[wire..].iter().all(|c| c["method"] != "Debugger.resume"));
}

#[test]
fn timed_out_resume_refuses_client_retry_but_releases_a_stale_pause() {
    let (mut cdp, _, s, sent) = subscription_seed_with_resume_timeout(true);
    cdp.call("Debugger.enable", json!({}), Some(&s)).unwrap();
    let paused = subscription_pause(&s, "replay");
    cdp.absorb(paused.clone());
    assert!(cdp.events.contains(&paused));
    let resumes = || sent.borrow().iter().filter(|c| c["method"] == "Debugger.resume" && c["sessionId"] == s).count();
    assert_eq!(cdp.call("Debugger.resume", json!({}), Some(&s)).unwrap_err(), "Debugger.resume timed out\n");
    cdp.call("Browser.getVersion", json!({}), None).unwrap();
    assert!(cdp.call("Debugger.resume", json!({}), Some(&s)).is_err());
    assert_eq!(resumes(), 1);
    let guard = cdp.guards["T"].clone();
    cdp.absorb(json!({"method":"Page.frameStartedNavigating","sessionId":guard,"params":{"frameId":"T","url":POPUP_SEVEN,"loaderId":"LP"}}));
    assert!(cdp.document_locked(&s));
    assert_eq!(resumes(), 2);
    assert!(cdp.notify("Debugger.resume", json!({}), Some(&s)).is_err());
    assert_eq!(resumes(), 2);
}

#[test]
fn stale_queued_resumed_retires_the_shown_pause_without_publishing_or_resuming_again() {
    let (mut cdp, _, s, sent) = subscription_seed();
    cdp.call("Debugger.enable", json!({}), Some(&s)).unwrap();
    let paused = subscription_pause(&s, "replay");
    cdp.absorb(paused.clone());
    assert!(cdp.events.contains(&paused));
    let resumed = json!({"method":"Debugger.resumed","sessionId":s,"params":{}});
    cdp.checking_page_events = true;
    cdp.absorb(resumed.clone());
    assert!(cdp.pending_events.iter().any(|p| p.event == resumed));
    let wire = sent.borrow().len();
    cdp.absorb(json!({"method":"Runtime.executionContextsCleared","sessionId":s,"params":{}}));
    cdp.checking_page_events = false;
    cdp.flush_probe_events();
    assert!(!cdp.events.contains(&resumed));
    assert!(cdp.call("Debugger.resume", json!({}), Some(&s)).is_err());
    assert!(sent.borrow()[wire..].iter().all(|c| c["method"] != "Debugger.resume"));
}

#[test]
fn a_guard_only_transition_releases_the_shown_pause_without_a_public_event() {
    let (mut cdp, _, s, sent) = subscription_seed();
    cdp.call("Debugger.enable", json!({}), Some(&s)).unwrap();
    let paused = subscription_pause(&s, "replay");
    cdp.absorb(paused.clone());
    assert!(cdp.events.contains(&paused));
    let guard = cdp.guards["T"].clone();
    cdp.origin_probing = true;
    let wire = sent.borrow().len();
    let mark = cdp.events.len();
    cdp.absorb(json!({"method":"Page.frameStartedNavigating","sessionId":guard,"params":{"frameId":"T","url":POPUP_SEVEN,"loaderId":"LP"}}));
    assert!(cdp.document_locked(&s));
    assert_eq!(cdp.events.len(), mark);
    assert_eq!(sent.borrow()[wire..].iter().filter(|c| c["method"] == "Debugger.resume" && c["sessionId"] == s).count(), 1);
    cdp.origin_probing = false;
    assert!(cdp.call("Debugger.resume", json!({}), Some(&s)).is_err());
    assert_eq!(sent.borrow()[wire..].iter().filter(|c| c["method"] == "Debugger.resume").count(), 1);
}

#[test]
fn subscriptions_refuse_an_observed_dialog_and_a_crashed_renderer() {
    let (mut cdp, _, s, sent) = subscription_seed();
    let guard = cdp.guards["T"].clone();
    cdp.call("Debugger.enable", json!({}), Some(&s)).unwrap();
    cdp.absorb(subscription_pause(&s, "replay"));
    for condition in ["dialog", "crash"] {
        if condition == "dialog" {
            cdp.absorb(json!({"method":"Page.javascriptDialogOpening","sessionId":guard,"params":{"url":"https://example.test/","frameId":"T"}}));
        } else {
            cdp.absorb(json!({"method":"Inspector.targetCrashed","sessionId":guard,"params":{}}));
        }
        let wire = sent.borrow().len();
        for (method, params) in [("Debugger.disable", json!({})), ("Debugger.resume", json!({})), ("Debugger.enable", json!({})),
            ("Runtime.addBinding", json!({"name":"bridge","executionContextId":8})), ("Runtime.removeBinding", json!({"name":"bridge"}))] {
            assert!(cdp.call(method, params, Some(&s)).is_err(), "{condition}: {method}");
            assert!(sent.borrow()[wire..].iter().all(|c| c["method"] != method));
        }
        if condition == "dialog" {
            cdp.absorb(json!({"method":"Page.javascriptDialogClosed","sessionId":guard,"params":{}}));
            cdp.call("Debugger.disable", json!({}), Some(&s)).unwrap();
        }
    }
}

#[test]
fn subscription_setup_does_not_admit_extra_controls_or_take_the_private_lease() {
    let (mut cdp, _, s, sent) = subscription_seed();
    cdp.call("Debugger.enable", json!({}), Some(&s)).unwrap();
    assert!(cdp.eval_attach_early_arm(&s).is_err());
    for (method, params) in [
        ("Debugger.resume", json!({"terminateOnResume":true})),
        ("Debugger.pause", json!({})),
        ("Debugger.setSkipAllPauses", json!({"skip":"yes"})),
        ("Debugger.getScriptSource", json!({"scriptId":"missing"})),
        ("Profiler.startPreciseCoverage", json!({"allowTriggeredUpdates":true})),
        ("Page.addScriptToEvaluateOnNewDocument", json!({"source":"0"})),
        ("Runtime.addBinding", json!({"name":"x","executionContextId":8,"executionContextName":"both"})),
        ("Runtime.addBinding", json!({"name":"x","executionContextId":99})),
    ] {
        assert!(cdp.call(method, params.clone(), Some(&s)).is_err(), "{method}");
        assert!(cdp.notify(method, params, Some(&s)).is_err(), "{method}");
        assert!(sent.borrow().iter().all(|c| c["method"] != method), "{method}");
    }
    assert_eq!(cdp.call("Debugger.disable", json!({}), Some(&s)).unwrap(), json!({}));
    cdp.eval_early.arms.insert(s.clone(), Default::default());
    let from = sent.borrow().len();
    for method in ["Debugger.enable", "Debugger.resume", "Debugger.disable"] {
        assert!(cdp.call(method, json!({}), Some(&s)).is_err());
        assert!(sent.borrow()[from..].iter().all(|c| c["method"] != method));
    }
}

#[test]
fn recovery_preserves_the_debugger_only_in_verified_worlds() {
    let (mut cdp, state, s, sent) = subscription_seed();
    cdp.call("Debugger.enable", json!({}), Some(&s)).unwrap();
    let guard = cdp.guards["T"].clone();
    let sealed = own_error_frame("LE", POPUP_SEVEN);
    state.borrow_mut().frame = PopupFrame::Frame(sealed.clone());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"frame":sealed}}));
    cdp.absorb(json!({"method":"Runtime.executionContextsCleared","sessionId":s,"params":{}}));
    subscription_context(&mut cdp, &s, "sealed-world", "later", "");
    let mark = cdp.events.len();
    cdp.absorb(subscription_binding(&s, "bridge"));
    cdp.absorb(subscription_script(&s, "sealed-id", ""));
    assert_eq!(cdp.events.len(), mark);
    let recovered = json!({"id":"T","loaderId":"L2","url":"https://example.test/recovered","securityOrigin":"https://example.test"});
    state.borrow_mut().frame = PopupFrame::Frame(recovered.clone());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"frame":recovered}}));
    let mark = cdp.events.len();
    cdp.absorb(subscription_binding(&s, "bridge"));
    cdp.absorb(subscription_pause(&s, "sealed-id"));
    assert_eq!(cdp.events.len(), mark);
    assert!(sent.borrow().iter().any(|c| c["method"] == "Debugger.resume" && c["sessionId"] == s));
    cdp.absorb(json!({"method":"Runtime.executionContextsCleared","sessionId":s,"params":{}}));
    subscription_context(&mut cdp, &s, "unplaced-world", "later", "");
    let mark = cdp.events.len();
    cdp.absorb(subscription_binding(&s, "bridge"));
    cdp.absorb(subscription_script(&s, "unplaced-id", "https://example.test/b.js"));
    assert_eq!(cdp.events.len(), mark);
    cdp.absorb(json!({"method":"Runtime.executionContextsCleared","sessionId":s,"params":{}}));
    let world = cdp.call("Page.createIsolatedWorld", json!({"frameId":"T","worldName":"later"}), Some(&s)).unwrap();
    assert_eq!(world["executionContextId"], 8);
    subscription_context(&mut cdp, &s, "recovered-world", "later", "");
    let mark = cdp.events.len();
    cdp.absorb(subscription_binding(&s, "bridge"));
    assert_eq!(cdp.events.len(), mark);
    assert_binding_never_sent(&mut cdp, &s, &sent, json!({"name":"bridge","executionContextId":8}));
    cdp.absorb(subscription_script(&s, "recovered-id", "https://example.test/b.js"));
    assert!(cdp.events[mark..].contains(&subscription_script(&s, "recovered-id", "https://example.test/b.js")));
}

#[test]
fn persistent_subscriptions_never_publish_restricted_documents_and_rescue_the_pause() {
    for variant in ["navigation", "client-redirect", "history", "pending", "sealed", "mixed", "popup", "swap", "protected-script"] {
        let (mut cdp, state, s, sent) = subscription_seed();
        assert_binding_never_sent(&mut cdp, &s, &sent, json!({"name":"placed","executionContextId":8}));
        cdp.call("Debugger.enable", json!({}), Some(&s)).unwrap();
        let guard = cdp.guards["T"].clone();
        if variant == "mixed" {
            subscription_context(&mut cdp, &s, "extension-world", "extension", "chrome-extension://fixture");
        }
        let mut recipient = s.clone();
        let url = if variant == "protected-script" { POPUP_SEVEN } else { "https://example.test/a.js" };
        match variant {
            "pending" => cdp.absorb(json!({"method":"Page.frameStartedNavigating","sessionId":guard,"params":{"frameId":"T","url":POPUP_SEVEN,"loaderId":"LP"}})),
            "popup" => {
                recipient = "popup-session".into();
                cdp.absorb(json!({"method":"Target.attachedToTarget","params":{"sessionId":recipient,"targetInfo":popup_info(POPUP_SEVEN,"private"),"waitingForDebugger":false}}));
            }
            "swap" => {
                cdp.absorb(json!({"method":"Page.frameDetached","sessionId":guard,"params":{"frameId":"T","reason":"swap"}}));
            }
            "protected-script" => {}
            other => {
                if other == "client-redirect" {
                    let hop = "https://example.test/next";
                    cdp.call("Page.navigate", json!({"url":hop}), Some(&s)).unwrap();
                    cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":guard,"params":{
                        "requestId":"R","loaderId":"LP","frameId":"T","type":"Document","documentURL":POPUP_SEVEN,
                        "request":{"url":POPUP_SEVEN},"redirectResponse":{"url":hop,"status":302,"headers":{"Location":POPUP_SEVEN}}
                    }}));
                }
                let frame = match other {
                    "navigation" | "client-redirect" | "history" => json!({"id":"T","loaderId":"LP","url":POPUP_SEVEN,"securityOrigin":"https://seven.sliccy.ai"}),
                    "sealed" => own_error_frame("LE", POPUP_SEVEN),
                    "mixed" => json!({"id":"C","parentId":"T","loaderId":"LC","url":POPUP_SEVEN,"securityOrigin":"https://seven.sliccy.ai"}),
                    _ => unreachable!(),
                };
                state.borrow_mut().frame = if other == "mixed" { PopupFrame::Tree(json!({"frameTree":{"frame":{"id":"T","loaderId":"L0","url":"https://example.test/","securityOrigin":"https://example.test"},"childFrames":[{"frame":frame}]}})) } else { PopupFrame::Frame(frame.clone()) };
                let kind = if other == "history" { "BackForwardCacheRestore" } else { "Navigation" };
                cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"frame":frame,"type":kind}}));
            }
        }
        assert!(!sent.borrow().iter().any(|c| c["method"] == "Runtime.addBinding"), "{variant}");
        assert!(!sent.borrow().iter().any(|c| c["method"] == "Runtime.removeBinding"), "{variant}");
        let mark = cdp.events.len();
        let wire = sent.borrow().len();
        if variant != "protected-script" {
            cdp.absorb(subscription_binding(&recipient, "placed"));
        }
        cdp.absorb(subscription_script(&recipient, "witness", url));
        cdp.absorb(subscription_pause(&recipient, "witness"));
        assert!(
            cdp.events[mark..].iter().all(|e| !matches!(
                e["method"].as_str(),
                Some("Debugger.scriptParsed" | "Debugger.paused" | "Runtime.bindingCalled")
            )),
            "{variant}"
        );
        assert_eq!(
            sent.borrow()[wire..]
                .iter()
                .filter(|c| c["sessionId"] == recipient && c["method"] == "Debugger.resume")
                .count(),
            1,
            "{variant}"
        );
        assert!(cdp.call("Debugger.getScriptSource", json!({"scriptId":"witness"}), Some(&recipient)).is_err());
        assert!(!sent.borrow().iter().any(|c| c["method"] == "Debugger.getScriptSource"));
        if matches!(variant, "sealed" | "mixed" | "pending") {
            assert!(cdp.document_locked(&s));
            assert!(cdp.guard.sealed_allowed("Debugger.disable"));
            assert!(!cdp.guard.sealed_allowed("Runtime.removeBinding"));
            let cleanup = sent.borrow().len();
            assert!(cdp.call("Runtime.removeBinding", json!({"name":"placed"}), Some(&s)).is_err());
            assert!(cdp.call("Debugger.disable", json!({}), Some(&guard)).is_err());
            assert!(cdp.call("Debugger.disable", json!({"extra":true}), Some(&s)).is_err());
            cdp.session_targets.insert("observer".into(), "T".into());
            assert!(cdp.call("Debugger.disable", json!({}), Some("observer")).is_err());
            assert!(sent.borrow()[cleanup..].iter().all(|c| c["method"] != "Runtime.removeBinding" && c["method"] != "Debugger.disable"));
            cdp.notify("Debugger.disable", json!({}), Some(&s)).unwrap();
            assert!(!cdp.subscriptions.contains_key(&s));
            cdp.eval_early.arms.insert(s.clone(), Default::default());
            assert!(cdp.call("Debugger.disable", json!({}), Some(&s)).is_err());
            cdp.eval_early.arms.remove(&s);
            assert_eq!(sent.borrow()[cleanup..].iter().filter(|c| c["method"] == "Debugger.disable" && c["sessionId"] == s).count(), 1);
        } else if matches!(variant, "navigation" | "client-redirect" | "history" | "popup") {
            let cleanup = sent.borrow().len();
            assert!(cdp.call("Debugger.disable", json!({}), Some(&recipient)).is_err());
            assert!(sent.borrow()[cleanup..].iter().all(|c| c["method"] != "Debugger.disable"));
        }
        if variant != "protected-script" {
            assert_binding_never_sent(&mut cdp, &recipient, &sent, json!({"name":"late","executionContextId":8}));
        }
        if matches!(variant, "sealed" | "mixed" | "navigation" | "client-redirect" | "history" | "pending" | "popup") {
            for (method, params) in [
                ("Debugger.enable", json!({})),
                ("Debugger.setSkipAllPauses", json!({"skip":true})), ("Debugger.getScriptSource", json!({"scriptId":"replay"})),
                ("Profiler.startPreciseCoverage", json!({})), ("Profiler.takePreciseCoverage", json!({})),
                ("CSS.startRuleUsageTracking", json!({})), ("CSS.stopRuleUsageTracking", json!({})),
            ] {
                assert!(cdp.call(method, params, Some(&recipient)).is_err(), "{variant} {method}");
                assert!(!sent.borrow()[wire..].iter().any(|c| c["method"] == method));
            }
        }
    }
}

const FETCHED_PAUSE_AS_RELEASED: [(&str, &str); 6] = [
    ("Debugger.scriptParsed", "published"),
    ("Debugger.paused", "published"),
    ("private Debugger.resume", "0"),
    ("Debugger.resume", "forwarded {}"),
    ("Debugger.resumed", "published"),
    ("Debugger.getScriptSource", "forwarded"),
];

fn fetched_script_pause(observed_response: bool, embedder: Option<&str>) -> Vec<(String, String)> {
    let url = "https://example.test/unreceipted.js";
    let (mut cdp, _, s, sent) = subscription_seed();
    cdp.call("Debugger.enable", json!({}), Some(&s)).unwrap();
    if observed_response { coverage_load(&mut cdp, "Script", "L0", url); }
    let shown = |cdp: &mut Cdp, event: Value| {
        let mark = cdp.events.len();
        cdp.absorb(event.clone());
        if cdp.events[mark..].contains(&event) { "published" } else { "withheld" }.to_string()
    };
    let call = |cdp: &mut Cdp, method: &str, params: Value| {
        let from = sent.borrow().len();
        let reply = cdp.call(method, params, Some(&s));
        let forwarded = sent.borrow()[from..].iter().filter(|c| c["method"] == method && c["sessionId"] == s).count();
        match reply {
            Ok(value) if forwarded == 1 && method == "Debugger.resume" => format!("forwarded {value}"),
            _ if forwarded == 1 && method == "Debugger.getScriptSource" => "forwarded".to_string(),
            Err(error) if forwarded == 0 => format!("refused {}", error.trim_end()),
            other => panic!("{method}: forwarded={forwarded} {other:?}"),
        }
    };
    let mut parsed = json!({"method":"Debugger.scriptParsed","sessionId":s,"params":{"executionContextId":8,"scriptId":"fetched","url":url}});
    if let Some(embedder) = embedder { parsed["params"]["embedderName"] = json!(embedder); }
    let mut out = vec![("Debugger.scriptParsed".to_string(), shown(&mut cdp, parsed))];
    let wire = sent.borrow().len();
    out.push(("Debugger.paused".to_string(), shown(&mut cdp, subscription_pause(&s, "fetched"))));
    let private = sent.borrow()[wire..].iter().filter(|c| c["method"] == "Debugger.resume" && c["sessionId"] == s).count();
    out.push(("private Debugger.resume".to_string(), private.to_string()));
    out.push(("Debugger.resume".to_string(), call(&mut cdp, "Debugger.resume", json!({}))));
    out.push(("Debugger.resumed".to_string(), shown(&mut cdp, json!({"method":"Debugger.resumed","sessionId":s,"params":{}}))));
    out.push(("Debugger.getScriptSource".to_string(), call(&mut cdp, "Debugger.getScriptSource", json!({"scriptId":"fetched"}))));
    out
}

#[test]
fn a_pause_in_a_fetched_or_label_named_script_keeps_its_stack_and_one_client_resume() {
    let released: Vec<(String, String)> = FETCHED_PAUSE_AS_RELEASED.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    for observed in [false, true] {
        for embedder in [Some("https://example.test/unreceipted.js"), None] {
            assert_eq!(fetched_script_pause(observed, embedder), released, "{observed} {embedder:?}");
        }
    }
}
