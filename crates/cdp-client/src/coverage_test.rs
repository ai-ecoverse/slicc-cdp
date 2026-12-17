const COVERAGE_URL: &str = "https://example.test/file.js";

fn coverage_sheet(s: &str, id: &str, frame: &str) -> Value {
    json!({"method":"CSS.styleSheetAdded","sessionId":s,"params":{"header":{"frameId":frame,"styleSheetId":id,"sourceURL":COVERAGE_URL,"origin":"regular","isInline":false}}})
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
            "Debugger.getScriptSource" => json!({"scriptSource":"ordinary source"}),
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
        (false, true, true, "", POPUP_SEVEN, true),
        (false, false, false, "", COVERAGE_URL, true),
        (false, false, false, "", POPUP_SEVEN, true),
        (false, false, true, "", COVERAGE_URL, true),
        (false, false, true, "", POPUP_SEVEN, true),
    ] {
        let (mut cdp, _, s) = if expected { coverage_seed() } else { coverage_seed_with(|msg| {
            assert!(!matches!(msg["method"].as_str(), Some("Debugger.getScriptSource" | "CSS.getStyleSheetText")), "unpublished source read forwarded: {msg}");
            None
        }) };
        coverage_setup(&mut cdp, &s);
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
            h["sourceMapURL"] = json!("./sheet.map");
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
fn script_reads_refuse_a_resource_redirected_to_a_protected_site_during_the_read_and_sheets_stay_readable() {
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
        if resource_type == "Stylesheet" {
            assert_eq!(answer.unwrap()["text"], "ordinary sheet", "{method}");
        } else {
            assert_eq!(answer.unwrap_err(), cdp.refusal(), "{method}");
        }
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
    cdp.absorb(subscription_script(&s, "current", COVERAGE_URL));
    cdp.absorb(coverage_sheet(&s, "current", "T"));
    cdp.absorb(subscription_script(&s, "child", COVERAGE_URL));
    cdp.absorb(coverage_sheet(&s, "child", "T"));
    coverage_sample(&mut cdp, &s, "current");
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

fn coverage_fetched_source(cdp: &mut Cdp, kind: &str, evidence: &str, url: &str) {
    let observer = cdp.guards["T"].clone();
    match evidence {
        "request" => coverage_network(cdp, &observer, "R", kind, "T", "L0", url, false),
        "complete" | "repeated" => coverage_load(cdp, kind, "L0", url),
        "other-loader" => coverage_load(cdp, kind, "L9", url),
        "redirect" => {
            let start = "https://example.test/start";
            coverage_network(cdp, &observer, "hop", kind, "T", "L0", start, false);
            cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":observer,"params":{"requestId":"hop","type":kind,"frameId":"T","loaderId":"L0",
                "redirectResponse":{"url":start,"status":302,"headers":{"Location":url}},"request":{"url":url,"method":"GET"}}}));
            coverage_network(cdp, &observer, "hop", kind, "T", "L0", url, true);
        }
        _ => {}
    }
    if evidence == "repeated" {
        for response in [false, true] { coverage_network(cdp, &observer, "again", kind, "T", "L0", url, response); }
    }
}

const COVERAGE_EVIDENCE: [&str; 6] = ["none", "request", "complete", "redirect", "repeated", "other-loader"];

#[test]
fn fetched_sources_stay_published_readable_and_sampled_whatever_the_request_log() {
    for kind in ["Script", "Stylesheet"] {
        for evidence in COVERAGE_EVIDENCE {
            let (mut cdp, _, s) = coverage_seed();
            coverage_setup(&mut cdp, &s);
            let url = "https://example.test/fetched";
            coverage_fetched_source(&mut cdp, kind, evidence, url);
            let (event, method, key) = if kind == "Script" {
                let mut event = subscription_script(&s, "current", COVERAGE_URL);
                event["params"]["embedderName"] = json!(url);
                (event, "Debugger.getScriptSource", "scriptId")
            } else {
                let mut event = coverage_sheet(&s, "current", "T");
                event["params"]["header"]["sourceURL"] = json!(url);
                (event, "CSS.getStyleSheetText", "styleSheetId")
            };
            let mark = cdp.events.len();
            cdp.absorb(event.clone());
            assert!(cdp.events[mark..].contains(&event), "{kind} {evidence} publication");
            assert!(cdp.call(method, json!({key:"current"}), Some(&s)).is_ok(), "{kind} {evidence} read");
            let (pull, field) = if kind == "Script" { ("Profiler.takePreciseCoverage", "result") } else { ("CSS.stopRuleUsageTracking", "ruleUsage") };
            let sample = cdp.call(pull, json!({}), Some(&s)).unwrap();
            assert!(sample[field].as_array().unwrap().iter().any(|r| r[key] == "current"), "{kind} {evidence} sample");
        }
    }
}

