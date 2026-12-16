const RECEIPT_URL: &str = "https://example.test/coverage.js";

fn receipt_event(session: &str, loader: &str, url: &str, status: Option<u16>) -> Value {
    coverage_network_event(session, "receipt", "Script", "T", loader, url, status)
}

#[test]
fn inline_proof_needs_continuous_observation_of_the_committing_loader() {
    let url = "https://example.test/document";
    for (case, allowed) in [
        ("observed", true),
        ("late", false),
        ("already-committed", false),
        ("opened", false),
        ("tree-only", false),
        ("client-document", false),
        ("pending", false),
        ("failed", false),
        ("redirect-from", false),
        ("redirect-to", false),
        ("other-loader", true),
        ("client-first", false),
    ] {
        let (mut cdp, _, session) = coverage_seed();
        let guard = cdp.guards["T"].clone();
        let commit = json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"frame":{
            "id":"T","loaderId":"NEW","url":url,"securityOrigin":"https://example.test"}}});
        if case == "already-committed" {
            cdp.absorb(commit.clone());
        }
        if case == "late" {
            cdp.coverage_responses
                .get_mut(&guard)
                .unwrap()
                .inline
                .stop();
        }
        coverage_network(
            &mut cdp,
            if case == "client-document" {
                &session
            } else {
                &guard
            },
            "NEW",
            "Document",
            "T",
            "NEW",
            url,
            false,
        );
        if case == "pending" || case == "failed" || case == "other-loader" {
            coverage_network(
                &mut cdp,
                &guard,
                "script",
                "Script",
                "T",
                if case == "other-loader" { "OLD" } else { "NEW" },
                url,
                false,
            );
        }
        if case == "failed" {
            cdp.absorb(json!({"method":"Network.loadingFailed","sessionId":guard,"params":{"requestId":"script","type":"Script"}}));
        }
        if case.starts_with("redirect-") {
            let (from, to) = if case == "redirect-from" {
                (url, RECEIPT_URL)
            } else {
                (RECEIPT_URL, url)
            };
            let mut hop = receipt_event(&guard, "NEW", to, None);
            hop["params"]["redirectResponse"] =
                json!({"url":from,"status":302,"headers":{"Location":to}});
            cdp.absorb(hop);
        }
        if case != "tree-only" {
            cdp.absorb(commit.clone());
        }
        if case == "opened" {
            let mut opened = commit;
            opened["method"] = json!("Page.documentOpened");
            cdp.absorb(opened);
        }
        if case == "late" {
            cdp.coverage_responses
                .get_mut(&guard)
                .unwrap()
                .inline
                .enable();
        }
        if case == "client-first" {
            coverage_network(
                &mut cdp, &session, "script", "Script", "T", "NEW", url, false,
            );
        }
        assert_eq!(
            cdp.coverage_inline(&session, "T", "NEW", url).is_some(),
            allowed,
            "{case}"
        );
    }
}

fn assessed_sources(cdp: &Cdp, from: usize) -> Vec<String> {
    let engine = cdp.guard.engine().unwrap();
    cdp.source_facts.borrow()[from..].iter().filter(|f| f["proof"]["sourceEvidence"].is_array()).flat_map(|f| {
        let facts: slicc_browsers::engine::SourceEvidenceFacts = serde_json::from_value(json!({"page":f["page"],"addressed":f["proof"],
            "sources":f["proof"]["sourceEvidence"]})).unwrap();
        let label = format!("{}{}", f["method"].as_str().unwrap(), if f["reply"] == true { " reply" } else { "" });
        let items = f["proof"]["sourceEvidence"].as_array().unwrap().clone();
        engine.source_evidence(&facts).unwrap().into_iter().zip(items).map(move |(a, item)| {
            let a = serde_json::to_value(a).unwrap();
            format!("{label} {} {} {} {}", item["current"]["subject"]["id"].as_str().unwrap(), item["stage"].as_str().unwrap(), a["record"].as_str().unwrap(),
                a["observation"]["kind"].as_str().unwrap())
        }).collect::<Vec<_>>()
    }).collect()
}

