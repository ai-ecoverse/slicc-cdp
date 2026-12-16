const CASE_B_PAGE: &str = "https://example.test/";
const CASE_B_SEVEN: &str = "https://seven.sliccy.ai/os/x.js";

const CASE_B_RELEASED_DIGEST: &str = "efb3c0d2b5373b28a46e8066cb6e6393063f12d0c63fbdc75cd00e9211858452";

struct CaseBWire {
    peer: Box<dyn Transport>,
    sent: Rc<RefCell<Vec<Value>>>,
    inbox: VecDeque<String>,
    scripts: Rc<RefCell<Vec<Value>>>,
    sheets: Rc<RefCell<Vec<Value>>>,
    before_read: Rc<RefCell<Vec<Value>>>,
}

impl Transport for CaseBWire {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(text).unwrap();
        self.sent.borrow_mut().push(call.clone());
        let s = call["sessionId"].as_str().unwrap_or("").to_string();
        let scripts = self.scripts.borrow().clone();
        let sheets = self.sheets.borrow().clone();
        let mut after = Vec::new();
        let result = match call["method"].as_str().unwrap_or("") {
            "Debugger.enable" => {
                for params in scripts.iter().filter(|p| p["replay"] == true) {
                    let mut params = params.clone();
                    params.as_object_mut().unwrap().remove("replay");
                    self.inbox.push_back(json!({"method":"Debugger.scriptParsed","sessionId":s,"params":params}).to_string());
                }
                json!({"debuggerId":"D"})
            }
            "CSS.enable" => {
                for header in sheets.iter().filter(|h| h["replay"] == true) {
                    let mut header = header.clone();
                    header.as_object_mut().unwrap().remove("replay");
                    self.inbox.push_back(json!({"method":"CSS.styleSheetAdded","sessionId":s,"params":{"header":header}}).to_string());
                }
                json!({})
            }
            "Debugger.getScriptSource" => json!({"scriptSource":format!("source of {}", call["params"]["scriptId"].as_str().unwrap_or(""))}),
            "CSS.getStyleSheetText" => json!({"text":format!("text of {}", call["params"]["styleSheetId"].as_str().unwrap_or(""))}),
            "Profiler.startPreciseCoverage" => json!({"timestamp":1.0}),
            "Profiler.takePreciseCoverage" | "Profiler.getBestEffortCoverage" => {
                let rows: Vec<Value> = scripts.iter().map(|p| json!({"scriptId":p["scriptId"],"url":p["url"],
                    "functions":[{"functionName":"","ranges":[{"startOffset":0,"endOffset":4,"count":1}],"isBlockCoverage":false}]})).collect();
                if call["method"] == "Profiler.takePreciseCoverage" { json!({"timestamp":2.0,"result":rows}) } else { json!({"result":rows}) }
            }
            "CSS.stopRuleUsageTracking" => json!({"ruleUsage":sheets.iter().map(|h| json!({"styleSheetId":h["styleSheetId"],"startOffset":0,"endOffset":3,"used":true})).collect::<Vec<_>>()}),
            "Debugger.resume" => {
                after.push(json!({"method":"Debugger.resumed","sessionId":s,"params":{}}).to_string());
                json!({})
            }
            "Profiler.enable" | "DOM.enable" | "CSS.startRuleUsageTracking" | "Debugger.setSkipAllPauses" => json!({}),
            _ => return self.peer.send_text(text),
        };
        if matches!(call["method"].as_str(), Some("Debugger.getScriptSource" | "CSS.getStyleSheetText")) {
            for event in self.before_read.borrow_mut().drain(..) { self.inbox.push_back(event.to_string()); }
        }
        self.inbox.push_back(json!({"id":call["id"],"sessionId":s,"result":result}).to_string());
        self.inbox.extend(after);
        Ok(())
    }

    fn recv_text(&mut self, deadline: Instant) -> Result<Option<String>, String> {
        match self.inbox.pop_front() {
            Some(text) => Ok(Some(text)),
            None => self.peer.recv_text(deadline),
        }
    }
}