#[test]
fn coverage_reload_retires_the_old_loaders_sources() {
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
        assert!(read(&mut cdp, method, key, "replay").is_err());
        let event = if kind == "Script" { subscription_script(&s, "current", COVERAGE_URL) } else { coverage_sheet(&s, "current", "T") };
        let mark = cdp.events.len();
        cdp.absorb(event.clone());
        assert!(cdp.events[mark..].contains(&event));
        assert!(read(&mut cdp, method, key, "current").is_ok());
    }
    coverage_sample(&mut cdp, &s, "current");
}

#[test]
fn inspector_and_injected_sheets_stay_published_readable_and_sampled_like_other_css_origins() {
    for inline in [false, true] {
        for (origin, public) in [(None, true), (Some(json!(7)), false), (Some(json!("inspector")), true), (Some(json!("injected")), true),
            (Some(json!("regular")), true), (Some(json!("user-agent")), true)] {
            let (mut cdp, _, s) = coverage_seed();
            coverage_setup(&mut cdp, &s);
            let mut sheet = coverage_sheet(&s, "current", "T");
            let h = sheet["params"]["header"].as_object_mut().unwrap();
            h.insert("isInline".into(), json!(inline));
            match &origin { Some(value) => h.insert("origin".into(), value.clone()), None => h.remove("origin") };
            let mark = cdp.events.len();
            cdp.absorb(sheet.clone());
            let published = cdp.events[mark..].contains(&sheet);
            let read = cdp.call("CSS.getStyleSheetText", json!({"styleSheetId":"current"}), Some(&s)).is_ok();
            let sample = cdp.call("CSS.stopRuleUsageTracking", json!({}), Some(&s)).unwrap();
            let used = sample["ruleUsage"].as_array().unwrap().iter().any(|r| r["styleSheetId"] == "current");
            assert_eq!((published, read, used), (public, public, public), "{inline} {origin:?}");
        }
    }
}

#[test]
fn a_document_url_script_keeps_working_through_history_changes_and_later_matching_requests() {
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
    let read = |cdp: &mut Cdp, id: &str| cdp.call("Debugger.getScriptSource", json!({"scriptId":id}), Some(&s)).is_ok();
    let sampled = |cdp: &mut Cdp, id: &str| cdp.call("Profiler.takePreciseCoverage", json!({}), Some(&s)).unwrap()["result"].as_array().unwrap().iter().any(|r| r["scriptId"] == id);
    assert!(cdp.events.contains(&script) && read(&mut cdp, "current") && sampled(&mut cdp, "current"));
    frame["url"] = json!(history);
    frame.as_object_mut().unwrap().remove("urlFragment");
    state.borrow_mut().frame = PopupFrame::Frame(frame);
    cdp.absorb(json!({"method":"Page.navigatedWithinDocument","sessionId":guard,"params":{"frameId":"T","url":history,"navigationType":"historyApi"}}));
    assert!(read(&mut cdp, "current") && sampled(&mut cdp, "current"));
    let mut other = subscription_script(&s, "history-only", history);
    other["params"]["embedderName"] = json!(history);
    let mark = cdp.events.len();
    cdp.absorb(other.clone());
    assert!(cdp.events[mark..].contains(&other));
    coverage_network(&mut cdp, &guard, "pending", "Script", "T", "L1", original, false);
    assert!(read(&mut cdp, "current") && sampled(&mut cdp, "current"));
    let mut later = subscription_script(&s, "after-request", original);
    later["params"]["embedderName"] = json!(original);
    let mark = cdp.events.len();
    cdp.absorb(later.clone());
    assert!(cdp.events[mark..].contains(&later) && read(&mut cdp, "after-request"));
}