fn evidence_inline_document(b: &mut CaseB, document: &str) {
    let (guard, s) = (b.guard.clone(), b.s.clone());
    b.cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":guard,"params":{"requestId":"L1","loaderId":"L1","frameId":"T","type":"Document",
        "documentURL":document,"request":{"url":document,"method":"GET","headers":{}}}}));
    let frame = json!({"id":"T","loaderId":"L1","url":document,"securityOrigin":"https://example.test"});
    b.state.borrow_mut().frame = PopupFrame::Frame(frame.clone());
    b.cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"frame":frame,"type":"Navigation"}}));
    b.cdp.absorb(json!({"method":"Runtime.executionContextsCleared","sessionId":s,"params":{}}));
    b.cdp.absorb(json!({"method":"Runtime.executionContextCreated","sessionId":s,"params":{"context":{"id":8,"uniqueId":"next-world","origin":"https://example.test","name":"","auxData":{"frameId":"T","isDefault":true,"type":"default"}}}}));
}

#[test]
fn the_engine_assesses_the_source_facts_the_guard_sends_at_each_phase() {
    let app = "https://example.test/app.js";
    let mut b = CaseB::new(true);
    b.scripts.borrow_mut().push(case_b_script("pre-app", app, app, true));
    b.setup(&case_b_debugger_steps());
    assert!(b.read("Debugger.getScriptSource", "scriptId", "pre-app").starts_with("forwarded=1 {"));
    assert_eq!(b.pull("Profiler.takePreciseCoverage", "result", "scriptId"), "forwarded=1 rows [pre-app]");
    assert_eq!(assessed_sources(&b.cdp, 0), [
        "Debugger.scriptParsed pre-app announcement announcement unattributed",
        "Debugger.getScriptSource pre-app use published unattributed",
        "Debugger.getScriptSource reply pre-app use published unattributed",
        "Profiler.takePreciseCoverage reply pre-app use published unattributed",
    ]);

    let document = "https://example.test/next";
    let mut b = CaseB::new(true);
    b.setup(&case_b_debugger_steps());
    evidence_inline_document(&mut b, document);
    let from = b.cdp.source_facts.borrow().len();
    assert_eq!(b.live_script(case_b_script("next-inline", document, document, false)), "published");
    let mut label = case_b_script("next-label", document, document, false);
    label.as_object_mut().unwrap().remove("embedderName");
    assert_eq!(b.live_script(label), "published");
    assert!(b.read("Debugger.getScriptSource", "scriptId", "next-inline").starts_with("forwarded=1 {"));
    let guard = b.guard.clone();
    b.observe(&guard, "later", "Script", "T", "L1", document);
    assert!(b.read("Debugger.getScriptSource", "scriptId", "next-inline").starts_with("forwarded=1 {"));
    assert!(b.read("Debugger.getScriptSource", "scriptId", "next-label").starts_with("forwarded=1 {"));
    assert_eq!(assessed_sources(&b.cdp, from), [
        "Debugger.scriptParsed next-inline announcement announcement documentWatch",
        "Debugger.scriptParsed next-label announcement announcement unattributed",
        "Debugger.getScriptSource next-inline use published documentWatch",
        "Debugger.getScriptSource reply next-inline use published documentWatch",
        "Debugger.getScriptSource next-inline use published unattributed",
        "Debugger.getScriptSource reply next-inline use published unattributed",
        "Debugger.getScriptSource next-label use published unattributed",
        "Debugger.getScriptSource reply next-label use published unattributed",
    ]);

    let mut b = CaseB::new(false);
    for header in [
        case_b_sheet("linked", "https://example.test/site.css", false, Some(12), true),
        case_b_sheet("data-import", "data:text/css,p%7Bcolor:red%7D", false, None, true),
    ] {
        b.sheets.borrow_mut().push(header);
    }
    b.setup(&[("DOM.enable", json!({})), ("CSS.enable", json!({})), ("CSS.startRuleUsageTracking", json!({}))]);
    assert_eq!(b.pull("CSS.stopRuleUsageTracking", "ruleUsage", "styleSheetId"), "forwarded=1 rows [linked data-import]");
    assert_eq!(assessed_sources(&b.cdp, 0), [
        "CSS.styleSheetAdded linked announcement announcement unattributed",
        "CSS.styleSheetAdded data-import announcement announcement unattributed",
        "CSS.stopRuleUsageTracking reply linked use published unattributed",
        "CSS.stopRuleUsageTracking reply data-import use published unattributed",
    ]);
}