struct CaseB {
    cdp: Cdp,
    state: Rc<RefCell<PopupState>>,
    s: String,
    guard: String,
    sent: Rc<RefCell<Vec<Value>>>,
    scripts: Rc<RefCell<Vec<Value>>>,
    sheets: Rc<RefCell<Vec<Value>>>,
    before_read: Rc<RefCell<Vec<Value>>>,
}

fn case_b_script(id: &str, url: &str, embedder: &str, replay: bool) -> Value {
    json!({"scriptId":id,"url":url,"embedderName":embedder,"executionContextId":8,"startLine":0,"startColumn":0,"endLine":0,"endColumn":4,
        "hash":format!("hash-{id}"),"executionContextAuxData":{"frameId":"T","isDefault":true,"type":"default"},"replay":replay})
}

fn case_b_sheet(id: &str, url: &str, inline: bool, owner: Option<u64>, replay: bool) -> Value {
    let mut h = json!({"styleSheetId":id,"frameId":"T","sourceURL":url,"origin":"regular","title":"","disabled":false,"isInline":inline,
        "isMutable":false,"isConstructed":false,"startLine":0,"startColumn":0,"length":3,"endLine":0,"endColumn":3,"replay":replay});
    if let Some(node) = owner { h["ownerNode"] = json!(node); }
    h
}

impl CaseB {
    fn new(runtime: bool) -> Self {
        let info = own_info(CASE_B_PAGE, "ordinary");
        let state = own_state(info.clone(), PopupFrame::Frame(json!({"id":"T","loaderId":"L0","url":CASE_B_PAGE,"securityOrigin":"https://example.test"})));
        let mut cdp = own_client_from(state.clone(), &info);
        let s = cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap()["sessionId"].as_str().unwrap().to_string();
        let guard = cdp.guards["T"].clone();
        let sent = Rc::new(RefCell::new(Vec::new()));
        let scripts = Rc::new(RefCell::new(Vec::new()));
        let sheets = Rc::new(RefCell::new(Vec::new()));
        let before_read = Rc::new(RefCell::new(Vec::new()));
        let peer = std::mem::replace(&mut cdp.ws, Box::new(Pending { inbox: VecDeque::new(), answer: |_| vec![] }));
        cdp.ws = Box::new(CaseBWire { peer, sent: sent.clone(), inbox: VecDeque::new(), scripts: scripts.clone(), sheets: sheets.clone(), before_read: before_read.clone() });
        if runtime {
            cdp.call("Runtime.enable", json!({}), Some(&s)).unwrap();
            cdp.absorb(json!({"method":"Runtime.executionContextCreated","sessionId":s,"params":{"context":{"id":8,"uniqueId":"page-world","origin":"https://example.test","name":"","auxData":{"frameId":"T","isDefault":true,"type":"default"}}}}));
        }
        CaseB { cdp, state, s, guard, sent, scripts, sheets, before_read }
    }

    fn calls(&self, method: &str, from: usize) -> usize {
        self.sent.borrow()[from..].iter().filter(|c| c["method"] == method && c["sessionId"] == json!(self.s)).count()
    }

    fn setup(&mut self, steps: &[(&str, Value)]) -> Vec<(String, String)> {
        let s = self.s.clone();
        let mut out = Vec::new();
        for (method, params) in steps {
            let mark = self.cdp.events.len();
            let reply = self.cdp.call(method, params.clone(), Some(&s));
            out.push((format!("setup {method}"), match reply { Ok(_) => "ok".into(), Err(e) => format!("refused {}", e.trim_end()) }));
            let announced: Vec<String> = self.cdp.events[mark..].iter().filter(|e| e["sessionId"] == json!(s) && matches!(e["method"].as_str(), Some("Debugger.scriptParsed" | "CSS.styleSheetAdded")))
                .map(|e| e["params"]["scriptId"].as_str().or(e["params"]["header"]["styleSheetId"].as_str()).unwrap_or("").to_string()).collect();
            if matches!(*method, "Debugger.enable" | "CSS.enable") { out.push((format!("announced by {method}"), if announced.is_empty() { "none".into() } else { announced.join(" ") })); }
        }
        out
    }