#[test]
fn resource_url_reads_do_not_depend_on_source_publication() {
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
    let sent = Rc::new(RefCell::new(Vec::new()));
    let peer = std::mem::replace(&mut cdp.ws, Box::new(Pending { inbox: VecDeque::new(), answer: |_| vec![] }));
    cdp.ws = Box::new(SubscriptionWire { peer, drop_next_resume_reply:false, sent:sent.clone(), inbox:VecDeque::new() });
    for url in [script_url, sheet_url, "https://example.test/image.png", "https://example.test/unpublished.js", POPUP_SEVEN] {
        for (method, params) in [
            ("Page.getResourceContent", json!({"frameId":"T","url":url})),
            ("Page.searchInResource", json!({"frameId":"T","url":url,"query":"ordinary"})),
        ] {
            let from = sent.borrow().len();
            let result = cdp.call(method, params.clone(), Some(&s));
            let forwarded = sent.borrow()[from..].iter().any(|c| c["method"] == method && c["params"]["url"] == url);
            if url == POPUP_SEVEN {
                assert!(result.unwrap_err().starts_with("slicc: refused:") && !forwarded, "{method} {url}");
            } else {
                assert!(result.is_ok() && forwarded, "{method} {url}");
            }
        }
    }
}

#[test]
fn stylesheets_in_an_opaque_data_child_are_published_while_its_scripts_stay_withheld() {
    for url in ["data:text/html,child", "about:srcdoc", "about:blank"] {
        let placeable = url.starts_with("data:");
        let (mut cdp, state, s) = coverage_seed();
        coverage_setup(&mut cdp, &s);
        let guard = cdp.guards["T"].clone();
        let child = json!({"id":"C","parentId":"T","loaderId":"LC","url":url,"securityOrigin":"://"});
        let root = json!({"id":"T","loaderId":"L0","url":"https://example.test/","securityOrigin":"https://example.test"});
        state.borrow_mut().frame = PopupFrame::Tree(json!({"frameTree":{"frame":root,"childFrames":[{"frame":child}]}}));
        cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"frame":child}}));
        cdp.absorb(json!({"method":"Runtime.executionContextCreated","sessionId":s,"params":{"context":{"id":9,"uniqueId":"opaque-child","origin":"null","auxData":{"isDefault":true,"frameId":"C"}}}}));
        let sheet = coverage_sheet(&s, "current", "C");
        let mut script = subscription_script(&s, "current", COVERAGE_URL);
        script["params"]["executionContextId"] = json!(9);
        let mark = cdp.events.len();
        cdp.absorb(sheet.clone());
        cdp.absorb(script.clone());
        assert!(!cdp.events[mark..].contains(&script), "{url}");
        assert!(cdp.call("Debugger.getScriptSource", json!({"scriptId":"current"}), Some(&s)).is_err(), "{url}");
        if !placeable {
            assert!(!cdp.events[mark..].contains(&sheet), "{url}");
            assert_eq!(cdp.verify_page_scope_state(Some(&s)).err().as_deref(), Some(super::UNPLACEABLE), "{url}");
            continue;
        }
        assert!(cdp.events[mark..].contains(&sheet), "{url}");
        assert_eq!(cdp.call("CSS.getStyleSheetText", json!({"styleSheetId":"current"}), Some(&s)).unwrap()["text"], "ordinary sheet", "{url}");
        let usage = cdp.call("CSS.stopRuleUsageTracking", json!({}), Some(&s)).unwrap();
        assert!(usage["ruleUsage"].as_array().unwrap().iter().any(|r| r["styleSheetId"] == "current"), "{url}");
        let facts = cdp.source_facts.borrow();
        let proof = &facts.iter().rev().find(|f| f["method"] == "CSS.styleSheetAdded").unwrap()["proof"];
        assert_eq!(proof["opaqueDocuments"]["C"]["loaderId"], "LC", "{url}");
    }
}

