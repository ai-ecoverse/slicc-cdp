const COVERAGE_URL: &str = "https://example.test/file.js";

fn coverage_sheet(s: &str, id: &str, frame: &str) -> Value {
    json!({"method":"CSS.styleSheetAdded","sessionId":s,"params":{"header":{"frameId":frame,"styleSheetId":id,"sourceURL":COVERAGE_URL,"origin":"regular","isInline":false}}})
}

fn coverage_network_event(session: &str, id: &str, kind: &str, frame: &str, loader: &str, url: &str, status: Option<u16>) -> Value {
    let mut params = json!({"requestId":id,"type":kind,"frameId":frame,"loaderId":loader});
    let method = if let Some(status) = status {
        params["response"] = json!({"url":url,"status":status,"headers":{}});
        "Network.responseReceived"
    } else {
        params["request"] = json!({"url":url,"method":"GET","headers":{}});
        "Network.requestWillBeSent"
    };
    json!({"method":method,"sessionId":session,"params":params})
}

fn coverage_network(cdp: &mut Cdp, session: &str, id: &str, kind: &str, frame: &str, loader: &str, url: &str, response: bool) {
    cdp.absorb(coverage_network_event(session, id, kind, frame, loader, url, response.then_some(200)));
}

fn coverage_load(cdp: &mut Cdp, kind: &str, loader: &str, url: &str) {
    let observer = cdp.guards["T"].clone();
    for response in [false, true] {
        coverage_network(cdp, &observer, &format!("{loader}-{kind}-{url}"), kind, "T", loader, url, response);
    }
}

#[test]
fn fetched_coverage_needs_a_correlated_final_response_before_publication() {
    for kind in ["Script", "Stylesheet"] {
        for (evidence, public) in [("none",false),("request",false),("loader",false),("frame",false),("kind",false),("id",false),("complete",true)] {
            let (mut cdp, _, s) = coverage_seed();
            coverage_setup(&mut cdp, &s);
            let observer = cdp.guards["T"].clone();
            let url = "https://example.test/fetched";
            if evidence != "none" {
                coverage_network(&mut cdp, &observer, "R", kind, "T", "L0", url, false);
                if evidence != "request" {
                    coverage_network(&mut cdp, &observer, if evidence == "id" { "other" } else { "R" },
                        if evidence == "kind" { "Image" } else { kind }, if evidence == "frame" { "child" } else { "T" },
                        if evidence == "loader" { "old" } else { "L0" }, url, true);
                }
            }
            let (event, method, key) = if kind == "Script" {
                let mut event = subscription_script(&s, "current", COVERAGE_URL);
                event["params"]["embedderName"] = json!(url);
                (event, "Debugger.getScriptSource", "scriptId")
            } else {
                let mut event = coverage_sheet(&s, "current", "T");
                event["params"]["header"]["sourceURL"] = json!(url);
                event["params"]["header"]["isInline"] = json!(false);
                (event, "CSS.getStyleSheetText", "styleSheetId")
            };
            let mark = cdp.events.len();
            cdp.absorb(event.clone());
            assert_eq!(cdp.events[mark..].contains(&event), public, "{kind} {evidence} publication");
            assert_eq!(cdp.call(method, json!({key:"current"}), Some(&s)).is_ok(), public, "{kind} {evidence} read");
            let (pull, field) = if kind == "Script" { ("Profiler.takePreciseCoverage", "result") } else { ("CSS.stopRuleUsageTracking", "ruleUsage") };
            let sample = cdp.call(pull, json!({}), Some(&s)).unwrap();
            assert_eq!(sample[field].as_array().unwrap().iter().any(|r| r[key] == "current"), public, "{kind} {evidence} sample");
        }
    }
}

#[test]
fn coverage_reload_uses_only_the_new_loaders_responses() {
    let (mut cdp, state, s) = coverage_seed();
    coverage_setup(&mut cdp, &s);
    let read = |cdp: &mut Cdp, method: &str, key: &str, id: &str| cdp.call(method, json!({key:id}), Some(&s));
    let guard = cdp.guards["T"].clone();
    let frame = json!({"id":"T","loaderId":"NEW","url":"https://example.test/","securityOrigin":"https://example.test"});
    state.borrow_mut().frame = PopupFrame::Frame(frame.clone());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"frame":frame}}));
    cdp.absorb(json!({"method":"Runtime.executionContextsCleared","sessionId":s,"params":{}}));
    subscription_context(&mut cdp, &s, "after-reload", "", "https://example.test");
    for (kind, method, key) in [("Script","Debugger.getScriptSource","scriptId"),("Stylesheet","CSS.getStyleSheetText","styleSheetId")] {
        let publish = |cdp: &mut Cdp, id| {
            let event = if kind == "Script" { subscription_script(&s, id, COVERAGE_URL) } else { coverage_sheet(&s, id, "T") };
            let mark = cdp.events.len();
            cdp.absorb(event.clone());
            cdp.events[mark..].contains(&event)
        };
        assert!(read(&mut cdp, method, key, "replay").is_err());
        assert!(!publish(&mut cdp, "before-response"));
        coverage_load(&mut cdp, kind, "NEW", COVERAGE_URL);
        assert!(read(&mut cdp, method, key, "before-response").is_err());
        assert!(publish(&mut cdp, "current"));
        assert!(read(&mut cdp, method, key, "current").is_ok());
    }
    coverage_sample(&mut cdp, &s, "current");
}