    fn live_script(&mut self, params: Value) -> String {
        self.scripts.borrow_mut().push(params.clone());
        let mut params = params;
        params.as_object_mut().unwrap().remove("replay");
        let event = json!({"method":"Debugger.scriptParsed","sessionId":self.s,"params":params});
        let mark = self.cdp.events.len();
        self.cdp.absorb(event.clone());
        if self.cdp.events[mark..].contains(&event) { "published" } else { "withheld" }.into()
    }

    fn observe(&mut self, session: &str, id: &str, kind: &str, frame: &str, loader: &str, url: &str) {
        for response in [false, true] {
            let mut params = json!({"requestId":id,"type":kind,"frameId":frame,"loaderId":loader});
            let method = if response {
                params["response"] = json!({"url":url,"status":200,"headers":{}});
                "Network.responseReceived"
            } else {
                params["request"] = json!({"url":url,"method":"GET","headers":{}});
                "Network.requestWillBeSent"
            };
            self.cdp.absorb(json!({"method":method,"sessionId":session,"params":params}));
        }
    }

    fn redirect_to_protected(session: &str, id: &str, url: &str) -> [Value; 2] {
        [json!({"method":"Network.requestWillBeSent","sessionId":session,"params":{"requestId":id,"frameId":"T","type":"Other","request":{"url":url,"method":"GET"}}}),
         json!({"method":"Network.responseReceivedExtraInfo","sessionId":session,"params":{"requestId":id,"statusCode":302,"headers":{"Location":POPUP_SEVEN}}})]
    }

    fn read(&mut self, method: &str, key: &str, id: &str) -> String {
        let s = self.s.clone();
        let from = self.sent.borrow().len();
        let reply = self.cdp.call(method, json!({key:id}), Some(&s));
        let forwarded = self.calls(method, from);
        match reply {
            Ok(v) => format!("forwarded={forwarded} {v}"),
            Err(e) => format!("forwarded={forwarded} refused {}", e.trim_end()),
        }
    }

    fn pull(&mut self, method: &str, field: &str, key: &str) -> String {
        let s = self.s.clone();
        let from = self.sent.borrow().len();
        let reply = self.cdp.call(method, json!({}), Some(&s));
        let forwarded = self.calls(method, from);
        match reply {
            Ok(v) => {
                let ids: Vec<&str> = v[field].as_array().map(|rows| rows.iter().filter_map(|r| r[key].as_str()).collect()).unwrap_or_default();
                format!("forwarded={forwarded} rows [{}]", ids.join(" "))
            }
            Err(e) => format!("forwarded={forwarded} refused {}", e.trim_end()),
        }
    }

    fn pause(&mut self, id: &str) -> Vec<(String, String)> {
        let s = self.s.clone();
        let pause = json!({"method":"Debugger.paused","sessionId":s,"params":{"reason":"other","callFrames":[{"callFrameId":format!("frame-{id}"),
            "functionName":"run","location":{"scriptId":id,"lineNumber":0,"columnNumber":0},"url":"","scopeChain":[],"this":{"type":"undefined"}}]}});
        let mark = self.cdp.events.len();
        let wire = self.sent.borrow().len();
        self.cdp.absorb(pause.clone());
        let shown = self.cdp.events[mark..].iter().find(|e| e["method"] == "Debugger.paused" && e["sessionId"] == json!(s)).cloned();
        let mut out = vec![
            ("Debugger.paused".to_string(), match &shown { Some(e) if *e == pause => "published with its stack".into(), Some(e) => format!("published changed {e}"), None => "withheld".into() }),
            ("guard Debugger.resume".to_string(), self.calls("Debugger.resume", wire).to_string()),
        ];
        let mark = self.cdp.events.len();
        let from = self.sent.borrow().len();
        let reply = self.cdp.call("Debugger.resume", json!({}), Some(&s));
        out.push(("client Debugger.resume".into(), match reply {
            Ok(v) => format!("forwarded={} {v}", self.calls("Debugger.resume", from)),
            Err(e) => format!("forwarded={} refused {}", self.calls("Debugger.resume", from), e.trim_end()),
        }));
        let resumed = self.cdp.events[mark..].iter().filter(|e| e["method"] == "Debugger.resumed" && e["sessionId"] == json!(s)).count();
        out.push(("Debugger.resumed delivered".into(), resumed.to_string()));
        out
    }
}