#[test]
fn stylesheets_on_protected_sites_are_read_while_other_schemes_protected_frames_and_scripts_stay_withheld() {
    let header = |cdp: &mut Cdp, s: &str, id: &str, frame: &str, fields: Value| {
        let mut sheet = coverage_sheet(s, id, frame);
        sheet["params"]["header"].as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        let mark = cdp.events.len();
        cdp.absorb(sheet.clone());
        let shown = cdp.events[mark..].iter().find(|e| e["method"] == "CSS.styleSheetAdded" && e["params"]["header"]["styleSheetId"] == id).cloned();
        assert!(!shown.as_ref().is_some_and(|e| e.to_string().contains("SECRET")), "{shown:?}");
        shown.is_some()
    };
    for (fields, public) in [
        (json!({"hasSourceURL":true,"sourceURL":"https://example.test/named.css"}), true),
        (json!({"hasSourceURL":true,"sourceURL":POPUP_SEVEN}), true),
        (json!({"hasSourceURL":true,"sourceURL":"https://example.test/named.css","sourceMapURL":POPUP_SEVEN}), true),
        (json!({"hasSourceURL":true,"sourceURL":"https://example.test/named.css","sourceMapURL":"chrome-extension://abcdefghijklmnopabcdefghijklmnop/theme.css.map"}), false),
        (json!({"hasSourceURL":"yes","sourceURL":"https://example.test/named.css"}), false),
        (json!({"hasSourceURL":false,"sourceURL":POPUP_SEVEN}), true),
        (json!({"sourceURL":"https://vault.sliccy.ai/theme.css?token=SECRET","sourceMapURL":"theme.css.map"}), true),
        (json!({"sourceURL":"chrome-extension://abcdefghijklmnopabcdefghijklmnop/theme.css"}), false),
        (json!({"hasSourceURL":true,"sourceURL":"https://example.test/named.css","sourceMapURL":"file:///etc/theme.css.map"}), false),
        (json!({"sourceURL":"file:///etc/theme.css"}), false),
        (json!({"sourceURL":"blob:https://vault.sliccy.ai/7f0c9d2e-sheet"}), true),
        (json!({"sourceURL":"blob:chrome-extension://abcdefghijklmnopabcdefghijklmnop/7f0c9d2e-sheet"}), false),
        (json!({"sourceURL":"not a url"}), false),
    ] {
        let (mut cdp, _, s) = coverage_seed();
        coverage_setup(&mut cdp, &s);
        assert_eq!(header(&mut cdp, &s, "current", "T", fields.clone()), public, "{fields}");
        assert_eq!(cdp.call("CSS.getStyleSheetText", json!({"styleSheetId":"current"}), Some(&s)).is_ok(), public, "{fields}");
        let usage = cdp.call("CSS.stopRuleUsageTracking", json!({}), Some(&s)).unwrap();
        assert_eq!(usage["ruleUsage"].as_array().unwrap().iter().any(|r| r["styleSheetId"] == "current"), public, "{fields}");
    }
    for (redirect, public) in [(POPUP_SEVEN, true), ("https://vault.sliccy.ai/next.css", true), ("chrome-extension://abcdefghijklmnopabcdefghijklmnop/theme.css", false), ("file:///etc/theme.css", false)] {
        let (mut cdp, _, s) = coverage_seed();
        coverage_setup(&mut cdp, &s);
        let observer = cdp.guards["T"].clone();
        let url = "https://example.test/hop.css";
        cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":observer,"params":{"requestId":"hop","type":"Stylesheet","frameId":"T","loaderId":"L0","request":{"url":url,"method":"GET"}}}));
        cdp.absorb(json!({"method":"Network.responseReceivedExtraInfo","sessionId":observer,"params":{"requestId":"hop","statusCode":302,"headers":{"Location":redirect}}}));
        assert!(cdp.resource_protected(&s, url), "{redirect}");
        assert_eq!(header(&mut cdp, &s, "current", "T", json!({"sourceURL":url})), public, "{redirect}");
        assert_eq!(cdp.call("CSS.getStyleSheetText", json!({"styleSheetId":"current"}), Some(&s)).is_ok(), public, "{redirect}");
        let mut script = subscription_script(&s, "script", url);
        script["params"]["embedderName"] = json!(url);
        let mark = cdp.events.len();
        cdp.absorb(script.clone());
        assert!(!cdp.events[mark..].contains(&script), "{redirect}");
    }
    let (mut cdp, state, s) = coverage_seed();
    coverage_setup(&mut cdp, &s);
    let guard = cdp.guards["T"].clone();
    let child = json!({"id":"C","parentId":"T","loaderId":"LC","url":POPUP_SEVEN,"securityOrigin":"https://seven.sliccy.ai"});
    let root = json!({"id":"T","loaderId":"L0","url":"https://example.test/","securityOrigin":"https://example.test"});
    state.borrow_mut().frame = PopupFrame::Tree(json!({"frameTree":{"frame":root,"childFrames":[{"frame":child}]}}));
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"frame":child}}));
    assert!(!header(&mut cdp, &s, "current", "C", json!({"hasSourceURL":true,"sourceURL":"https://example.test/named.css"})));
    assert!(cdp.call("CSS.getStyleSheetText", json!({"styleSheetId":"current"}), Some(&s)).is_err());
    let (mut cdp, _, s) = coverage_seed();
    coverage_setup(&mut cdp, &s);
    let mut script = subscription_script(&s, "current", "https://example.test/named.js");
    script["params"]["hasSourceURL"] = json!(true);
    script["params"]["embedderName"] = json!(POPUP_SEVEN);
    let mark = cdp.events.len();
    cdp.absorb(script.clone());
    assert!(!cdp.events[mark..].contains(&script));
    assert!(cdp.call("Debugger.getScriptSource", json!({"scriptId":"current"}), Some(&s)).is_err());
}