#[test]
fn a_script_in_a_client_created_world_is_assessed_through_its_creation_reply() {
    for created in [true, false] {
        let mut b = CaseB::new(true);
        b.setup(&case_b_debugger_steps());
        let s = b.s.clone();
        if created { b.cdp.created_contexts.insert((s.clone(), 9)); }
        b.cdp.absorb(json!({"method":"Runtime.executionContextCreated","sessionId":s,"params":{"context":{"id":9,"uniqueId":"client-world","origin":"","name":"client",
            "auxData":{"frameId":"T","isDefault":false,"type":"isolated"}}}}));
        let from = b.cdp.source_facts.borrow().len();
        let mut script = case_b_script("isolated", "https://example.test/tool.js", "https://example.test/tool.js", false);
        script["executionContextId"] = json!(9);
        script["executionContextAuxData"] = json!({"frameId":"T","isDefault":false,"type":"isolated"});
        assert_eq!(b.live_script(script), if created { "published" } else { "withheld" }, "{created}");
        let facts = b.cdp.source_facts.borrow()[from..].to_vec();
        if created {
            assert_eq!(facts[0]["proof"]["sourceWorlds"]["client-world"]["createdWorld"]["id"], 9);
            assert_eq!(assessed_sources(&b.cdp, from), ["Debugger.scriptParsed isolated announcement announcement unattributed"]);
        } else {
            assert!(facts.is_empty(), "{facts:?}");
        }
    }
}

#[test]
fn the_console_stack_projection_takes_only_its_own_context_and_source_facts_stay_on_source_decisions() {
    let revision = "r";
    let page = json!({"revision":revision,"frames":[{"id":"T","loaderId":"L0","url":"https://example.test/","securityOrigin":"https://example.test"}]});
    let params = json!({"type":"log","args":[],"executionContextId":1,"timestamp":1,"stackTrace":{"callFrames":[
        {"functionName":"hidden","scriptId":"private","url":"","lineNumber":0,"columnNumber":0},
        {"functionName":"shown","scriptId":"public","url":"https://example.test/a.js","lineNumber":0,"columnNumber":0}]}});
    let engine = crate::protected::Protected::new(&[]);
    let engine = engine.engine().unwrap();
    let verdict = |context: Value| {
        let facts: slicc_browsers::engine::DispatchFacts = serde_json::from_value(json!({"method":"Runtime.consoleAPICalled","params":params,"page":page,"context":context})).unwrap();
        serde_json::to_value(engine.event(&facts).unwrap()).unwrap()
    };
    let console = json!({"scripts":{"private":{"visibility":"private"}},"privateObjects":{}});
    let projected = verdict(console.clone());
    assert_eq!(projected["action"], "rewrite", "{projected}");
    assert_eq!(projected["params"]["stackTrace"]["callFrames"], json!([params["stackTrace"]["callFrames"][1]]));
    for key in ["sourceEvidence", "sourceWorlds", "targetId", "ownedBlank", "opaqueDocuments"] {
        let mut extended = console.clone();
        extended[key] = match key { "targetId" => json!("T"), "sourceEvidence" => json!([]), _ => json!({}) };
        assert_ne!(verdict(extended), projected, "{key}");
    }
    let mut b = CaseB::new(true);
    b.scripts.borrow_mut().push(case_b_script("pre-app", "https://example.test/app.js", "https://example.test/app.js", true));
    b.setup(&case_b_debugger_steps());
    b.read("Debugger.getScriptSource", "scriptId", "pre-app");
    b.pull("Profiler.takePreciseCoverage", "result", "scriptId");
    b.scripts.borrow_mut().clear();
    b.pull("Profiler.takePreciseCoverage", "result", "scriptId");
    let facts = b.cdp.source_facts.borrow().clone();
    assert!(!facts.is_empty());
    for f in &facts {
        let method = f["method"].as_str().unwrap();
        assert!(matches!(method, "Debugger.scriptParsed" | "CSS.styleSheetAdded" | "Debugger.getScriptSource" | "Profiler.takePreciseCoverage" | "CSS.stopRuleUsageTracking"), "{method}");
        assert_eq!(f["proof"]["sourceEvidence"].is_array(), f["proof"]["scripts"].is_object() || f["proof"]["styleSheets"].is_object(), "{f}");
        assert!(f["proof"].get("privateObjects").is_none(), "{f}");
    }
    assert!(facts.iter().any(|f| f["method"] == "Profiler.takePreciseCoverage" && f["proof"].get("sourceEvidence").is_none()));
}