fn case_b_debugger_steps() -> Vec<(&'static str, Value)> {
    vec![
        ("Profiler.enable", json!({})),
        ("Profiler.startPreciseCoverage", json!({"callCount":true,"detailed":true})),
        ("Debugger.enable", json!({})),
    ]
}

fn case_b_script_reads(b: &mut CaseB, out: &mut Vec<(String, String)>, ids: &[&str]) {
    for id in ids {
        out.push((format!("{id} Debugger.getScriptSource"), b.read("Debugger.getScriptSource", "scriptId", id)));
    }
    out.push(("Profiler.takePreciseCoverage".into(), b.pull("Profiler.takePreciseCoverage", "result", "scriptId")));
    out.push(("Profiler.getBestEffortCoverage".into(), b.pull("Profiler.getBestEffortCoverage", "result", "scriptId")));
}

fn case_b_row1() -> Vec<(String, String)> {
    let mut b = CaseB::new(true);
    let url = "https://example.test/app.js";
    b.scripts.borrow_mut().push(case_b_script("pre-app", url, url, true));
    let mut out = b.setup(&case_b_debugger_steps());
    let guard = b.guard.clone();
    let live = "https://example.test/live.js";
    b.observe(&guard, "live", "Script", "T", "L0", live);
    out.push(("live-app scriptParsed after an observed response".into(), b.live_script(case_b_script("live-app", live, live, false))));
    case_b_script_reads(&mut b, &mut out, &["pre-app", "live-app"]);
    out
}

fn case_b_row2() -> Vec<(String, String)> {
    let mut b = CaseB::new(false);
    for header in [
        case_b_sheet("linked", "https://example.test/site.css", false, Some(12), true),
        case_b_sheet("imported", "https://example.test/imported.css", false, None, true),
        case_b_sheet("data-import", "data:text/css,p%7Bcolor:red%7D", false, None, true),
        case_b_sheet("data-owned", "data:text/css,b%7Bcolor:red%7D", false, Some(14), true),
        case_b_sheet("inline", CASE_B_PAGE, true, Some(13), true),
    ] {
        b.sheets.borrow_mut().push(header);
    }
    let from = b.sent.borrow().len();
    let mut out = b.setup(&[("DOM.enable", json!({})), ("CSS.enable", json!({})), ("CSS.startRuleUsageTracking", json!({}))]);
    for id in ["linked", "imported", "data-import", "data-owned", "inline"] {
        out.push((format!("{id} CSS.getStyleSheetText"), b.read("CSS.getStyleSheetText", "styleSheetId", id)));
    }
    out.push(("CSS.stopRuleUsageTracking".into(), b.pull("CSS.stopRuleUsageTracking", "ruleUsage", "styleSheetId")));
    out.push(("client Runtime.enable sent".into(), b.calls("Runtime.enable", from).to_string()));
    out
}

fn case_b_row3() -> Vec<(String, String)> {
    let mut b = CaseB::new(true);
    b.scripts.borrow_mut().push(case_b_script("inline-doc", CASE_B_PAGE, CASE_B_PAGE, true));
    let mut out = b.setup(&case_b_debugger_steps());
    case_b_script_reads(&mut b, &mut out, &["inline-doc"]);
    out
}