#[test]
fn stylesheet_urls_in_headers_and_css_replies_show_only_origins_once_a_sheet_touches_a_protected_site() {
    let published = |fields: Value, redirect: Option<&[&str]>| {
        let (mut cdp, _, s) = coverage_seed();
        coverage_setup(&mut cdp, &s);
        if let Some(chain) = redirect {
            let observer = cdp.guards["T"].clone();
            cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":observer,"params":{"requestId":"R","loaderId":"L0","type":"Stylesheet","frameId":"T","request":{"url":chain[0],"method":"GET","headers":{}}}}));
            for pair in chain.windows(2) {
                cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":observer,"params":{"requestId":"R","loaderId":"L0","type":"Stylesheet","frameId":"T",
                    "redirectResponse":{"url":pair[0],"status":302,"headers":{"Location":pair[1]}},"request":{"url":pair[1],"method":"GET","headers":{}}}}));
            }
        }
        let mut sheet = coverage_sheet(&s, "current", "T");
        sheet["params"]["header"].as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        let mark = cdp.events.len();
        cdp.absorb(sheet);
        let header = cdp.events[mark..].iter().find(|e| e["method"] == "CSS.styleSheetAdded").map(|e| e["params"]["header"].clone()).unwrap_or(Value::Null);
        assert!(cdp.call("CSS.getStyleSheetText", json!({"styleSheetId":"current"}), Some(&s)).is_ok(), "{fields}");
        (json!([header["sourceURL"], header["sourceMapURL"]]), cdp, s)
    };
    let vault = "https://vault.sliccy.ai";
    let ordinary = "https://example.test";
    let bounce: &[&str] = &["https://example.test/login.css", "https://vault.sliccy.ai/bounce", "https://example.test/cb.css?code=T"];
    for (fields, redirect, expected) in [
        (json!({"sourceURL":"https://vault.sliccy.ai/theme.css?token=T","sourceMapURL":"theme.css.map?token=T"}), None, json!([vault, ""])),
        (json!({"sourceURL":"https://vault.sliccy.ai/theme.css","sourceMapURL":"/private/theme.css.map"}), None, json!([vault, ""])),
        (json!({"sourceURL":"https://example.test/a.css","sourceMapURL":"//vault.sliccy.ai/private/a.map?token=T"}), None, json!([ordinary, ""])),
        (json!({"sourceURL":"https://example.test/a.css","sourceMapURL":"\\\\seven.sliccy.ai\\private\\a.map?token=T"}), None, json!([ordinary, ""])),
        (json!({"sourceURL":"https://example.test/a.css","sourceMapURL":" https://vault.sliccy.ai/private/a.map?token=T"}), None, json!([ordinary, ""])),
        (json!({"hasSourceURL":true,"sourceURL":"https://example.test/named.css","sourceMapURL":"//vault.sliccy.ai/private/a.map?token=T"}), None, json!([ordinary, ""])),
        (json!({"hasSourceURL":true,"sourceURL":"https://example.test/named.css","sourceMapURL":"named.css.map?v=1"}), None, json!(["https://example.test/named.css", "named.css.map?v=1"])),
        (json!({"hasSourceURL":true,"sourceURL":"//vault.sliccy.ai/private/x.css?token=T"}), None, json!([vault, null])),
        (json!({"sourceURL":"blob:https://vault.sliccy.ai/7f0c9d2e#T"}), None, json!([vault, null])),
        (json!({"sourceURL":"https://example.test/a.css","sourceMapURL":"a.css.map?v=1"}), None, json!(["https://example.test/a.css", "a.css.map?v=1"])),
        (json!({"isInline":true,"sourceURL":"https://example.test/","sourceMapURL":"inline.map?v=1"}), None, json!(["https://example.test/", "inline.map?v=1"])),
        (json!({"sourceURL":"https://example.test/cb.css?code=T","sourceMapURL":"cb.css.map"}), Some(bounce), json!([ordinary, ""])),
        (json!({"sourceURL":"https://example.test/hop"}), Some(&["https://example.test/hop", "https://vault.sliccy.ai/theme.css?token=T"][..]), json!([ordinary, null])),
    ] {
        let (shown, _, _) = published(fields.clone(), redirect);
        assert_eq!(shown, expected, "{fields}");
    }
    let (_, mut cdp, s) = published(json!({"sourceURL":"https://example.test/a.css?v=1","sourceMapURL":"//vault.sliccy.ai/a.map"}), Some(bounce));
    let medias = json!({"medias":[
        {"text":"screen","source":"linkedSheet","sourceURL":"//vault.sliccy.ai/private/y.css?token=T"},
        {"text":"print","source":"linkedSheet","sourceURL":"https://example.test/cb.css?code=T"},
        {"text":"all","source":"mediaRule","sourceURL":"https://example.test/a.css?v=1","styleSheetId":"current"},
        {"text":"tv","source":"linkedSheet","sourceURL":"\\\\vault.sliccy.ai\\private?token=T"},
        {"text":"all","source":"linkedSheet","sourceURL":"https://example.test/other.css?v=2"}]});
    let shown = cdp.after("CSS.getMediaQueries", &json!({}), Some(&s), medias).unwrap();
    let urls: Vec<&Value> = shown["medias"].as_array().unwrap().iter().map(|m| &m["sourceURL"]).collect();
    assert_eq!(urls, [&json!(vault), &json!(ordinary), &json!(ordinary), &json!(vault), &json!("https://example.test/other.css?v=2")]);
    let nested = json!({"matchedCSSRules":[{"rule":{"styleSheetId":"current","media":[{"source":"mediaRule","sourceURL":"https://example.test/a.css?v=1"}],
        "style":{"cssProperties":[{"name":"background","value":"url(//vault.sliccy.ai/b.png?token=T)"},{"name":"mask","value":"url(https\\3a //seven.sliccy.ai/m.svg?token=T)"},{"name":"color","value":"red"}]}}}]});
    let shown = cdp.after("CSS.getMatchedStylesForNode", &json!({"nodeId":5}), Some(&s), nested).unwrap();
    assert_eq!(shown["matchedCSSRules"][0]["rule"]["media"][0]["sourceURL"], ordinary);
    let values: Vec<&Value> = shown["matchedCSSRules"][0]["rule"]["style"]["cssProperties"].as_array().unwrap().iter().map(|p| &p["value"]).collect();
    assert_eq!(values, [&json!("url(https://vault.sliccy.ai)"), &json!("url(https://seven.sliccy.ai)"), &json!("red")]);
    let set = cdp.after("CSS.setStyleSheetText", &json!({"styleSheetId":"current","text":"a{}"}), Some(&s), json!({"sourceMapURL":"a.css.map?v=1"})).unwrap();
    assert_eq!(set["sourceMapURL"], "");
    let other = cdp.after("CSS.setStyleSheetText", &json!({"styleSheetId":"unknown","text":"a{}"}), Some(&s), json!({"sourceMapURL":"a.css.map?v=1"})).unwrap();
    assert_eq!(other["sourceMapURL"], "a.css.map?v=1");
}

