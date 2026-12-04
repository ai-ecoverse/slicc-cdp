const PAUSE_URL: &str = "https://example.test/live?step=pre";
const PAUSE_INVALID: &str = "https://exa%20mple.test/";

type PauseWire = std::rc::Rc<std::cell::RefCell<Vec<Value>>>;

struct PausePeer {
    inner: Box<dyn Transport>,
    wire: PauseWire,
}

impl Transport for PausePeer {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.wire.borrow_mut().push(serde_json::from_str(text).unwrap());
        self.inner.send_text(text)
    }

    fn recv_text(&mut self, until: Instant) -> Result<Option<String>, String> {
        self.inner.recv_text(until)
    }
}

fn pause_page() -> (Cdp, PauseWire) {
    let mut cdp = error_page_client_url("https://example.test/");
    observe_document(&mut cdp);
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"G","params":{"frame":{"id":"F","loaderId":"L","url":"https://example.test/","securityOrigin":"https://example.test"}}}));
    let wire = PauseWire::default();
    let inner = std::mem::replace(&mut cdp.ws, Box::new(Pending { inbox:VecDeque::new(), answer: |_| vec![] }));
    cdp.ws = Box::new(PausePeer { inner, wire: wire.clone() });
    (cdp, wire)
}

fn pause_notice(stage: &str, url: &str, frame: &str) -> Value {
    let mut event = json!({"method":"Fetch.requestPaused","sessionId":"S","params":{"requestId":"R","networkId":"N","frameId":frame,"resourceType":"Ping","request":{"url":url,"method":"POST","headers":{}}}});
    if stage == "response" {
        event["params"]["responseStatusCode"] = json!(200);
        event["params"]["responseHeaders"] = json!([{"name":"X-Reply","value":"reply-value"}]);
    } else if stage == "auth" {
        event["method"] = json!("Fetch.authRequired");
        event["params"]["authChallenge"] = json!({"source":"Server","origin":url,"scheme":"basic","realm":"challenge"});
    }
    event
}

fn deliver_pause(cdp: &mut Cdp, stage: &str, frame: &str) {
    cdp.absorb(pause_notice(stage, PAUSE_URL, frame));
    if stage == "auth" {
        assert!(cdp.events().iter().any(|e| e["method"] == "Fetch.authRequired" && e["params"]["requestId"] == "R"));
    } else {
        assert_eq!(cdp.next_paused(Some("S"), Duration::ZERO).unwrap().unwrap().request_id, "R");
    }
}

fn move_pause_frame(cdp: &mut Cdp, state: &str) {
    let (method, params) = match state {
        "ordinary" => return,
        "pending" => ("Page.frameStartedNavigating", json!({"frameId":"F","loaderId":"L2","url":POPUP_SEVEN,"navigationType":"differentDocument"})),
        "sealed" => ("Page.frameNavigated", json!({"frame":{"id":"F","loaderId":"L2","url":POPUP_ERROR,"unreachableUrl":POPUP_SEVEN,"securityOrigin":"://"}})),
        "failed-read" => ("Page.frameNavigated", json!({"frame":{"id":"F","loaderId":"L2","url":"about:blank","securityOrigin":"://"}})),
        "protected-child" => ("Page.frameNavigated", json!({"frame":{"id":"C","parentId":"F","loaderId":"LC2","url":POPUP_SEVEN,"securityOrigin":"https://seven.sliccy.ai"}})),
        _ => unreachable!(),
    };
    for session in ["G", "S"] { cdp.absorb(json!({"method":method,"sessionId":session,"params":params})); }
    if state == "protected-child" {
        assert!(cdp.frame_protected("C"));
        assert!(!cdp.frame_protected("F"));
    }
    if state == "failed-read" { cdp.note_origin_read("T", true, None); }
    assert!(cdp.document_locked("S"), "{state}");
    assert!(!cdp.session_blocked("S"), "{state}");
}

fn pause_refused(cdp: &mut Cdp, wire: &PauseWire, method: &str, params: Value, session: &str) {
    wire.borrow_mut().clear();
    let error = cdp.call(method, params.clone(), Some(session)).expect_err(&format!("{session} {method} {params}"));
    assert!(error.starts_with("slicc: refused:"), "{method}: {error}");
    assert!(!wire.borrow().iter().any(|c| c["method"] == method && c["sessionId"] == session), "{method}");
}