fn case_b_row3_observed() -> Vec<(String, String)> {
    let mut b = CaseB::new(true);
    let mut out = b.setup(&case_b_debugger_steps());
    let (guard, s) = (b.guard.clone(), b.s.clone());
    let document = "https://example.test/next";
    b.cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":guard,"params":{"requestId":"L1","loaderId":"L1","frameId":"T","type":"Document",
        "documentURL":document,"request":{"url":document,"method":"GET","headers":{}}}}));
    let frame = json!({"id":"T","loaderId":"L1","url":document,"securityOrigin":"https://example.test"});
    b.state.borrow_mut().frame = PopupFrame::Frame(frame.clone());
    b.cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"frame":frame,"type":"Navigation"}}));
    b.cdp.absorb(json!({"method":"Runtime.executionContextsCleared","sessionId":s,"params":{}}));
    b.cdp.absorb(json!({"method":"Runtime.executionContextCreated","sessionId":s,"params":{"context":{"id":8,"uniqueId":"next-world","origin":"https://example.test","name":"","auxData":{"frameId":"T","isDefault":true,"type":"default"}}}}));
    out.push(("inline-next scriptParsed in the observed document".into(), b.live_script(case_b_script("inline-next", document, document, false))));
    case_b_script_reads(&mut b, &mut out, &["inline-next"]);
    out
}

fn case_b_row4_late_enable() -> Vec<(String, String)> {
    let mut b = CaseB::new(true);
    let url = "https://example.test/dup.js";
    b.scripts.borrow_mut().push(case_b_script("old-dup", url, url, true));
    b.scripts.borrow_mut().push(case_b_script("new-dup", url, url, true));
    let guard = b.guard.clone();
    b.observe(&guard, "dup", "Script", "T", "L0", url);
    let mut out = b.setup(&case_b_debugger_steps());
    case_b_script_reads(&mut b, &mut out, &["old-dup", "new-dup"]);
    out
}

fn case_b_row4(variant: &str) -> Vec<(String, String)> {
    let mut b = CaseB::new(true);
    let url = "https://example.test/dup.js";
    b.scripts.borrow_mut().push(case_b_script("old-dup", url, url, true));
    let mut out = b.setup(&case_b_debugger_steps());
    let guard = b.guard.clone();
    let s = b.s.clone();
    match variant {
        "same key" => b.observe(&guard, "dup", "Script", "T", "L0", url),
        "other loader" => b.observe(&guard, "dup", "Script", "T", "L9", url),
        "other frame" => b.observe(&guard, "dup", "Script", "C", "L0", url),
        "other kind" => b.observe(&guard, "dup", "Stylesheet", "T", "L0", url),
        "other session" => b.observe(&s, "dup", "Script", "T", "L0", url),
        _ => unreachable!(),
    }
    out.push(("new-dup scriptParsed after the observed response".into(), b.live_script(case_b_script("new-dup", url, url, false))));
    case_b_script_reads(&mut b, &mut out, &["old-dup", "new-dup"]);
    out
}

fn case_b_marks(variant: &str) -> Vec<(String, String)> {
    let mut b = CaseB::new(true);
    let mut out = b.setup(&case_b_debugger_steps());
    let guard = b.guard.clone();
    let s = b.s.clone();
    let map = "https://example.test/app.js.map";
    let mut script = case_b_script("mapped", "https://example.test/bundle.js", "", false);
    script["sourceMapURL"] = json!(map);
    match variant {
        "ordinary map" => {}
        "map marked before" => for event in CaseB::redirect_to_protected(&guard, "mark", map) { b.cdp.absorb(event) },
        "map marked on another target" => {
            b.cdp.fixture_session_for("other-client", "other-target");
            for event in CaseB::redirect_to_protected("other-client", "mark", map) { b.cdp.absorb(event) }
        }
        "map marked before delivery" => {
            b.cdp.checking_page_events = true;
            out.push(("mapped scriptParsed while delivery is held".into(), b.live_script(script.clone())));
            for event in CaseB::redirect_to_protected(&guard, "mark", map) { b.cdp.absorb(event) }
            let mark = b.cdp.events.len();
            b.cdp.checking_page_events = false;
            b.cdp.flush_probe_events();
            let published = b.cdp.events[mark..].iter().any(|e| e["method"] == "Debugger.scriptParsed" && e["params"]["scriptId"] == "mapped");
            out.push(("mapped scriptParsed at delivery".into(), if published { "published" } else { "withheld" }.into()));
            case_b_script_reads(&mut b, &mut out, &["mapped"]);
            return out;
        }
        "map marked during the read" => {
            b.cdp.absorb(CaseB::redirect_to_protected(&s, "mark", map)[0].clone());
            b.before_read.borrow_mut().push(CaseB::redirect_to_protected(&s, "mark", map)[1].clone());
        }
        _ => unreachable!(),
    }
    out.push(("mapped scriptParsed".into(), b.live_script(script)));
    case_b_script_reads(&mut b, &mut out, &["mapped"]);
    out
}