#[test]
fn case_b_sources_stay_unattributed_and_only_observed_marks_are_contrary() {
    use super::coverage::{Kind, Provenance};
    let assessed = |b: &CaseB, kind: Kind, id: &str| b.cdp.source_provenance(&b.s, &(kind, id.into()), CASE_B_PAGE);
    let mut b = CaseB::new(true);
    let url = "https://example.test/dup.js";
    b.scripts.borrow_mut().push(case_b_script("old-dup", url, url, true));
    b.scripts.borrow_mut().push(case_b_script("inline-doc", CASE_B_PAGE, CASE_B_PAGE, true));
    b.scripts.borrow_mut().push(case_b_script("private", CASE_B_SEVEN, CASE_B_SEVEN, true));
    b.setup(&case_b_debugger_steps());
    let guard = b.guard.clone();
    b.observe(&guard, "dup", "Script", "T", "L0", url);
    b.live_script(case_b_script("new-dup", url, url, false));
    for id in ["old-dup", "new-dup", "inline-doc"] {
        assert_eq!(assessed(&b, Kind::Script, id), Some(Provenance::Unattributed), "{id}");
    }
    assert_eq!(assessed(&b, Kind::Script, "private"), Some(Provenance::Contrary("resource")));
    let map = "https://example.test/app.js.map";
    let mut mapped = case_b_script("mapped", "https://example.test/bundle.js", "", false);
    mapped["sourceMapURL"] = json!(map);
    b.live_script(mapped);
    assert_eq!(assessed(&b, Kind::Script, "mapped"), Some(Provenance::Unattributed));
    for event in CaseB::redirect_to_protected(&guard, "mark", map) { b.cdp.absorb(event); }
    assert_eq!(assessed(&b, Kind::Script, "mapped"), Some(Provenance::Contrary("sourceMap")));
    b.observe(&guard, "later", "Script", "T", "L0", map);
    assert_eq!(assessed(&b, Kind::Script, "mapped"), Some(Provenance::Contrary("sourceMap")));
    let mut b = CaseB::new(false);
    for header in [
        case_b_sheet("linked", "https://example.test/site.css", false, Some(12), true),
        case_b_sheet("data-import", "data:text/css,p%7Bcolor:red%7D", false, None, true),
        case_b_sheet("inline", CASE_B_PAGE, true, Some(13), true),
    ] {
        b.sheets.borrow_mut().push(header);
    }
    b.setup(&[("DOM.enable", json!({})), ("CSS.enable", json!({}))]);
    for id in ["linked", "data-import", "inline"] {
        assert_eq!(assessed(&b, Kind::Sheet, id), Some(Provenance::Unattributed), "{id}");
    }
}

#[test]
fn fetched_sources_take_no_attribution_from_the_request_log() {
    for kind in ["Script", "Stylesheet"] {
        for evidence in COVERAGE_EVIDENCE {
            let (mut cdp, _, s) = coverage_seed();
            coverage_setup(&mut cdp, &s);
            let url = "https://example.test/fetched";
            coverage_fetched_source(&mut cdp, kind, evidence, url);
            let event = if kind == "Script" {
                let mut event = subscription_script(&s, "current", COVERAGE_URL);
                event["params"]["embedderName"] = json!(url);
                event
            } else {
                let mut event = coverage_sheet(&s, "current", "T");
                event["params"]["header"]["sourceURL"] = json!(url);
                event
            };
            cdp.absorb(event);
            let source_kind = if kind == "Script" { super::coverage::Kind::Script } else { super::coverage::Kind::Sheet };
            assert_eq!(cdp.source_provenance(&s, &(source_kind, "current".into()), "https://example.test/"),
                Some(super::coverage::Provenance::Unattributed), "{kind} {evidence}");
            assert!(cdp.source_facts.borrow().iter().all(|f| ["finalURL", "redirected", "inlineProof"].iter().all(|k| !f.to_string().contains(&format!("\"{k}\"")))), "{kind} {evidence}");
        }
    }
}