#[test]
fn coverage_correlates_an_ordinary_redirect_and_rechecks_ambiguous_resources() {
    let (mut cdp, _, s) = coverage_seed();
    coverage_setup(&mut cdp, &s);
    let guard = cdp.guards["T"].clone();
    let start = "https://example.test/script?version=1";
    let end = "https://static.example.test/script";
    coverage_network(&mut cdp, &guard, "hop", "Script", "T", "L0", start, false);
    cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":guard,"params":{"requestId":"hop","type":"Script","frameId":"T","loaderId":"L0",
        "redirectResponse":{"url":start,"status":302,"headers":{"Location":end}},"request":{"url":end,"method":"GET"}}}));
    coverage_network(&mut cdp, &guard, "hop", "Script", "T", "L0", end, true);
    let mut event = subscription_script(&s, "current", COVERAGE_URL);
    event["params"]["embedderName"] = json!(start);
    cdp.absorb(event.clone());
    let read = |cdp: &mut Cdp| cdp.call("Debugger.getScriptSource", json!({"scriptId":"current"}), Some(&s));
    assert!(cdp.events.contains(&event) && read(&mut cdp).is_ok());
    coverage_network(&mut cdp, &guard, "another", "Script", "T", "L0", start, false);
    assert!(read(&mut cdp).is_ok());
    event["params"]["scriptId"] = json!("ambiguous");
    let mark = cdp.events.len();
    cdp.absorb(event.clone());
    assert!(!cdp.events[mark..].contains(&event));
    cdp.absorb(json!({"method":"Network.loadingFailed","sessionId":guard,"params":{"requestId":"hop","type":"Script","errorText":"cancelled"}}));
    assert!(read(&mut cdp).is_err());
    let sample = cdp.call("Profiler.takePreciseCoverage", json!({}), Some(&s)).unwrap();
    assert!(!sample["result"].as_array().unwrap().iter().any(|r| r["scriptId"] == "current"));
}

fn coverage_profiles(s: &str) -> [Value; 2] {
    ["Profiler.consoleProfileStarted", "Profiler.consoleProfileFinished"].map(|method| {
        let mut event = json!({"method":method,"sessionId":s,"params":{"id":"profile","title":"ordinary profile","location":{"scriptId":"replay","lineNumber":0}}});
        if method == "Profiler.consoleProfileFinished" { event["params"]["profile"] = json!({"nodes":[]}); }
        event
    })
}

fn coverage_cpu_profile() -> Value {
    let node = |id, script, name| json!({"id":id,"callFrame":{"scriptId":script,"functionName":name,"url":COVERAGE_URL,"lineNumber":0,"columnNumber":0},"positionTicks":[{"line":17,"ticks":3}],"deoptReason":"dependency changed"});
    let mut root = node(1, "replay", "ordinaryFn");
    root["children"] = json!([2,3]);
    json!({"nodes":[root,node(2,"current","protectedFn"),node(3,"absent","unseenFn")],"startTime":0,"endTime":3,"samples":[1,2,3],"timeDeltas":[1,1,1]})
}

struct CoverageWire {
    peer: Box<dyn Transport>,
    profile: Value,
    before_reply: fn(&Value) -> Option<Value>,
    inbox: VecDeque<String>,
}

impl Transport for CoverageWire {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let msg: Value = serde_json::from_str(text).unwrap();
        let s = msg["sessionId"].as_str().unwrap_or("");
        let ids = ["replay", "child", "current", "unseen"];
        let result = match msg["method"].as_str().unwrap() {
            "Debugger.enable" => {
                let mut child = subscription_script(s, "child", COVERAGE_URL);
                child["params"]["executionContextId"] = json!(9);
                child["params"]["executionContextAuxData"] = json!({"frameId":"C"});
                self.inbox.push_back(child.to_string());
                return self.peer.send_text(text);
            }
            "CSS.enable" => {
                self.inbox.push_back(coverage_sheet(s, "child", "C").to_string());
                self.inbox.push_back(coverage_sheet(s, "replay", "T").to_string());
                return self.peer.send_text(text);
            }
            "Debugger.getScriptSource" if msg["params"]["scriptId"] == "current" => json!({"scriptSource":format!("void 0;\n//# sourceURL={COVERAGE_URL}")}),
            "Debugger.getScriptSource" => json!({"scriptSource":"ordinary source","unprojected":"fixture"}),
            "CSS.getStyleSheetText" => json!({"text":"ordinary sheet"}),
            "Profiler.takePreciseCoverage" | "Profiler.getBestEffortCoverage" => {
                self.inbox.push_back(subscription_script(s, "unseen", COVERAGE_URL).to_string());
                let rows = ids.into_iter().map(|id| (id, COVERAGE_URL)).chain([("current", POPUP_SEVEN)]);
                json!({"timestamp":123,"result":rows.map(|(id,url)| json!({"scriptId":id,"url":url,"functions":[{"functionName":id,"ranges":[{"startOffset":0,"endOffset":8,"count":2}],"isBlockCoverage":true}]})).collect::<Vec<_>>()})
            }
            "Profiler.stop" => json!({"profile":self.profile}),
            "CSS.stopRuleUsageTracking" => {
                self.inbox.push_back(coverage_sheet(s, "unseen", "T").to_string());
                json!({"ruleUsage":ids.map(|id| json!({"styleSheetId":id,"startOffset":0,"endOffset":8,"used":true}))})
            }
            _ => return self.peer.send_text(text),
        };
        if let Some(event) = (self.before_reply)(&msg) { self.inbox.push_back(event.to_string()); }
        self.inbox.push_back(json!({"sessionId":s,"id":msg["id"],"result":result}).to_string());
        Ok(())
    }

    fn recv_text(&mut self, until: Instant) -> Result<Option<String>, String> {
        if let Some(value) = self.inbox.pop_front() {
            Ok(Some(value))
        } else {
            self.peer.recv_text(until)
        }
    }
}

fn coverage_seed() -> (Cdp, Rc<RefCell<PopupState>>, String) {
    coverage_seed_with(|_| None)
}