#[test]
fn a_stylesheet_redirected_from_a_protected_site_shows_its_origins_and_one_reaching_an_extension_stays_withheld() {
    let shown = |chain: &[&str], kind: &str, fields: Value| {
        let (mut cdp, _, s) = coverage_seed();
        coverage_setup(&mut cdp, &s);
        let observer = cdp.guards["T"].clone();
        cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":observer,"params":{"requestId":"R","loaderId":"L0","type":kind,"frameId":"T","request":{"url":chain[0],"method":"GET","headers":{}}}}));
        for pair in chain.windows(2) {
            cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":observer,"params":{"requestId":"R","loaderId":"L0","type":kind,"frameId":"T",
                "redirectResponse":{"url":pair[0],"status":302,"headers":{"Location":pair[1]}},"request":{"url":pair[1],"method":"GET","headers":{}}}}));
        }
        let mut sheet = coverage_sheet(&s, "current", "T");
        sheet["params"]["header"].as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        let mark = cdp.events.len();
        cdp.absorb(sheet);
        let header = cdp.events[mark..].iter().find(|e| e["method"] == "CSS.styleSheetAdded").map(|e| e["params"]["header"].clone());
        let read = cdp.call("CSS.getStyleSheetText", json!({"styleSheetId":"current"}), Some(&s)).is_ok();
        let usage = cdp.call("CSS.stopRuleUsageTracking", json!({}), Some(&s)).unwrap();
        let sampled = usage["ruleUsage"].as_array().unwrap().iter().any(|r| r["styleSheetId"] == "current");
        let media = cdp.after("CSS.getMediaQueries", &json!({}), Some(&s), json!({"medias":[{"text":"all","source":"linkedSheet","sourceURL":fields["sourceURL"],"styleSheetId":"current"}]}))
            .map(|v| v["medias"][0]["sourceURL"].clone()).unwrap_or(Value::Null);
        (header.map(|h| json!([h["sourceURL"], h["sourceMapURL"]])), read, sampled, media)
    };
    let off: &[&str] = &["https://vault.sliccy.ai/start", "https://idp.example.test/cb?code=T"];
    let fields = json!({"sourceURL":"https://idp.example.test/cb?code=T","sourceMapURL":"cb.css.map?v=1"});
    assert_eq!(shown(off, "Stylesheet", fields.clone()), (Some(json!(["https://idp.example.test", ""])), true, true, json!("https://idp.example.test")));
    let fragment = json!({"sourceURL":"https://idp.example.test/cb?code=T#T"});
    assert_eq!(shown(off, "Stylesheet", fragment).0, Some(json!(["https://idp.example.test", null])));
    let ordinary: &[&str] = &["https://example.test/a.css", "https://cdn.example.test/a.css?v=1"];
    let kept = json!({"sourceURL":"https://cdn.example.test/a.css?v=1","sourceMapURL":"a.css.map?v=1"});
    assert_eq!(shown(ordinary, "Stylesheet", kept.clone()), (Some(json!(["https://cdn.example.test/a.css?v=1", "a.css.map?v=1"])), true, true, json!("https://cdn.example.test/a.css?v=1")));
    assert_eq!(shown(off, "Script", fields.clone()), (Some(json!(["https://idp.example.test/cb?code=T", "cb.css.map?v=1"])), true, true, json!("https://idp.example.test/cb?code=T")));
    let named = json!({"hasSourceURL":true,"sourceURL":"https://idp.example.test/cb?code=T"});
    assert_eq!(shown(off, "Stylesheet", named).0, Some(json!(["https://idp.example.test/cb?code=T", null])));
    for (target, public) in [
        ("chrome-extension://abcdefghijklmnopabcdefghijklmnop/theme.css", false),
        ("chrome://settings/theme.css", false),
        ("file:///etc/theme.css", false),
        ("https://seven.sliccy.ai/os/theme.css", true),
    ] {
        let (header, read, sampled, _) = shown(&["https://example.test/hop.css", target], "Stylesheet", json!({"sourceURL":"https://example.test/hop.css"}));
        assert_eq!((header.is_some(), read, sampled), (public, public, public), "{target}");
    }
}