#[test]
fn a_later_matching_request_turns_a_corroborated_script_unattributed() {
    use super::coverage::{Kind, Provenance};
    let document = "https://example.test/next";
    let mut b = CaseB::new(true);
    b.setup(&case_b_debugger_steps());
    evidence_inline_document(&mut b, document);
    b.live_script(case_b_script("next-inline", document, document, false));
    let provenance = |b: &CaseB| b.cdp.source_provenance(&b.s, &(Kind::Script, "next-inline".into()), document);
    assert_eq!(provenance(&b), Some(Provenance::Corroborated(document.into())));
    let guard = b.guard.clone();
    b.observe(&guard, "pending", "Script", "T", "L1", document);
    assert_eq!(provenance(&b), Some(Provenance::Unattributed));
}

#[test]
fn a_display_label_never_corroborates_an_inline_script() {
    use super::coverage::{Kind, Provenance};
    for (label_only, expected) in [(true, None), (false, Some("https://example.test/next"))] {
        let document = "https://example.test/next";
        let mut b = CaseB::new(true);
        b.setup(&case_b_debugger_steps());
        evidence_inline_document(&mut b, document);
        let mut script = case_b_script("next-inline", document, document, false);
        if label_only { script.as_object_mut().unwrap().remove("embedderName"); }
        let from = b.cdp.source_facts.borrow().len();
        assert_eq!(b.live_script(script), "published", "{label_only}");
        let assessed = b.cdp.source_provenance(&b.s, &(Kind::Script, "next-inline".into()), document);
        assert_eq!(assessed, Some(expected.map_or(Provenance::Unattributed, |url| Provenance::Corroborated(url.into()))), "{label_only}");
        let proof = b.cdp.source_facts.borrow()[from]["proof"].clone();
        assert_eq!(proof["scripts"]["next-inline"].get("inlineProof").is_some(), !label_only, "{label_only}");
        assert!(b.read("Debugger.getScriptSource", "scriptId", "next-inline").starts_with("forwarded=1 {"), "{label_only}");
    }
}

fn engine_client_tool(method: &str, params: Value, scripts: Value) -> Value {
    let facts = serde_json::from_value(json!({"method":method,"params":params,
        "page":{"frames":[{"id":"T","loaderId":"L0","url":"https://example.test/"}],"revision":"r"},
        "addressed":{"sessionId":"S","revision":"r","visibility":"public","level":"page","boundFrames":["T"],
            "frame":{"sessionId":"S","revision":"r","frameId":"T","loaderId":"L0"},"scripts":scripts}})).unwrap();
    serde_json::to_value(slicc_browsers::engine::Engine::embedded().unwrap().command(&facts).unwrap()).unwrap()
}