fn coverage_seed_with(before_reply: fn(&Value) -> Option<Value>) -> (Cdp, Rc<RefCell<PopupState>>, String) {
    coverage_seed_with_profile(before_reply, coverage_cpu_profile())
}

fn coverage_seed_with_profile(before_reply: fn(&Value) -> Option<Value>, profile: Value) -> (Cdp, Rc<RefCell<PopupState>>, String) {
    let (mut cdp, state, s, _) = subscription_seed();
    coverage_load(&mut cdp, "Stylesheet", "L0", COVERAGE_URL);
    let peer = std::mem::replace(&mut cdp.ws, Box::new(Pending { inbox: VecDeque::new(), answer: |_| vec![] }));
    cdp.ws = Box::new(CoverageWire { peer, profile, before_reply, inbox: VecDeque::new() });
    (cdp, state, s)
}

fn coverage_setup(cdp: &mut Cdp, s: &str) {
    for (method, params) in [
        ("Profiler.enable", json!({})),
        ("Profiler.startPreciseCoverage", json!({"callCount":true,"detailed":true})),
        ("Debugger.enable", json!({})),
        ("Debugger.setSkipAllPauses", json!({"skip":true})),
        ("DOM.enable", json!({})),
        ("CSS.enable", json!({})),
        ("CSS.startRuleUsageTracking", json!({})),
    ] {
        cdp.call(method, params, Some(s)).unwrap_or_else(|e| panic!("{method}: {e}"));
    }
}

fn coverage_sample(cdp: &mut Cdp, s: &str, expected: &str) {
    let js = cdp.call("Profiler.takePreciseCoverage", json!({}), Some(s)).unwrap();
    assert_eq!(js["timestamp"], 123);
    assert_eq!(js["result"].as_array().unwrap().len(), 1, "{js}");
    assert_eq!(js["result"][0]["scriptId"], expected);
    assert_eq!(js["result"][0]["functions"][0]["ranges"][0]["count"], 2);
    let css = cdp.call("CSS.stopRuleUsageTracking", json!({}), Some(s)).unwrap();
    assert_eq!(css["ruleUsage"], json!([{"styleSheetId":expected,"startOffset":0,"endOffset":8,"used":true}]));
}

#[test]
fn coverage_observation_without_a_client_debugger_neither_probes_nor_publishes_parses() {
    let (mut cdp, _, s, sent) = subscription_seed();
    for setup in [None, Some("Runtime.addBinding"), Some("Profiler.startPreciseCoverage"), Some("Debugger.disable")] {
        if let Some(method) = setup {
            if method == "Debugger.disable" {
                cdp.call("Debugger.enable", json!({}), Some(&s)).unwrap();
            }
            if method == "Runtime.addBinding" {
                assert_binding_never_sent(&mut cdp, &s, &sent, json!({"name":"subscriber"}));
            } else {
                cdp.call(method, json!({}), Some(&s)).unwrap();
            }
        }
        sent.borrow_mut().clear();
        let mark = cdp.events.len();
        for i in 0..5 {
            let mut event = subscription_script(&s, &i.to_string(), COVERAGE_URL);
            if i == 4 { event["method"] = json!("Debugger.scriptFailedToParse"); }
            cdp.absorb(event);
        }
        assert_eq!(cdp.events.len(), mark, "after {setup:?}");
        assert!(sent.borrow().is_empty(), "after {setup:?}: {:?}", sent.borrow());
        assert!(!cdp.subscriptions.contains_key(&s), "after {setup:?}");
    }
}

#[test]
fn css_coverage_does_not_need_a_client_debugger_or_binding() {
    let (mut cdp, _, s) = coverage_seed();
    for method in ["DOM.enable", "CSS.enable", "CSS.startRuleUsageTracking"] {
        cdp.call(method, json!({}), Some(&s)).unwrap();
    }
    assert!(cdp.events.contains(&coverage_sheet(&s, "replay", "T")));
    let text = cdp.call("CSS.getStyleSheetText", json!({"styleSheetId":"replay"}), Some(&s)).unwrap();
    assert_eq!(text["text"], "ordinary sheet");
    let css = cdp.call("CSS.stopRuleUsageTracking", json!({}), Some(&s)).unwrap();
    assert_eq!(css["ruleUsage"], json!([{"styleSheetId":"replay","startOffset":0,"endOffset":8,"used":true}]));
    cdp.notify("CSS.disable", json!({}), Some(&s)).unwrap();
    assert!(cdp.call("CSS.getStyleSheetText", json!({"styleSheetId":"replay"}), Some(&s)).is_err());
    cdp.call("CSS.enable", json!({}), Some(&s)).unwrap();
    assert_eq!(cdp.call("CSS.getStyleSheetText", json!({"styleSheetId":"replay"}), Some(&s)).unwrap(), text);
    assert!(!cdp.subscriptions.contains_key(&s));
}

#[test]
fn coverage_ordinary_stock_commands_read_only_published_sources_and_ranges() {
    let (mut cdp, _, s) = coverage_seed();
    coverage_setup(&mut cdp, &s);
    assert!(cdp.events.contains(&coverage_sheet(&s, "replay", "T")));
    assert!(!cdp.events.contains(&coverage_sheet(&s, "child", "C")));
    for (method, key, field, expected) in [
        ("Debugger.getScriptSource", "scriptId", "scriptSource", "ordinary source"),
        ("CSS.getStyleSheetText", "styleSheetId", "text", "ordinary sheet"),
    ] {
        assert_eq!(cdp.call(method, json!({key:"replay"}), Some(&s)).unwrap()[field], expected);
        assert!(cdp.call(method, json!({key:"child"}), Some(&s)).is_err());
    }
    coverage_sample(&mut cdp, &s, "replay");
    for method in ["Profiler.stopPreciseCoverage", "Profiler.disable", "Debugger.disable", "CSS.disable", "DOM.disable"]
    {
        cdp.notify(method, json!({}), Some(&s)).unwrap();
    }
}