fn check_pause_settlements(state: &str) {
    for (stage, method, mut params) in [
        ("request", "Fetch.continueRequest", json!({})),
        ("request", "Fetch.continueRequest", json!({"url":"https://elsewhere.test/rewrite"})),
        ("request", "Fetch.continueRequest", json!({"method":"PUT"})),
        ("request", "Fetch.continueRequest", json!({"headers":[{"name":"X-Test","value":"new"}]})),
        ("request", "Fetch.continueRequest", json!({"postData":"YQ=="})),
        ("request", "Fetch.fulfillRequest", json!({"responseCode":201,"body":"Yg=="})),
        ("request", "Fetch.failRequest", json!({"errorReason":"Aborted"})),
        ("response", "Fetch.continueResponse", json!({"responseCode":202,"responseHeaders":[]})),
        ("response", "Fetch.fulfillRequest", json!({"responseCode":204})),
        ("response", "Fetch.failRequest", json!({"errorReason":"Aborted"})),
        ("auth", "Fetch.continueWithAuth", json!({"authChallengeResponse":{"response":"CancelAuth"}})),
    ] {
        let (mut cdp, wire) = pause_page();
        let frame = if state == "protected-child" { "C" } else { "F" };
        if frame == "C" {
            cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"C","parentId":"F","loaderId":"LC","url":"https://example.test/child","securityOrigin":"https://example.test"}}}));
        }
        deliver_pause(&mut cdp, stage, frame);
        move_pause_frame(&mut cdp, state);
        params["requestId"] = json!("R");
        wire.borrow_mut().clear();
        let ack = cdp.call(method, params.clone(), Some("S"));
        assert_eq!(ack, Ok(json!({})), "{state} {stage} {method} {params}");
        assert!(!wire.borrow().iter().any(|c| c["method"] == "Page.getFrameTree"), "{state} {method}");
        assert_eq!(wire.borrow().iter().filter(|c| c["method"] == method && c["sessionId"] == "S" && c["params"] == params).count(), 1);
        pause_refused(&mut cdp, &wire, method, params, "S");
    }
}

#[test]
fn pause_ownership_settles_only_the_delivered_stage() {
    for state in ["ordinary", "pending", "sealed", "failed-read"] { check_pause_settlements(state); }
}

#[test]
fn pause_ownership_preserves_settlement_after_a_protected_child_commit() {
    check_pause_settlements("protected-child");
}

#[test]
fn pause_ownership_requires_delivery_and_a_live_owner() {
    for state in ["queued", "stale-queue", "wrong-session", "blocked", "protected-root", "detached", "disabled"] {
        let (mut cdp, wire) = pause_page();
        if state.ends_with("queue") || state == "queued" {
            cdp.absorb(pause_notice("request", PAUSE_URL, "F"));
            if state == "stale-queue" { move_pause_frame(&mut cdp, "sealed"); }
        } else {
            deliver_pause(&mut cdp, "request", "F");
        }
        match state {
            "protected-root" => {
                cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"G","params":{"frame":{"id":"F","loaderId":"L2","url":POPUP_SEVEN,"securityOrigin":"https://seven.sliccy.ai"}}}));
                assert!(cdp.session_blocked("S"));
                assert!(wire.borrow().iter().any(|c| c["method"] == "Fetch.disable" && c["sessionId"] == "S"));
                assert!(wire.borrow().iter().any(|c| c["method"] == "Target.detachFromTarget" && c["params"]["sessionId"] == "S"));
            }
            "blocked" => cdp.block("S"),
            "detached" => cdp.absorb(json!({"method":"Target.detachedFromTarget","params":{"sessionId":"S","targetId":"T"}})),
            "disabled" => { cdp.call("Fetch.disable", json!({}), Some("S")).unwrap(); }
            _ => (),
        }
        let session = if state == "wrong-session" { "OTHER" } else { "S" };
        pause_refused(&mut cdp, &wire, "Fetch.continueRequest", json!({"requestId":"R"}), session);
    }
}