#[test]
fn without_source_evidence_the_engine_keeps_its_strict_source_rule_and_admits_no_new_command() {
    let refuse = json!({"action":"refuse","reason":"surface.protected"});
    let source = json!({"action":"allow","replyFilter":"publicScriptSource"});
    let read = json!({"scriptId":"replay"});
    let owner = |embedder: Option<&str>| {
        let mut r = json!({"replay":{"sessionId":"S","revision":"r","frameId":"T","loaderId":"L0","visibility":"public","executionContextId":8,"url":COVERAGE_URL}});
        if let Some(embedder) = embedder { r["replay"]["embedderName"] = json!(embedder); }
        r
    };
    let mut proved = owner(Some(COVERAGE_URL));
    proved["replay"]["redirected"] = json!(false);
    let code = json!({"source":"globalThis.probe = 1"});
    for (method, params, scripts, expected) in [
        ("Debugger.getScriptSource", read.clone(), json!({}), &refuse),
        ("Debugger.getScriptSource", read.clone(), owner(Some(COVERAGE_URL)), &refuse),
        ("Debugger.getScriptSource", read.clone(), owner(None), &refuse),
        ("Debugger.getScriptSource", read.clone(), proved, &source),
        ("Debugger.getScriptSource", read.clone(), owner(Some("")), &source),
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

fn receipt_state(target: &str, rows: &[(&str, &str, &str, &str)]) -> super::DocumentState {
    let frames = rows.iter().map(|(id, url, origin, parent)| (id.to_string(), vec![format!("L-{id}"), url.to_string(), origin.to_string(), String::new(), parent.to_string()])).collect();
    super::DocumentState { frames, worker: None, scope: None, epoch: 0, page_scope: Some((target.to_string(), 0, 0)), runtime_scope_epoch: None }
}

fn receipt(id: &str) -> Value {
    json!({"sessionId":"S","revision":"r","frameId":id,"loaderId":format!("L-{id}")})
}

#[test]
fn opaque_document_receipts_name_only_frames_the_guard_measured_or_created() {
    let mut cdp = Cdp::from_transport(Box::new(Pending { inbox: VecDeque::new(), answer: |_| vec![] }));
    cdp.targets.insert("IF".into(), json!({"targetId":"IF","type":"iframe","url":"about:srcdoc"}));
    cdp.targets.insert("P".into(), json!({"targetId":"P","type":"page","url":"about:blank"}));
    let receipts = |cdp: &Cdp, target: &str, rows: &[(&str, &str, &str, &str)]| -> Value {
        Value::Object(cdp.coverage_receipts("S", target, &receipt_state(target, rows), "r").into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    };
    assert_eq!(receipts(&cdp, "IF", &[("IF", "about:srcdoc", "://", "")]), json!({"opaqueDocuments":{"IF":receipt("IF")}}));
    assert_eq!(receipts(&cdp, "P", &[("P", "about:srcdoc", "://", "")]), json!({}));
    assert_eq!(receipts(&cdp, "IF", &[("IF", "about:srcdoc", "https://example.test", "")]), json!({}));
    assert_eq!(receipts(&cdp, "P", &[("P", "about:blank", "://", "")]), json!({}));
    cdp.created_blanks.insert("P".into(), ("P".into(), "L-OLD".into(), 0));
    assert_eq!(receipts(&cdp, "P", &[("P", "about:blank", "://", "")]), json!({}));
    cdp.created_blanks.insert("P".into(), ("P".into(), "L-P".into(), 0));
    assert_eq!(receipts(&cdp, "P", &[("P", "about:blank", "://", "")]), json!({"ownedBlank":receipt("P")}));
    assert_eq!(receipts(&cdp, "P", &[("P", "data:text/html,x", "://", "")]), json!({}));
    let world = |cdp: &mut Cdp, session: &str, unique: &str, frame: &str, loader: &str, origin: &str, default: bool| {
        cdp.context_proofs.insert((session.into(), unique.into()), super::ContextProof { id:1, frame:frame.into(), origin:origin.into(), name:String::new(),
            loader:Some(loader.into()), default, generation:1 });
    };
    let with_world = |id: &str, unique: &str| { let mut r = receipt(id); r["uniqueId"] = json!(unique); r };
    world(&mut cdp, "OTHER", "foreign", "P", "L-P", "null", true);
    world(&mut cdp, "S", "isolated", "P", "L-P", "", false);
    world(&mut cdp, "S", "stale", "P", "L-OLD", "null", true);
    world(&mut cdp, "S", "ordinary", "P", "L-P", "https://example.test", true);
    assert_eq!(receipts(&cdp, "P", &[("P", "about:blank", "://", "")]), json!({"ownedBlank":receipt("P")}));
    world(&mut cdp, "S", "blank-world", "P", "L-P", "null", true);
    assert_eq!(receipts(&cdp, "P", &[("P", "about:blank", "://", "")]), json!({"ownedBlank":with_world("P", "blank-world")}));
    world(&mut cdp, "S", "second-world", "P", "L-P", "://", true);
    assert_eq!(receipts(&cdp, "P", &[("P", "about:blank", "://", "")]), json!({"ownedBlank":receipt("P")}));
    world(&mut cdp, "S", "srcdoc-world", "IF", "L-IF", "null", true);
    assert_eq!(receipts(&cdp, "IF", &[("IF", "about:srcdoc", "://", "")]), json!({"opaqueDocuments":{"IF":with_world("IF", "srcdoc-world")}}));
    world(&mut cdp, "S", "child-world", "A", "L-A", "null", true);
    let children = [
        ("P", "https://example.test/", "https://example.test", ""),
        ("A", "about:srcdoc", "://", "P"),
        ("B", "about:blank", "://", "P"),
        ("D", "data:text/html,x", "://", "P"),
        ("X", "https://example.test/sandboxed", "://", "P"),
        ("Y", "about:blank", "https://example.test", "P"),
    ];
    assert_eq!(receipts(&cdp, "P", &children), json!({"opaqueDocuments":{"A":receipt("A"),"B":receipt("B"),"D":receipt("D")}}));
}

#[test]
fn a_receipted_srcdoc_root_admits_pull_coverage_and_an_unreceipted_one_does_not() {
    for (kind, allowed) in [("iframe", true), ("page", false)] {
        let mut cdp = Cdp::from_transport(Box::new(Pending { inbox: VecDeque::new(), answer: |_| vec![] }));
        cdp.targets.insert("IF".into(), json!({"targetId":"IF","type":kind,"url":"about:srcdoc"}));
        cdp.session_targets.insert("S".into(), "IF".into());
        let state = receipt_state("IF", &[("IF", "about:srcdoc", "://", "")]);
        let facts = cdp.coverage_facts("S", &state, "Profiler.takePreciseCoverage", &json!({})).unwrap();
        assert_eq!(facts.addressed.get("opaqueDocuments").is_some(), allowed, "{kind}");
        let verdict = serde_json::to_value(cdp.guard.engine().unwrap().command(&facts).unwrap()).unwrap();
        assert_eq!(verdict == json!({"action":"allow","replyFilter":"scripts"}), allowed, "{kind} {verdict}");
    }
}

struct CoverageErrorWire {
    peer: Box<dyn Transport>,
    inbox: VecDeque<String>,
    sent: Rc<RefCell<Vec<String>>>,
}

impl Transport for CoverageErrorWire {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(text).unwrap();
        if let Some(method @ ("Debugger.getScriptSource" | "Profiler.takePreciseCoverage" | "CSS.stopRuleUsageTracking")) = call["method"].as_str() {
            self.sent.borrow_mut().push(method.to_string());
            self.inbox.push_back(json!({"id":call["id"],"sessionId":call["sessionId"],"error":{"code":-32000,"message":"Coverage has not been started","data":"BACKENDDETAIL"}}).to_string());
            return Ok(());
        }
        self.peer.send_text(text)
    }

    fn recv_text(&mut self, deadline: Instant) -> Result<Option<String>, String> {
        match self.inbox.pop_front() {
            Some(text) => Ok(Some(text)),
            None => self.peer.recv_text(deadline),
        }
    }
}

#[test]
fn a_backend_error_to_a_source_read_or_pull_keeps_chromes_message() {
    let (mut cdp, _, s) = coverage_seed();
    coverage_setup(&mut cdp, &s);
    let sent = Rc::new(RefCell::new(Vec::new()));
    let peer = std::mem::replace(&mut cdp.ws, Box::new(Pending { inbox: VecDeque::new(), answer: |_| vec![] }));
    cdp.ws = Box::new(CoverageErrorWire { peer, inbox: VecDeque::new(), sent: sent.clone() });
    for (method, params) in [
        ("Debugger.getScriptSource", json!({"scriptId":"replay"})),
        ("Profiler.takePreciseCoverage", json!({})),
        ("CSS.stopRuleUsageTracking", json!({})),
    ] {
        let from = sent.borrow().len();
        let error = cdp.call(method, params, Some(&s)).unwrap_err();
        assert_eq!(error.trim_end(), format!("{method}: Coverage has not been started"), "{method}");
        assert!(!error.contains("BACKENDDETAIL"), "{method}");
        assert_eq!(sent.borrow()[from..], [method.to_string()], "{method}");
    }
    assert!(cdp.source_facts.borrow().iter().filter(|f| f["backendError"] == true).count() == 3);
    let from = sent.borrow().len();
    assert!(cdp.call("Debugger.getScriptSource", json!({"scriptId":"never-published"}), Some(&s)).unwrap_err().starts_with("slicc: refused:"));
    assert_eq!(sent.borrow().len(), from);
}