#[test]
fn coverage_judges_source_comments_by_the_script_embedder_or_sheet_kind() {
    for (script, inline, alias, loaded, display, expected) in [
        (true, false, true, "", COVERAGE_URL, true),
        (true, false, true, COVERAGE_URL, POPUP_SEVEN, true),
        (true, false, true, POPUP_SEVEN, COVERAGE_URL, false),
        (true, false, true, "not a URL", COVERAGE_URL, false),
        (true, false, true, "data:text/javascript,1", COVERAGE_URL, true),
        (true, false, false, "blob:https://example.test/abc", COVERAGE_URL, true),
        (true, false, false, "blob:null/abc", COVERAGE_URL, false),
        (true, false, false, "https://example.test/", "https://example.test/", false),
        (false, false, false, "", "", true),
        (false, false, false, "", "blob:https://example.test/abc", true),
        (false, false, true, "", "", false),
        (false, true, true, "", POPUP_SEVEN, true),
        (false, false, false, "", COVERAGE_URL, true),
        (false, false, false, "", POPUP_SEVEN, false),
        (false, false, true, "", COVERAGE_URL, false),
    ] {
        let (mut cdp, _, s) = if expected { coverage_seed() } else { coverage_seed_with(|msg| {
            assert!(!matches!(msg["method"].as_str(), Some("Debugger.getScriptSource" | "CSS.getStyleSheetText")), "unpublished source read forwarded: {msg}");
            None
        }) };
        coverage_setup(&mut cdp, &s);
        if loaded == "https://example.test/" { coverage_load(&mut cdp, "Document", "L0", loaded); }
        let (event, method, key) = if script {
            let mut event = subscription_script(&s, "current", display);
            event["params"]["hasSourceURL"] = json!(alias);
            event["params"]["embedderName"] = json!(loaded);
            (event, "Debugger.getScriptSource", "scriptId")
        } else {
            let mut event = coverage_sheet(&s, "current", "T");
            let h = &mut event["params"]["header"];
            h["sourceURL"] = json!(display);
            h["hasSourceURL"] = json!(alias);
            h["isInline"] = json!(inline);
            if !display.starts_with("blob:") { h["sourceMapURL"] = json!("./sheet.map"); }
            (event, "CSS.getStyleSheetText", "styleSheetId")
        };
        let mark = cdp.events.len();
        cdp.absorb(event.clone());
        assert_eq!(cdp.events[mark..].iter().any(|e| e["method"] == event["method"]), expected, "{event}");
        let source = cdp.call(method, json!({key:"current"}), Some(&s));
        assert_eq!(source.is_ok(), expected, "{event}");
        if script && loaded.is_empty() {
            assert_eq!(source.unwrap()["scriptSource"], format!("void 0;\n//# sourceURL={COVERAGE_URL}"));
        }
        if script {
            for method in ["Profiler.takePreciseCoverage", "Profiler.getBestEffortCoverage"] {
                let sample = cdp.call(method, json!({}), Some(&s)).unwrap();
                assert_eq!(sample["result"].as_array().unwrap().iter().filter(|r| r[key] == "current").count(), usize::from(expected), "{method}: {event}");
            }
        } else {
            let sample = cdp.call("CSS.stopRuleUsageTracking", json!({}), Some(&s)).unwrap();
            assert_eq!(sample["ruleUsage"].as_array().unwrap().iter().any(|r| r[key] == "current"), expected, "{event}");
        }
    }
}

#[test]
fn coverage_data_sheet_uses_the_header_owner_node() {
    for (node, observed_response, public) in [(None, false, false), (Some(0), false, false), (Some(42), false, true), (None, true, false), (Some(42), true, true)] {
        let (mut cdp, _, s) = coverage_seed();
        coverage_setup(&mut cdp, &s);
        let mut sheet = coverage_sheet(&s, "current", "T");
        let h = &mut sheet["params"]["header"];
        let url = "data:text/css,body{}";
        if observed_response { coverage_load(&mut cdp, "Stylesheet", "L0", url); }
        h["sourceURL"] = json!(url);
        if let Some(id) = node { h["ownerNode"] = json!(id); }
        let mark = cdp.events.len();
        cdp.absorb(sheet.clone());
        assert_eq!(cdp.events[mark..].contains(&sheet), public);
        assert_eq!(cdp.call("CSS.getStyleSheetText", json!({"styleSheetId":"current"}), Some(&s)).is_ok(), public);
        let sample = cdp.call("CSS.stopRuleUsageTracking", json!({}), Some(&s)).unwrap();
        assert_eq!(sample["ruleUsage"].as_array().unwrap().iter().any(|r| r["styleSheetId"] == "current"), public);
    }
}