#[test]
fn pause_ownership_does_not_admit_destinations_or_reads() {
    for url in [POPUP_SEVEN, PAUSE_INVALID] {
        for stage in ["request", "response", "auth"] {
            let (mut cdp, wire) = pause_page();
            cdp.absorb(pause_notice(stage, url, "F"));
            assert!(cdp.next_paused(None, Duration::ZERO).unwrap().is_none());
            assert!(!cdp.events().iter().any(|e| e["method"].as_str().is_some_and(|s| s.starts_with("Fetch."))));
            for method in ["Fetch.continueRequest", "Fetch.continueResponse", "Fetch.continueWithAuth", "Fetch.fulfillRequest", "Fetch.failRequest", "Fetch.getResponseBody", "Fetch.takeResponseBodyAsStream"] {
                pause_refused(&mut cdp, &wire, method, json!({"requestId":"R"}), "S");
            }
        }
        let (mut cdp, wire) = pause_page();
        deliver_pause(&mut cdp, "response", "F");
        move_pause_frame(&mut cdp, "sealed");
        for (method, params) in [
            ("Fetch.continueRequest", json!({"requestId":"R","url":url})),
            ("Fetch.continueRequest", json!({"requestId":"R","headers":[{"name":"Host","value":url.split('/').nth(2).unwrap()}]})),
            ("Fetch.fulfillRequest", json!({"requestId":"R","responseCode":200,"responseHeaders":[{"name":"Refresh","value":format!("0;url={url}")}]})),
            ("Fetch.continueWithAuth", json!({"requestId":"R","authChallengeResponse":{"response":"Default"}})),
            ("Fetch.failRequest", json!({"requestId":"unknown","errorReason":"Aborted"})),
            ("Fetch.continueResponse", json!({"requestId":"R","frameId":"F"})),
            ("Network.continueInterceptedRequest", json!({"interceptionId":"R"})),
            ("Fetch.continueResponse", json!({"requestId":"R","responseCode":302,"responseHeaders":[{"name":"Location","value":url}]})),
            ("Fetch.fulfillRequest", json!({"requestId":"R","responseCode":302,"responseHeaders":[{"name":"Location","value":url}]})),
            ("Fetch.fulfillRequest", json!({"requestId":"R","responseCode":200,"responseHeaders":[{"name":"Set-Cookie","value":"a=b; Domain=seven.sliccy.ai"}]})),
            ("Fetch.getResponseBody", json!({"requestId":"R"})),
            ("Fetch.takeResponseBodyAsStream", json!({"requestId":"R"})),
            ("Network.getResponseBody", json!({"requestId":"N"})),
            ("Runtime.evaluate", json!({"expression":"document.title"})),
        ] { pause_refused(&mut cdp, &wire, method, params, "S"); }
    }
}

#[test]
fn pause_ownership_checks_destination_headers_on_an_ordinary_page() {
    let (mut cdp, _) = pause_page();
    cdp.protect_origins(&["https://reserved.test"]);
    deliver_pause(&mut cdp, "request", "F");
    assert!(!cdp.document_locked("S"));
    for name in ["Host", "Host ", ":authority", " :authority"] {
        for (value, refused) in [("reserved.test", true), ("example.test", false)] {
            let params = json!({"requestId":"R","headers":[{"name":name,"value":value}]});
            assert_eq!(cdp.client_issued("Fetch.continueRequest", &params, Some("S")).is_err(), refused, "{name:?} {value}");
        }
    }
    deliver_pause(&mut cdp, "response", "F");
    for (value, refused) in [("0;url=https://reserved.test/", true), ("0;url=/next", false)] {
        let params = json!({"requestId":"R","responseCode":200,"responseHeaders":[{"name":"Refresh","value":value}]});
        for method in ["Fetch.continueResponse", "Fetch.fulfillRequest"] {
            assert_eq!(cdp.client_issued(method, &params, Some("S")).is_err(), refused, "{method} {value}");
        }
    }
}

#[test]
fn pause_ownership_seal_between_send_and_reply_returns_only_an_ack() {
    let (mut cdp, _) = pause_page();
    deliver_pause(&mut cdp, "request", "F");
    cdp.ws = Box::new(Pending { inbox:VecDeque::new(), answer: |c| {
        if c["method"] != "Fetch.continueRequest" { return vec![json!({"id":c["id"],"result":{}})]; }
        vec![json!({"method":"Page.frameNavigated","sessionId":"G","params":{"frame":{"id":"F","url":POPUP_ERROR,"loaderId":"L2","securityOrigin":"://","unreachableUrl":POPUP_SEVEN}}}),
            json!({"id":c["id"],"result":{"unexpected":"not an acknowledgement field"}})]
    }});
    assert_eq!(cdp.call("Fetch.continueRequest", json!({"requestId":"R"}), Some("S")), Ok(json!({})));
    assert!(cdp.sealed_session("S"));
}

