const COVERAGE_URL: &str = "https://example.test/file.js";

fn coverage_sheet(s: &str, id: &str, frame: &str) -> Value {
    json!({"method":"CSS.styleSheetAdded","sessionId":s,"params":{"header":{"frameId":frame,"styleSheetId":id,"sourceURL":COVERAGE_URL,"origin":"regular"}}})
}

struct CoverageWire {
    peer: Box<dyn Transport>,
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
            "Debugger.getScriptSource" => json!({"scriptSource":"ordinary source"}),
            "CSS.getStyleSheetText" => json!({"text":"ordinary sheet"}),
            "Profiler.takePreciseCoverage" | "Profiler.getBestEffortCoverage" => {
                self.inbox.push_back(subscription_script(s, "unseen", COVERAGE_URL).to_string());
                json!({"timestamp":123,"result":ids.map(|id| json!({"scriptId":id,"url":COVERAGE_URL,"functions":[{"functionName":id,"ranges":[{"startOffset":0,"endOffset":8,"count":2}],"isBlockCoverage":true}]}))})
            }
            "CSS.stopRuleUsageTracking" => {
                self.inbox.push_back(coverage_sheet(s, "unseen", "T").to_string());
                json!({"ruleUsage":ids.map(|id| json!({"styleSheetId":id,"startOffset":0,"endOffset":8,"used":true}))})
            }
            _ => return self.peer.send_text(text),
        };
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
    let (mut cdp, state, s, _) = subscription_seed();
    let peer = std::mem::replace(&mut cdp.ws, Box::new(Pending { inbox: VecDeque::new(), answer: |_| vec![] }));
    cdp.ws = Box::new(CoverageWire { peer, inbox: VecDeque::new() });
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
            let params = if method == "Runtime.addBinding" { json!({"name":"subscriber"}) } else { json!({}) };
            cdp.call(method, params, Some(&s)).unwrap();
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