#[test]
fn stylesheet_redirect_tracking_ignores_other_requests_follows_untyped_first_hops_and_cuts_when_it_has_forgotten() {
    let request = |id: &str, kind: Option<&str>, url: &str, from: Option<&str>| {
        let mut params = json!({"requestId":id,"loaderId":"L0","frameId":"T","request":{"url":url,"method":"GET","headers":{}}});
        if let Some(kind) = kind { params["type"] = json!(kind); }
        if let Some(from) = from { params["redirectResponse"] = json!({"url":from,"status":302,"headers":{"Location":url}}); }
        params
    };
    let published = |cdp: &mut Cdp, s: &str, id: &str, url: &str| {
        let mut sheet = coverage_sheet(s, id, "T");
        sheet["params"]["header"]["sourceURL"] = json!(url);
        let mark = cdp.events.len();
        cdp.absorb(sheet);
        let header = cdp.events[mark..].iter().find(|e| e["method"] == "CSS.styleSheetAdded").map(|e| e["params"]["header"]["sourceURL"].clone());
        (header, cdp.call("CSS.getStyleSheetText", json!({"styleSheetId":id}), Some(s)).is_ok())
    };
    let (mut cdp, _, s) = coverage_seed();
    coverage_setup(&mut cdp, &s);
    let observer = cdp.guards["T"].clone();
    for at in 0..SHEET_FLOOD {
        let id = format!("XHR{at}");
        cdp.observe_sheet_request(Some(&observer), "Network.requestWillBeSent", &request(&id, Some("XHR"), "https://example.test/api", None));
        cdp.observe_sheet_request(Some(&observer), "Network.requestWillBeSent", &request(&id, Some("XHR"), "https://example.test/next", Some("https://vault.sliccy.ai/start")));
    }
    assert_eq!(cdp.tracked_sheet_requests(), 0);
    for (id, first, hop, chain, expected) in [
        ("other", Some("Other"), Some("Stylesheet"), ["https://vault.sliccy.ai/a", "https://idp.example.test/a?code=T"], (Some(json!("https://idp.example.test")), true)),
        ("untyped", None, Some("Stylesheet"), ["https://vault.sliccy.ai/b", "https://idp.example.test/b?code=T"], (Some(json!("https://idp.example.test")), true)),
        ("hop-untyped", Some("Stylesheet"), None, ["https://vault.sliccy.ai/c", "https://idp.example.test/c?code=T"], (Some(json!("https://idp.example.test")), true)),
        ("extension", Some("Other"), Some("Stylesheet"), ["https://example.test/hop.css", "chrome-extension://abcdefghijklmnopabcdefghijklmnop/theme.css"], (None, false)),
        ("xhr", Some("XHR"), Some("XHR"), ["https://vault.sliccy.ai/d", "https://idp.example.test/d?code=T"], (Some(json!("https://idp.example.test/d?code=T")), true)),
    ] {
        let r = format!("R-{id}");
        cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":observer,"params":request(&r, first, chain[0], None)}));
        cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":observer,"params":request(&r, hop, chain[1], Some(chain[0]))}));
        let url = if id == "extension" { chain[0] } else { chain[1] };
        assert_eq!(published(&mut cdp, &s, id, url), expected, "{id}");
    }
    let (mut cdp, _, s) = coverage_seed();
    coverage_setup(&mut cdp, &s);
    let observer = cdp.guards["T"].clone();
    cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":observer,"params":request("FIRST", Some("Stylesheet"), "https://example.test/first.css?v=1", None)}));
    for at in 0..SHEET_FLOOD {
        cdp.observe_sheet_request(Some(&observer), "Network.requestWillBeSent", &request(&format!("CSS{at}"), Some("Stylesheet"), &format!("https://example.test/s{at}.css"), None));
    }
    assert_eq!(cdp.tracked_sheet_requests(), SHEET_FLOOD);
    assert_eq!(published(&mut cdp, &s, "late", "https://example.test/late.css?v=1"), (Some(json!("https://example.test")), true));
    assert_eq!(published(&mut cdp, &s, "recent", &format!("https://example.test/s{}.css", SHEET_FLOOD - 1)), (Some(json!(format!("https://example.test/s{}.css", SHEET_FLOOD - 1))), true));
    cdp.absorb(json!({"method":"Target.targetDestroyed","params":{"targetId":"T"}}));
    assert_eq!(cdp.tracked_sheet_requests(), 0);
}

const SHEET_FLOOD: usize = 65536;