#[test]
fn pause_ownership_rejected_disable_or_answer_does_not_settle() {
    let (mut cdp, _) = pause_page();
    deliver_pause(&mut cdp, "request", "F");
    cdp.ws = Box::new(Pending { inbox:VecDeque::new(), answer: |c| {
        if c["method"] == "Fetch.disable" || c["params"]["responseCode"] == 0 {
            vec![json!({"id":c["id"],"error":{"message":"backend detail"}})]
        } else { vec![json!({"id":c["id"],"result":{}})] }
    }});
    assert!(cdp.call("Fetch.disable", json!({}), Some("S")).is_err());
    move_pause_frame(&mut cdp, "sealed");
    let error = cdp.call("Fetch.fulfillRequest", json!({"requestId":"R","responseCode":0}), Some("S")).unwrap_err();
    assert!(!error.contains("backend detail"));
    assert_eq!(cdp.call("Fetch.failRequest", json!({"requestId":"R","errorReason":"Failed"}), Some("S")), Ok(json!({})));
}

#[test]
fn pause_ownership_late_notify_ack_cannot_consume_the_response_pause() {
    for state in ["ordinary", "sealed"] {
        let (mut cdp, _) = pause_page();
        deliver_pause(&mut cdp, "request", "F");
        cdp.notify("Fetch.continueRequest", json!({"requestId":"R"}), Some("S")).unwrap();
        let answer = cdp.next_id;
        deliver_pause(&mut cdp, "response", "F");
        move_pause_frame(&mut cdp, state);
        assert_eq!(cdp.document_locked("S"), state == "sealed");
        assert!(cdp.answering.contains_key(&answer));
        assert_eq!(cdp.handed.len(), 1);
        assert!(cdp.pump(Instant::now()).unwrap());
        assert!(!cdp.answering.contains_key(&answer));
        assert_eq!(cdp.handed.len(), 1, "{state}: the request acknowledgement consumed the response delivery");
        assert_eq!(cdp.call("Fetch.continueResponse", json!({"requestId":"R"}), Some("S")), Ok(json!({})));
    }
}

#[test]
fn pause_ownership_later_protected_response_stays_private_after_continue() {
    let (mut cdp, wire) = pause_page();
    deliver_pause(&mut cdp, "request", "F");
    move_pause_frame(&mut cdp, "sealed");
    cdp.call("Fetch.continueRequest", json!({"requestId":"R"}), Some("S")).unwrap();
    cdp.absorb(pause_notice("response", POPUP_SEVEN, "F"));
    let event = json!({"method":"Network.responseReceived","sessionId":"S","params":{"requestId":"N","frameId":"F","type":"Ping","response":{"url":POPUP_SEVEN,"status":200,"headers":{"X-Reply":"reply-value"}}}});
    cdp.absorb(event);
    assert!(cdp.next_paused(None, Duration::ZERO).unwrap().is_none());
    assert!(!cdp.events().iter().any(|e| e["method"] == "Network.responseReceived" && e["params"]["requestId"] == "N"));
    for (method, id) in [("Fetch.continueResponse", "R"), ("Fetch.getResponseBody", "R"), ("Network.getResponseBody", "N")] {
        pause_refused(&mut cdp, &wire, method, json!({"requestId":id}), "S");
    }
}

#[test]
fn pause_ownership_continued_requests_do_not_publish_a_protected_hop() {
    let (mut cdp, wire) = pause_page();
    deliver_pause(&mut cdp, "request", "F");
    move_pause_frame(&mut cdp, "sealed");
    cdp.notify("Fetch.continueRequest", json!({"requestId":"R","url":"https://example.test/redirect"}), Some("S")).unwrap();
    while cdp.pump(Instant::now()).unwrap() {}
    let mut hop = pause_notice("request", POPUP_SEVEN, "F");
    hop["params"]["requestId"] = json!("R2");
    hop["params"]["redirectedRequestId"] = json!("R");
    cdp.absorb(hop);
    assert!(wire.borrow().iter().any(|c| c["method"] == "Fetch.failRequest" && c["params"]["requestId"] == "R2"));
    let mut response = pause_notice("response", POPUP_SEVEN, "F");
    response["params"]["requestId"] = json!("R2");
    cdp.absorb(response);
    assert!(cdp.next_paused(None, Duration::ZERO).unwrap().is_none());
    for (method, id) in [("Fetch.continueResponse", "R2"), ("Fetch.getResponseBody", "R2"), ("Network.getResponseBody", "N")] {
        pause_refused(&mut cdp, &wire, method, json!({"requestId":id}), "S");
    }
}
