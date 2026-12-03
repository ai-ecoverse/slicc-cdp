struct SubscriptionWire {
    peer: Box<dyn Transport>,
    sent: Rc<RefCell<Vec<Value>>>,
    inbox: VecDeque<String>,
}

impl Transport for SubscriptionWire {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(text).unwrap();
        self.sent.borrow_mut().push(call.clone());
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
    cdp.ws = Box::new(SubscriptionWire { peer, sent: sent.clone(), inbox: VecDeque::new() });
    cdp.call("Runtime.enable", json!({}), Some(&session)).unwrap();
    subscription_context(&mut cdp, &session, "ordinary", "", "https://example.test");
    (cdp, state, session, sent)
}

#[test]
fn ordinary_subscriptions_deliver_replay_bindings_pauses_and_cleanup() {
    let (mut cdp, _, s, sent) = subscription_seed();
    for params in [
        json!({"name":"all"}),
        json!({"name":"placed","executionContextId":8}),
        json!({"name":"named","executionContextName":"later"}),
    ] {
        cdp.notify("Runtime.addBinding", params.clone(), Some(&s)).unwrap();
        assert!(sent
            .borrow()
            .iter()
            .any(|c| c["sessionId"] == s && c["method"] == "Runtime.addBinding" && c["params"] == params));
    }
    let prior = cdp.events.len();
    cdp.call_enable("Debugger.enable", json!({}), Some(&s)).unwrap();
    assert!(cdp.events[prior..].contains(&subscription_script(&s, "replay", "https://example.test/file.js")));
    cdp.absorb(subscription_pause(&s, "replay"));
    assert!(cdp.events[prior..].contains(&subscription_pause(&s, "replay")));
    cdp.call("Debugger.resume", json!({}), Some(&s)).unwrap();
    for name in ["all", "placed"] {
        cdp.absorb(subscription_binding(&s, name));
        assert!(cdp.events[prior..].contains(&subscription_binding(&s, name)));
    }
    cdp.absorb(json!({"method":"Runtime.executionContextsCleared","sessionId":s,"params":{}}));
    subscription_context(&mut cdp, &s, "named-context", "later", "https://example.test");
    cdp.absorb(subscription_binding(&s, "named"));
    assert!(cdp.events[prior..].contains(&subscription_binding(&s, "named")));
    let current = cdp.events.len();
    cdp.absorb(subscription_binding(&s, "placed"));
    cdp.absorb(subscription_pause(&s, "replay"));
    assert_eq!(cdp.events.len(), current, "numeric context ID reuse must not transfer the old binding or script");
    assert!(cdp.call("Debugger.getScriptSource", json!({"scriptId":"replay"}), Some(&s)).is_err());
    cdp.notify("Runtime.removeBinding", json!({"name":"named"}), Some(&s)).unwrap();
    cdp.notify("Debugger.disable", json!({}), Some(&s)).unwrap();
    let prior = cdp.events.len();
    cdp.absorb(subscription_binding(&s, "named"));
    cdp.absorb(subscription_script(&s, "after", "https://example.test/after.js"));
    assert_eq!(cdp.events.len(), prior);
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
    cdp.call("Debugger.disable", json!({}), Some(&s)).unwrap();
    cdp.eval_early.arms.insert(s.clone(), Default::default());
    let from = sent.borrow().len();
    for method in ["Debugger.enable", "Debugger.resume", "Debugger.disable"] {
        assert!(cdp.call(method, json!({}), Some(&s)).is_err());
        assert!(sent.borrow()[from..].iter().all(|c| c["method"] != method));
    }
}

#[test]
fn recovery_reuses_the_registration_not_the_sealed_document_or_its_script_ids() {
    let (mut cdp, state, s, sent) = subscription_seed();
    cdp.call("Debugger.enable", json!({}), Some(&s)).unwrap();
    cdp.call("Runtime.addBinding", json!({"name":"bridge","executionContextName":"later"}), Some(&s)).unwrap();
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
    subscription_context(&mut cdp, &s, "recovered-world", "later", "");
    cdp.absorb(subscription_binding(&s, "bridge"));
    cdp.absorb(subscription_script(&s, "recovered-id", "https://example.test/b.js"));
    assert!(cdp.events[mark..].contains(&subscription_binding(&s, "bridge")));
    assert!(cdp.events[mark..].contains(&subscription_script(&s, "recovered-id", "https://example.test/b.js")));
}

#[test]
fn persistent_subscriptions_never_publish_restricted_documents_and_rescue_the_pause() {
    for variant in ["navigation", "pending", "sealed", "mixed", "popup", "swap", "protected-script"] {
        let (mut cdp, state, s, sent) = subscription_seed();
        cdp.call("Runtime.addBinding", json!({"name":"all"}), Some(&s)).unwrap();
        cdp.call("Debugger.enable", json!({}), Some(&s)).unwrap();
        let guard = cdp.guards["T"].clone();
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
                let frame = match other {
                    "navigation" => json!({"id":"T","loaderId":"LP","url":POPUP_SEVEN,"securityOrigin":"https://seven.sliccy.ai"}),
                    "sealed" => own_error_frame("LE", POPUP_SEVEN),
                    "mixed" => json!({"id":"C","parentId":"T","loaderId":"LC","url":POPUP_SEVEN,"securityOrigin":"https://seven.sliccy.ai"}),
                    _ => unreachable!(),
                };
                state.borrow_mut().frame = if other == "mixed" { PopupFrame::Tree(json!({"frameTree":{"frame":{"id":"T","loaderId":"L0","url":"https://example.test/","securityOrigin":"https://example.test"},"childFrames":[{"frame":frame}]}})) } else { PopupFrame::Frame(frame.clone()) };
                cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"frame":frame}}));
            }
        }
        let mark = cdp.events.len();
        let wire = sent.borrow().len();
        if variant != "protected-script" {
            cdp.absorb(subscription_binding(&recipient, "all"));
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
        if matches!(variant, "sealed" | "mixed" | "navigation" | "pending" | "popup") {
            for (method, params) in [
                ("Runtime.addBinding", json!({"name":"late"})), ("Debugger.enable", json!({})),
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