#[test]
fn coverage_inline_receipt_uses_the_original_commit_through_history_changes() {
    let (mut cdp, state, s) = coverage_seed();
    coverage_setup(&mut cdp, &s);
    let guard = cdp.guards["T"].clone();
    let original = "https://example.test/document";
    let history = "https://example.test/later";
    coverage_network(&mut cdp, &guard, "L1", "Document", "T", "L1", original, false);
    let mut frame = json!({"id":"T","loaderId":"L1","url":original,"urlFragment":"#first","securityOrigin":"https://example.test"});
    state.borrow_mut().frame = PopupFrame::Frame(frame.clone());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"frame":frame,"type":"Navigation"}}));
    cdp.absorb(json!({"method":"Runtime.executionContextsCleared","sessionId":s,"params":{}}));
    subscription_context(&mut cdp, &s, "new-world", "", "https://example.test");
    let mut script = subscription_script(&s, "current", COVERAGE_URL);
    script["params"]["embedderName"] = json!(original);
    cdp.absorb(script.clone());
    let read = |cdp: &mut Cdp| cdp.call("Debugger.getScriptSource", json!({"scriptId":"current"}), Some(&s));
    assert!(cdp.events.contains(&script) && read(&mut cdp).is_ok());
    frame["url"] = json!(history);
    frame.as_object_mut().unwrap().remove("urlFragment");
    state.borrow_mut().frame = PopupFrame::Frame(frame);
    cdp.absorb(json!({"method":"Page.navigatedWithinDocument","sessionId":guard,"params":{"frameId":"T","url":history,"navigationType":"historyApi"}}));
    assert!(read(&mut cdp).is_ok());
    let sampled = |cdp: &mut Cdp| cdp.call("Profiler.takePreciseCoverage", json!({}), Some(&s)).unwrap()["result"].as_array().unwrap().iter().any(|r| r["scriptId"] == "current");
    assert!(sampled(&mut cdp));
    let mut other = subscription_script(&s, "history-only", history);
    let mark = cdp.events.len();
    cdp.absorb(other.clone());
    assert!(!cdp.events[mark..].contains(&other));
    coverage_network(&mut cdp, &guard, "pending", "Script", "T", "L1", original, false);
    assert!(read(&mut cdp).is_err());
    assert!(!sampled(&mut cdp));
    other["params"]["embedderName"] = json!(original);
    let mark = cdp.events.len();
    cdp.absorb(other.clone());
    assert!(!cdp.events[mark..].contains(&other));
}

#[test]
fn coverage_source_comments_cannot_replace_a_failed_page_read() {
    let (mut cdp, state, s) = coverage_seed();
    coverage_setup(&mut cdp, &s);
    state.borrow_mut().frame = PopupFrame::Error;
    let mut eval = subscription_script(&s, "current", COVERAGE_URL);
    eval["params"]["embedderName"] = json!("");
    eval["params"]["hasSourceURL"] = json!(true);
    let mut sheet = coverage_sheet(&s, "current", "T");
    sheet["params"]["header"]["isInline"] = json!(true);
    sheet["params"]["header"]["hasSourceURL"] = json!(true);
    let mark = cdp.events.len();
    cdp.absorb(eval);
    cdp.absorb(sheet);
    cdp.absorb(subscription_pause(&s, "replay"));
    cdp.absorb(coverage_profiles(&s)[1].clone());
    assert_eq!(cdp.events.len(), mark);
    for (method, params) in [
        ("Debugger.getScriptSource", json!({"scriptId":"replay"})),
        ("CSS.getStyleSheetText", json!({"styleSheetId":"replay"})),
        ("Profiler.takePreciseCoverage", json!({})),
        ("CSS.stopRuleUsageTracking", json!({})),
        ("Profiler.stop", json!({})),
    ] { assert!(cdp.call(method, params, Some(&s)).is_err(), "{method}"); }
}

#[test]
fn coverage_retirement_advances_even_before_the_first_source_observation() {
    let (mut cdp, _, s) = coverage_seed();
    cdp.coverage_sources.remove(&s);
    cdp.retire_subscription_worlds(&s);
    let event = coverage_sheet(&s, "first", "T");
    assert_eq!(cdp.queued_subscription_world(&event), Some((1, None)));
}

#[test]
fn cpu_profiles_keep_the_graph_but_not_unplaced_function_names() {
    let (mut cdp, _, s) = coverage_seed();
    cdp.call("Debugger.enable", json!({}), Some(&s)).unwrap();
    let mut hidden = subscription_script(&s, "current", COVERAGE_URL);
    hidden["params"]["hasSourceURL"] = json!(true);
    hidden["params"]["embedderName"] = json!(POPUP_SEVEN);
    cdp.absorb(hidden);
    let mut event = coverage_profiles(&s)[1].clone();
    event["params"]["profile"] = coverage_cpu_profile();
    let mark = cdp.events.len();
    cdp.absorb(event);
    let reply = cdp.call("Profiler.stop", json!({}), Some(&s)).unwrap();
    let check = |profile: &Value| {
        assert_eq!(profile["nodes"][0]["callFrame"]["functionName"], "ordinaryFn");
        assert_eq!(profile["nodes"][0]["children"], json!([2,3]));
        assert_eq!(profile["samples"], json!([1,2,3]));
        assert_eq!(profile["nodes"][0]["positionTicks"], json!([{"line":17,"ticks":3}]));
        assert_eq!(profile["nodes"][0]["deoptReason"], "dependency changed");
        for node in &profile["nodes"].as_array().unwrap()[1..] {
            assert_eq!(node["callFrame"], json!({"functionName":"","scriptId":"0","url":"","lineNumber":-1,"columnNumber":-1}));
            assert!(node.get("positionTicks").is_none() && node.get("deoptReason").is_none(), "{node}");
        }
    };
    check(&reply["profile"]);
    let finish = cdp.events[mark..].iter().find(|e| e["method"] == "Profiler.consoleProfileFinished").unwrap();
    check(&finish["params"]["profile"]);
    cdp.call("Debugger.disable", json!({}), Some(&s)).unwrap();
    check(&cdp.call("Profiler.stop", json!({}), Some(&s)).unwrap()["profile"]);
}

fn console_cpu_profile(cdp: &mut Cdp, s: &str, profile: &Value) -> Option<Value> {
    let mut event = coverage_profiles(s)[1].clone();
    event["params"]["profile"] = profile.clone();
    let mark = cdp.events.len();
    cdp.absorb(event);
    cdp.events[mark..].iter().find(|e| e["method"] == "Profiler.consoleProfileFinished").map(|e| e["params"]["profile"].clone())
}