fn case_b_row5(variant: &str) -> Vec<(String, String)> {
    let mut b = CaseB::new(true);
    let (id, url, embedder) = match variant {
        "realm-owned" | "stale" => ("bundle", "https://example.test/bundle.js", ""),
        "fetched before attach" => ("pre-app", "https://example.test/app.js", "https://example.test/app.js"),
        "protected" => ("private", CASE_B_SEVEN, CASE_B_SEVEN),
        _ => unreachable!(),
    };
    b.scripts.borrow_mut().push(case_b_script(id, url, embedder, true));
    let mut out = b.setup(&case_b_debugger_steps());
    if variant == "stale" {
        let s = b.s.clone();
        let pause = json!({"method":"Debugger.paused","sessionId":s,"params":{"reason":"other","callFrames":[{"callFrameId":"frame-stale",
            "functionName":"run","location":{"scriptId":id,"lineNumber":0,"columnNumber":0},"url":"","scopeChain":[],"this":{"type":"undefined"}}]}});
        let mark = b.cdp.events.len();
        b.cdp.absorb(pause.clone());
        out.push(("Debugger.paused".into(), if b.cdp.events[mark..].contains(&pause) { "published with its stack" } else { "withheld" }.into()));
        let wire = b.sent.borrow().len();
        let guard = b.guard.clone();
        b.cdp.absorb(json!({"method":"Page.frameStartedNavigating","sessionId":guard,"params":{"frameId":"T","url":POPUP_SEVEN,"loaderId":"LP"}}));
        out.push(("guard Debugger.resume after the lock".into(), b.calls("Debugger.resume", wire).to_string()));
        let from = b.sent.borrow().len();
        let reply = b.cdp.call("Debugger.resume", json!({}), Some(&s));
        out.push(("client Debugger.resume".into(), format!("forwarded={} {}", b.calls("Debugger.resume", from), match reply { Ok(v) => v.to_string(), Err(e) => format!("refused {}", e.trim_end()) })));
        return out;
    }
    out.extend(b.pause(id));
    out
}

fn case_b_transcripts() -> Vec<(String, Vec<(String, String)>)> {
    let mut rows = vec![
        ("1 fetched script at attach, delayed enable".to_string(), case_b_row1()),
        ("2 linked, imported and data: sheets at CSS enable".to_string(), case_b_row2()),
        ("3 inline script at attach".to_string(), case_b_row3()),
        ("3 inline script observed from its navigation".to_string(), case_b_row3_observed()),
    ];
    rows.push(("4 same address, response observed before a late enable".to_string(), case_b_row4_late_enable()));
    for variant in ["same key", "other loader", "other frame", "other kind", "other session"] {
        rows.push((format!("4 same address, {variant}"), case_b_row4(variant)));
    }
    for variant in ["ordinary map", "map marked before", "map marked on another target", "map marked before delivery", "map marked during the read"] {
        rows.push((format!("4 marks, {variant}"), case_b_marks(variant)));
    }
    for variant in ["realm-owned", "fetched before attach", "protected", "stale"] {
        rows.push((format!("5 pause, {variant}"), case_b_row5(variant)));
    }
    rows
}

#[test]
fn case_b_rows_equal_the_released_transcript() {
    let mut transcript = String::new();
    for (row, steps) in case_b_transcripts() {
        for (step, outcome) in steps {
            transcript.push_str(&format!("{row} | {step} | {outcome}\n"));
        }
    }
    assert_eq!(transcript.lines().count(), 160);
    assert_eq!(crate::hash::sha256_hex(transcript.as_bytes()), CASE_B_RELEASED_DIGEST, "\n{transcript}");
}