#[test]
fn cpu_profiles_preserve_only_scriptless_v8_pseudo_names() {
    let rows = [
        ("(root)", "0", "", "(root)"), ("(program)", "0", "", "(program)"),
        ("(idle)", "0", "", "(idle)"), ("(garbage collector)", "0", "", "(garbage collector)"),
        ("(unknown)", "0", "", ""), ("(root)", "missing", "", ""), ("(idle)", "0", COVERAGE_URL, ""),
    ];
    let nodes: Vec<_> = rows.iter().enumerate().map(|(i, (name, script, url, _))| json!({"id":i+1,
        "callFrame":{"functionName":name,"scriptId":script,"url":url,"lineNumber":-1,"columnNumber":-1}})).collect();
    let profile = json!({"nodes":nodes});
    let (mut cdp, _, s) = coverage_seed_with_profile(|_| None, profile.clone());
    let reply = cdp.call("Profiler.stop", json!({}), Some(&s)).unwrap();
    for projected in [&reply["profile"], &console_cpu_profile(&mut cdp, &s, &profile).unwrap()] {
        for (i, (_, _, _, expected)) in rows.iter().enumerate() {
            assert_eq!(projected["nodes"][i]["callFrame"]["functionName"], *expected);
        }
    }
}

#[test]
fn cpu_profiles_exempt_only_a_kept_published_display_label() {
    let mut profile = coverage_cpu_profile();
    profile["nodes"][0]["callFrame"]["scriptId"] = json!("labelled");
    profile["nodes"][0]["callFrame"]["url"] = json!(POPUP_SEVEN);
    let (mut cdp, _, s) = coverage_seed_with_profile(|_| None, profile.clone());
    let mut script = subscription_script(&s, "labelled", POPUP_SEVEN);
    script["params"]["hasSourceURL"] = json!(true);
    script["params"]["embedderName"] = json!(COVERAGE_URL);
    cdp.absorb(script.clone());
    assert!(console_cpu_profile(&mut cdp, &s, &profile).is_none());
    let reply = cdp.call("Profiler.stop", json!({}), Some(&s)).unwrap();
    assert_eq!(reply["profile"]["nodes"][0]["callFrame"]["functionName"], "");
    let (mut cdp, _, s) = coverage_seed_with_profile(|_| None, profile.clone());
    cdp.call("Debugger.enable", json!({}), Some(&s)).unwrap();
    script["sessionId"] = json!(s);
    cdp.absorb(script);
    let label = cdp.events.iter().find(|e| e["method"] == "Debugger.scriptParsed" && e["params"]["scriptId"] == "labelled").expect("published parse")["params"]["url"].clone();
    let reply = cdp.call("Profiler.stop", json!({}), Some(&s)).unwrap();
    for projected in [&reply["profile"], &console_cpu_profile(&mut cdp, &s, &profile).expect("published label")] {
        assert_eq!(projected["nodes"][0]["callFrame"]["functionName"], "ordinaryFn");
        assert_eq!(projected["nodes"][0]["callFrame"]["url"], label);
    }
    let mut other = profile.clone();
    other["nodes"][0]["extra"] = profile["nodes"][0]["callFrame"].clone();
    assert!(console_cpu_profile(&mut cdp, &s, &other).is_none());
    other = profile.clone();
    other["nodes"][0]["callFrame"]["url"] = label;
    assert!(console_cpu_profile(&mut cdp, &s, &other).is_none());
    cdp.absorb(json!({"method":"Runtime.executionContextsCleared","sessionId":s,"params":{}}));
    assert!(console_cpu_profile(&mut cdp, &s, &profile).is_none());
    let reply = cdp.call("Profiler.stop", json!({}), Some(&s)).unwrap();
    assert_eq!(reply["profile"]["nodes"][0]["callFrame"]["functionName"], "");
}

#[test]
fn public_source_ids_do_not_authorize_url_resource_reads() {
    let (mut cdp, _, s) = coverage_seed();
    coverage_setup(&mut cdp, &s);
    let script_url = "https://example.test/only-script.js";
    let sheet_url = "https://example.test/only-sheet.css";
    coverage_load(&mut cdp, "Script", "L0", script_url);
    coverage_load(&mut cdp, "Stylesheet", "L0", sheet_url);
    cdp.absorb(subscription_script(&s, "one-script", script_url));
    let mut sheet = coverage_sheet(&s, "one-sheet", "T");
    sheet["params"]["header"]["sourceURL"] = json!(sheet_url);
    cdp.absorb(sheet);
    assert_eq!(cdp.call("Debugger.getScriptSource", json!({"scriptId":"one-script"}), Some(&s)).unwrap()["scriptSource"], "ordinary source");
    assert_eq!(cdp.call("CSS.getStyleSheetText", json!({"styleSheetId":"one-sheet"}), Some(&s)).unwrap()["text"], "ordinary sheet");
    let expected = "slicc: refused: URL-based resource reads are not supported\n";
    let sent = Rc::new(RefCell::new(Vec::new()));
    let peer = std::mem::replace(&mut cdp.ws, Box::new(Pending { inbox: VecDeque::new(), answer: |_| vec![] }));
    cdp.ws = Box::new(SubscriptionWire { peer, drop_next_resume_reply:false, sent:sent.clone(), inbox:VecDeque::new() });
    for session in [Some(s.as_str()), None] {
        for url in [script_url, sheet_url, "https://example.test/image.png", POPUP_SEVEN] {
            for (method, params) in [
                ("Page.getResourceContent", json!({"frameId":"T","url":url})),
                ("Page.searchInResource", json!({"frameId":"T","url":url,"query":"ordinary"})),
            ] {
                assert_eq!(cdp.call(method, params.clone(), session).unwrap_err(), expected);
                assert_eq!(cdp.call_for(method, params.clone(), session, Duration::ZERO).unwrap_err(), expected);
                assert_eq!(cdp.notify(method, params.clone(), session).unwrap_err(), expected);
                assert_eq!(cdp.call_batch(method, vec![params.clone(); 2], session).unwrap_err(), expected);
                assert_eq!(cdp.settled_refusal(method, &params, session).as_deref(), Some(expected));
            }
        }
    }
    assert!(sent.borrow().is_empty(), "URL reads must not send or probe");
}

#[test]
fn coverage_source_reads_refuse_a_resource_protected_between_request_and_reply() {
    for (method, key, resource_type) in [
        ("Debugger.getScriptSource", "scriptId", "Script"),
        ("CSS.getStyleSheetText", "styleSheetId", "Stylesheet"),
    ] {
        let (mut cdp, _, s) = coverage_seed_with(|msg| {
            matches!(msg["method"].as_str(), Some("Debugger.getScriptSource" | "CSS.getStyleSheetText")).then(|| {
                json!({"method":"Network.responseReceivedExtraInfo","sessionId":msg["sessionId"],"params":{"requestId":"source","statusCode":302,"headers":{"Location":POPUP_SEVEN}}})
            })
        });
        coverage_setup(&mut cdp, &s);
        cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":s,"params":{"requestId":"source","frameId":"T","type":resource_type,"request":{"url":COVERAGE_URL,"method":"GET"}}}));
        assert!(!cdp.resource_protected(&s, COVERAGE_URL));
        let answer = cdp.call(method, json!({key:"replay"}), Some(&s));
        assert!(cdp.resource_protected(&s, COVERAGE_URL), "{method} was not forwarded");
        assert_eq!(answer.unwrap_err(), cdp.refusal(), "{method}");
    }
}

#[test]
fn coverage_script_metadata_controls_publication_source_reads_and_both_projections() {
    let ordinary = "https://example.test/metadata";
    let symbols = |url| json!([{"type":"EmbeddedDWARF"},{"type":"ExternalDWARF","externalURL":url}]);
    let mut mismatches = Vec::new();
    for (embedder, debug_symbols, protect_later, publish, read) in [
        (json!(ordinary), symbols(ordinary), None, true, true),
        (json!(POPUP_SEVEN), symbols(ordinary), None, false, false),
        (json!(ordinary), symbols(POPUP_SEVEN), None, false, false),
        (Value::Null, symbols(ordinary), None, false, false),
        (json!(ordinary), json!({}), None, false, false),
        (json!(ordinary), json!([{"externalURL":17}]), None, false, false),
        (json!(ordinary), symbols(COVERAGE_URL), Some(ordinary), true, false),
        (json!(COVERAGE_URL), symbols(ordinary), Some(ordinary), true, false),
    ] {
        let (mut cdp, _, s) = coverage_seed();
        cdp.call("Debugger.enable", json!({}), Some(&s)).unwrap();
        coverage_load(&mut cdp, "Script", "L0", ordinary);
        let mut script = subscription_script(&s, "current", COVERAGE_URL);
        script["params"]["embedderName"] = embedder;
        script["params"]["debugSymbols"] = debug_symbols;
        cdp.absorb(script.clone());
        let published = cdp.events.iter().any(|e| e["method"] == script["method"] && e["params"]["scriptId"] == "current");
        if let Some(url) = protect_later {
            cdp.protect_resource(&s, url);
        }
        let source = cdp.call("Debugger.getScriptSource", json!({"scriptId":"current"}), Some(&s));
        let sampled = ["Profiler.takePreciseCoverage", "Profiler.getBestEffortCoverage"].map(|method| {
            let result = cdp.call(method, json!({}), Some(&s)).unwrap();
            let rows = result["result"].as_array().unwrap();
            assert!(rows.iter().any(|r| r["scriptId"] == "replay"));
            rows.iter().any(|r| r["scriptId"] == "current")
        });
        let observed = (published, source.is_ok(), sampled);
        if observed != (publish, read, [read; 2]) {
            mismatches.push((script, protect_later, observed));
        }
    }
    assert!(mismatches.is_empty(), "{mismatches:?}");
}

#[test]
fn coverage_replay_does_not_assign_a_retired_numeric_context_to_the_new_document() {
    let (mut cdp, _, s) = coverage_seed();
    cdp.absorb(json!({"method":"Runtime.executionContextsCleared","sessionId":s,"params":{}}));
    subscription_context(&mut cdp, &s, "replacement", "", "https://example.test");
    let mark = cdp.events.len();
    cdp.call("Debugger.enable", json!({}), Some(&s)).unwrap();
    assert!(!cdp.events[mark..].iter().any(|e| e["method"] == "Debugger.scriptParsed"));
    assert!(cdp.call("Debugger.getScriptSource", json!({"scriptId":"replay"}), Some(&s)).is_err());
    cdp.absorb(subscription_script(&s, "current", COVERAGE_URL));
    let js = cdp.call("Profiler.takePreciseCoverage", json!({}), Some(&s)).unwrap();
    assert_eq!(js["result"].as_array().unwrap().len(), 1);
    assert_eq!(js["result"][0]["scriptId"], "current");
}

#[test]
fn coverage_mixed_page_withholds_same_process_child_and_stale_accumulated_entries() {
    let (mut cdp, state, s) = coverage_seed();
    coverage_setup(&mut cdp, &s);
    let mark = cdp.events.len();
    let profiles = coverage_profiles(&s);
    for profile in &profiles { cdp.absorb(profile.clone()); }
    assert_eq!(&cdp.events[mark..], &profiles);
    let delta = json!({"method":"Profiler.preciseCoverageDeltaUpdate","sessionId":s,"params":{"result":[{"scriptId":"replay"}]}});
    let mark = cdp.events.len();
    cdp.absorb(delta);
    assert_eq!(cdp.events.len(), mark);
    let guard = cdp.guards["T"].clone();
    let child =
        json!({"id":"C","parentId":"T","loaderId":"LC","url":POPUP_SEVEN,"securityOrigin":"https://seven.sliccy.ai"});
    let mut root =
        json!({"id":"T","loaderId":"L0","url":"https://example.test/","securityOrigin":"https://example.test"});
    state.borrow_mut().frame = PopupFrame::Tree(json!({"frameTree":{"frame":root,"childFrames":[{"frame":child}]}}));
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"frame":child}}));
    cdp.absorb(json!({"method":"Runtime.executionContextCreated","sessionId":s,"params":{"context":{"id":9,"uniqueId":"child-context","origin":"https://seven.sliccy.ai","auxData":{"isDefault":true,"frameId":"C"}}}}));
    let mark = cdp.events.len();
    let mut script = subscription_script(&s, "child", COVERAGE_URL);
    script["params"]["executionContextId"] = json!(9);
    cdp.absorb(script);
    cdp.absorb(coverage_sheet(&s, "child", "C"));
    cdp.absorb(json!({"method":"Profiler.preciseCoverageDeltaUpdate","sessionId":s,"params":{"result":[{"scriptId":"child"}]}}));
    for profile in profiles { cdp.absorb(profile); }
    assert_eq!(cdp.events.len(), mark);
    for (method, params) in [
        ("CSS.stopRuleUsageTracking", json!({})),
        ("Profiler.takePreciseCoverage", json!({})),
        ("Debugger.getScriptSource", json!({"scriptId":"replay"})),
        ("Debugger.setSkipAllPauses", json!({"skip":false})),
    ] {
        assert!(cdp.call(method, params, Some(&s)).is_err(), "{method}");
    }
    root["loaderId"] = json!("L2");
    state.borrow_mut().frame = PopupFrame::Frame(root.clone());
    cdp.absorb(json!({"method":"Page.frameDetached","sessionId":guard,"params":{"frameId":"C","reason":"remove"}}));
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"frame":root}}));
    cdp.absorb(json!({"method":"Runtime.executionContextsCleared","sessionId":s,"params":{}}));
    subscription_context(&mut cdp, &s, "next-world", "", "https://example.test");
    coverage_load(&mut cdp, "Script", "L2", COVERAGE_URL);
    coverage_load(&mut cdp, "Stylesheet", "L2", COVERAGE_URL);
    cdp.absorb(subscription_script(&s, "current", COVERAGE_URL));
    cdp.absorb(coverage_sheet(&s, "current", "T"));
    cdp.absorb(subscription_script(&s, "child", COVERAGE_URL));
    cdp.absorb(coverage_sheet(&s, "child", "T"));
    coverage_sample(&mut cdp, &s, "current");
}

fn engine_client_tool(method: &str, params: Value, scripts: Value) -> Value {
    let facts = serde_json::from_value(json!({"method":method,"params":params,
        "page":{"frames":[{"id":"T","loaderId":"L0","url":"https://example.test/"}],"revision":"r"},
        "addressed":{"sessionId":"S","revision":"r","visibility":"public","level":"page","boundFrames":["T"],
            "frame":{"sessionId":"S","revision":"r","frameId":"T","loaderId":"L0"},"scripts":scripts}})).unwrap();
    serde_json::to_value(slicc_browsers::engine::Engine::embedded().unwrap().command(&facts).unwrap()).unwrap()
}

#[test]
fn the_guard_projects_public_script_source_without_admitting_new_commands() {
    let refuse = json!({"action":"refuse","reason":"surface.protected"});
    let source = json!({"action":"allow","replyFilter":"publicScriptSource"});
    let read = json!({"scriptId":"replay"});
    let owner = |embedder: &str| json!({"replay":{"sessionId":"S","revision":"r","frameId":"T","loaderId":"L0","visibility":"public",
        "executionContextId":8,"url":COVERAGE_URL,"embedderName":embedder}});
    let mut proved = owner(COVERAGE_URL);
    proved["replay"]["redirected"] = json!(false);
    let code = json!({"source":"globalThis.probe = 1"});
    for (method, params, scripts, expected) in [
        ("Debugger.getScriptSource", read.clone(), json!({}), &refuse),
        ("Debugger.getScriptSource", read.clone(), owner(COVERAGE_URL), &refuse),
        ("Debugger.getScriptSource", read.clone(), proved, &source),
        ("Debugger.getScriptSource", read.clone(), owner(""), &source),
        ("Debugger.setSkipAllPauses", json!({"skip":false}), json!({}), &refuse),
        ("Runtime.addBinding", json!({"name":"probe"}), json!({}), &refuse),
        ("Page.addScriptToEvaluateOnNewDocument", code.clone(), json!({}), &refuse),
    ] {
        assert_eq!(&engine_client_tool(method, params.clone(), scripts), expected, "{method} {params}");
    }
    let (mut cdp, _, s) = coverage_seed();
    coverage_setup(&mut cdp, &s);
    assert_eq!(cdp.call("Debugger.getScriptSource", read, Some(&s)).unwrap(), json!({"scriptSource":"ordinary source"}));
    cdp.call("Debugger.setSkipAllPauses", json!({"skip":false}), Some(&s)).unwrap();
    coverage_sample(&mut cdp, &s, "replay");
    let (mut cdp, _, s, sent) = subscription_seed();
    assert_binding_never_sent(&mut cdp, &s, &sent, json!({"name":"probe"}));
    let from = sent.borrow().len();
    assert!(cdp.call("Page.addScriptToEvaluateOnNewDocument", code, Some(&s)).unwrap_err().starts_with("slicc: refused:"));
    assert!(sent.borrow()[from..].iter().all(|c| c["method"] != "Page.addScriptToEvaluateOnNewDocument"));
}
