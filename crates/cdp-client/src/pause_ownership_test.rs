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
fn pause_handoff_events_and_wait_event_offer_one_receipt_per_stage() {
    for stage in ["request", "response", "auth"] {
        for typed in [false, true] {
            let (mut cdp, wire) = pause_page();
            let from = cdp.events().len();
            let event = pause_notice(stage, PAUSE_URL, "F");
            let method = event["method"].clone();
            cdp.absorb(event);
            if stage != "auth" {
                assert!(cdp.take_notices().is_empty());
                assert_eq!(cdp.events().len(), from);
                pause_refused(&mut cdp, &wire, "Fetch.failRequest", json!({"requestId":"R","errorReason":"Failed"}), "S");
            }
            let notice = cdp.wait_event(from, Duration::from_millis(100), |e| e["method"] == method).unwrap().expect(stage);
            assert_eq!(notice["params"]["requestId"], "R");
            let (answer, params) = match stage {
                "auth" => ("Fetch.continueWithAuth", json!({"requestId":"R","authChallengeResponse":{"response":"Default"}})),
                "response" => ("Fetch.continueResponse", json!({"requestId":"R"})),
                _ => ("Fetch.continueRequest", json!({"requestId":"R"})),
            };
            cdp.notify(answer, params.clone(), Some("S")).unwrap();
            if typed && stage != "auth" {
                assert_eq!(cdp.next_paused(None, Duration::ZERO).unwrap().unwrap().request_id, "R");
            }
            while cdp.pump(Instant::now()).unwrap() {}
            assert_eq!(cdp.events()[from..].iter().filter(|e| e["method"] == method).count(), 1);
            assert!(cdp.next_paused(None, Duration::ZERO).unwrap().is_none());
            pause_refused(&mut cdp, &wire, answer, params, "S");
        }
    }
}

#[test]
fn pause_handoff_a_published_event_keeps_its_owner_when_the_typed_view_expires() {
    let (mut cdp, wire) = pause_page();
    cdp.absorb(pause_notice("request", PAUSE_URL, "F"));
    assert!(cdp.pump(Instant::now()).unwrap());
    assert!(cdp.events().iter().any(|e| e["method"] == "Fetch.requestPaused"));
    move_pause_frame(&mut cdp, "sealed");
    wire.borrow_mut().clear();
    assert!(cdp.next_paused(None, Duration::ZERO).unwrap().is_none());
    let params = json!({"requestId":"R","method":"PUT"});
    assert_eq!(cdp.call("Fetch.continueRequest", params.clone(), Some("S")), Ok(json!({})));
    assert_eq!(wire.borrow().iter().filter(|c| c["method"] == "Fetch.continueRequest").map(|c| &c["params"]).collect::<Vec<_>>(), [&params]);
}

#[test]
fn pause_handoff_interception_and_auth_consumers_share_the_public_event_receipt() {
    use crate::fetch::{Decision, Interception, Pattern};
    let (mut cdp, _) = pause_page();
    let mut client = Interception::on_session(&mut cdp, "T", "S", &[Pattern::request("*")]).unwrap();
    client.absorb(pause_notice("auth", PAUSE_URL, "F"));
    assert_eq!(client.events().last().unwrap()["method"], "Fetch.authRequired");
    client.notify("Fetch.continueWithAuth", json!({"requestId":"R","authChallengeResponse":{"response":"Default"}}), Some("S")).unwrap();
    client.absorb(pause_notice("response", PAUSE_URL, "F"));
    while client.pump(Instant::now()).unwrap() {}
    assert_eq!(client.events().last().unwrap()["method"], "Fetch.requestPaused");
    let paused = client.next(Duration::ZERO).unwrap().unwrap();
    assert!(paused.is_response());
    client.decide(&paused, &Decision::default()).unwrap();
    assert!(client.decide(&paused, &Decision::default()).is_err());
}

#[test]
fn pause_handoff_inline_and_drained_deciders_own_only_the_stage_they_receive() {
    for queued in [false, true] {
        let (mut cdp, _) = pause_page();
        cdp.call("Fetch.enable", json!({"handleAuthRequests":true}), Some("S")).unwrap();
        let mut pause = Some(pause_notice("request", PAUSE_URL, "F"));
        if queued { cdp.absorb(pause.take().unwrap()); }
        let before = cdp.handoff;
        cdp.ws = Box::new(Pending { inbox:VecDeque::new(), answer: |c| {
            if c["method"] == "Fetch.enable" {
                vec![pause_notice("auth", PAUSE_URL, "F"), json!({"id":c["id"],"result":{}})]
            } else { vec![json!({"id":c["id"],"result":{}})] }
        }});
        cdp.set_decider("S", Some(Box::new(|_| crate::fetch::Decision::Continue(crate::fetch::Overrides { url:Some(PAUSE_URL.into()), ..Default::default() }))));
        if let Some(pause) = pause { cdp.absorb(pause); }
        assert_eq!(cdp.handoff - before, 2);
        assert!(cdp.events().iter().any(|e| e["method"] == "Fetch.authRequired"));
        assert_eq!(cdp.call("Fetch.continueWithAuth", json!({"requestId":"R","authChallengeResponse":{"response":"Default"}}), Some("S")), Ok(json!({})));
    }
}

#[test]
fn pause_handoff_a_late_decider_error_reports_a_notice_without_answering_the_next_stage() {
    let (mut cdp, wire) = pause_page();
    cdp.set_decider("S", Some(Box::new(|_| crate::fetch::Decision::default())));
    cdp.absorb(pause_notice("request", PAUSE_URL, "F"));
    let previous = cdp.next_id;
    cdp.absorb(pause_notice("auth", PAUSE_URL, "F"));
    wire.borrow_mut().clear();
    cdp.absorb(json!({"id":previous,"error":{"message":"old decision"}}));
    assert_eq!(cdp.take_fetch_errors().len(), 1);
    assert!(wire.borrow().is_empty());
    assert_eq!(cdp.call("Fetch.continueWithAuth", json!({"requestId":"R","authChallengeResponse":{"response":"Default"}}), Some("S")), Ok(json!({})));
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

fn pause_hold_answers(cdp: &mut Cdp, wire: &PauseWire) {
    let inner = Box::new(Pending { inbox:VecDeque::new(), answer: |c| {
        if matches!(c["method"].as_str(), Some("Fetch.continueRequest" | "Fetch.continueResponse" | "Fetch.continueWithAuth" | "Fetch.fulfillRequest" | "Fetch.failRequest")) { return vec![] }
        vec![json!({"id":c["id"],"result":{}})]
    }});
    cdp.ws = Box::new(PausePeer { inner, wire: wire.clone() });
}

fn pause_sent_answer(wire: &PauseWire, method: &str) -> i64 {
    wire.borrow().iter().rev().find(|c| c["method"] == method).and_then(|c| c["id"].as_i64()).unwrap()
}

fn pause_forwarded(wire: &PauseWire, method: &str) -> usize {
    wire.borrow().iter().filter(|c| c["method"] == method && c["sessionId"] == "S").count()
}

fn pause_second_refused(cdp: &mut Cdp, wire: &PauseWire, method: &str, params: &Value) {
    wire.borrow_mut().clear();
    let notified = cdp.notify(method, params.clone(), Some("S")).expect_err(method);
    assert!(notified.starts_with("slicc: refused:"), "{method}: {notified}");
    let called = cdp.call(method, params.clone(), Some("S")).expect_err(method);
    assert!(called.starts_with("slicc: refused:"), "{method}: {called}");
    assert_eq!(pause_forwarded(wire, method), 0, "{method}: a second answer reached the browser before the first was acknowledged");
}

#[test]
fn pause_ownership_refuses_a_second_answer_until_the_first_is_acknowledged() {
    for (stage, method, params) in [
        ("request", "Fetch.continueRequest", json!({"requestId":"R"})),
        ("request", "Fetch.failRequest", json!({"requestId":"R","errorReason":"Aborted"})),
        ("response", "Fetch.continueResponse", json!({"requestId":"R"})),
        ("response", "Fetch.fulfillRequest", json!({"requestId":"R","responseCode":204})),
        ("auth", "Fetch.continueWithAuth", json!({"requestId":"R","authChallengeResponse":{"response":"Default"}})),
    ] {
        for first in ["notify", "timed-out call"] {
            for ack in ["result", "error"] {
                let (mut cdp, wire) = pause_page();
                deliver_pause(&mut cdp, stage, "F");
                pause_hold_answers(&mut cdp, &wire);
                if first == "notify" {
                    cdp.notify(method, params.clone(), Some("S")).unwrap();
                } else {
                    let error = cdp.call_for(method, params.clone(), Some("S"), Duration::from_millis(50)).unwrap_err();
                    assert!(error.ends_with(" timed out\n"), "{error}");
                }
                let id = pause_sent_answer(&wire, method);
                pause_second_refused(&mut cdp, &wire, method, &params);
                let reply = if ack == "result" { json!({"id":id,"result":{}}) } else { json!({"id":id,"error":{"message":"Invalid InterceptionId."}}) };
                cdp.absorb(reply);
                wire.borrow_mut().clear();
                let again = cdp.notify(method, params.clone(), Some("S"));
                assert_eq!(again.is_ok(), ack == "error", "{stage} {method} {first} {ack}: {again:?}");
                assert_eq!(pause_forwarded(&wire, method), usize::from(ack == "error"), "{stage} {method} {first} {ack}");
            }
        }
    }
}

#[test]
fn pause_ownership_a_stage_delivered_before_the_first_acknowledgement_stays_answerable() {
    for first in ["notify", "timed-out call"] {
        let (mut cdp, wire) = pause_page();
        deliver_pause(&mut cdp, "request", "F");
        pause_hold_answers(&mut cdp, &wire);
        let request = json!({"requestId":"R","interceptResponse":true});
        if first == "notify" {
            cdp.notify("Fetch.continueRequest", request.clone(), Some("S")).unwrap();
        } else {
            assert!(cdp.call_for("Fetch.continueRequest", request.clone(), Some("S"), Duration::from_millis(50)).is_err());
        }
        let continued = pause_sent_answer(&wire, "Fetch.continueRequest");
        pause_second_refused(&mut cdp, &wire, "Fetch.continueRequest", &request);
        deliver_pause(&mut cdp, "response", "F");
        let response = json!({"requestId":"R"});
        cdp.notify("Fetch.continueResponse", response.clone(), Some("S")).unwrap();
        let answered = pause_sent_answer(&wire, "Fetch.continueResponse");
        pause_second_refused(&mut cdp, &wire, "Fetch.continueResponse", &response);
        cdp.absorb(json!({"id":continued,"result":{}}));
        assert_eq!(cdp.handed.len(), 1, "{first}: the request acknowledgement consumed the response delivery");
        pause_second_refused(&mut cdp, &wire, "Fetch.continueResponse", &response);
        cdp.absorb(json!({"id":answered,"error":{"message":"Invalid InterceptionId."}}));
        wire.borrow_mut().clear();
        cdp.notify("Fetch.continueResponse", response.clone(), Some("S")).unwrap();
        assert_eq!(pause_forwarded(&wire, "Fetch.continueResponse"), 1, "{first}");
    }
}

#[test]
fn pause_cleanup_armed_disable_does_not_race_an_answer() {
    for error in [false, true] {
        let (mut cdp, wire) = pause_page();
        cdp.call("Fetch.enable", json!({}), Some("S")).unwrap();
        deliver_pause(&mut cdp, "request", "F");
        pause_hold_answers(&mut cdp, &wire);
        cdp.notify("Fetch.continueRequest", json!({"requestId":"R","url":PAUSE_URL}), Some("S")).unwrap();
        let answer = pause_sent_answer(&wire, "Fetch.continueRequest");
        cdp.call("Fetch.disable", json!({}), Some("S")).unwrap();
        assert_eq!(pause_forwarded(&wire, "Fetch.continueRequest"), 1);
        cdp.absorb(if error { json!({"id":answer,"error":{"message":"rejected"}}) } else { json!({"id":answer,"result":{}}) });
        assert_eq!(pause_forwarded(&wire, "Fetch.continueRequest"), if error {2} else {1});
        pause_second_refused(&mut cdp, &wire, "Fetch.continueRequest", &json!({"requestId":"R"}));
    }
}

#[test]
fn pause_cleanup_block_does_not_answer_a_pending_published_stage() {
    let (mut cdp, wire) = pause_page();
    cdp.absorb(pause_notice("request", PAUSE_URL, "F"));
    assert!(cdp.pump(Instant::now()).unwrap());
    pause_hold_answers(&mut cdp, &wire);
    cdp.notify("Fetch.continueRequest", json!({"requestId":"R"}), Some("S")).unwrap();
    cdp.block("S");
    assert_eq!(pause_forwarded(&wire, "Fetch.continueRequest"), 1);
    assert_eq!(pause_forwarded(&wire, "Fetch.disable"), 1);
}

#[test]
fn pause_cleanup_real_disable_only_retires_pre_send_stages() {
    for published in [false, true] {
        let (mut cdp, wire) = pause_page();
        deliver_pause(&mut cdp, "request", "F");
        pause_hold_answers(&mut cdp, &wire);
        cdp.notify("Fetch.continueRequest", json!({"requestId":"R"}), Some("S")).unwrap();
        let answer = pause_sent_answer(&wire, "Fetch.continueRequest");
        cdp.notify("Fetch.disable", json!({}), Some("S")).unwrap();
        let disable = pause_sent_answer(&wire, "Fetch.disable");
        cdp.absorb(pause_notice("response", PAUSE_URL, "F"));
        if published { cdp.publish_pauses(); }
        cdp.absorb(json!({"id":disable,"sessionId":"S","result":{}}));
        cdp.absorb(json!({"id":answer,"sessionId":"S","result":{}}));
        assert!(cdp.next_paused(Some("S"), Duration::ZERO).unwrap().is_some(), "published={published}");
        cdp.notify("Fetch.continueResponse", json!({"requestId":"R"}), Some("S")).unwrap();
    }
}

#[test]
fn pause_wrong_session_reply_does_not_unlock_the_owner() {
    for error in [false, true] {
        let (mut cdp, wire) = pause_page();
        deliver_pause(&mut cdp, "request", "F");
        pause_hold_answers(&mut cdp, &wire);
        let params = json!({"requestId":"R"});
        cdp.notify("Fetch.continueRequest", params.clone(), Some("S")).unwrap();
        let id = pause_sent_answer(&wire, "Fetch.continueRequest");
        cdp.absorb(if error { json!({"id":id,"sessionId":"OTHER","error":{"message":"rejected"}}) } else { json!({"id":id,"sessionId":"OTHER","result":{}}) });
        pause_second_refused(&mut cdp, &wire, "Fetch.continueRequest", &params);
        cdp.absorb(json!({"id":id,"sessionId":"S","error":{"message":"rejected"}}));
        cdp.notify("Fetch.continueRequest", params, Some("S")).unwrap();
    }
}

#[test]
fn pause_ownership_a_drained_decider_does_not_answer_a_stage_already_answered() {
    for ack in ["result", "error"] {
        let (mut cdp, wire) = pause_page();
        cdp.absorb(pause_notice("request", PAUSE_URL, "F"));
        assert!(cdp.pump(Instant::now()).unwrap());
        pause_hold_answers(&mut cdp, &wire);
        cdp.notify("Fetch.continueRequest", json!({"requestId":"R"}), Some("S")).unwrap();
        let id = pause_sent_answer(&wire, "Fetch.continueRequest");
        wire.borrow_mut().clear();
        cdp.set_decider("S", Some(Box::new(|_| crate::fetch::Decision::default())));
        assert_eq!(pause_forwarded(&wire, "Fetch.continueRequest"), 0, "{ack}: the decider answered a stage the client already answered");
        let reply = if ack == "result" { json!({"id":id,"result":{}}) } else { json!({"id":id,"error":{"message":"Invalid InterceptionId."}}) };
        cdp.absorb(reply);
        assert_eq!(pause_forwarded(&wire, "Fetch.continueRequest"), usize::from(ack == "error"), "{ack}");
        assert!(cdp.paused.is_empty() && cdp.handed.is_empty(), "{ack}");
        pause_second_refused(&mut cdp, &wire, "Fetch.continueRequest", &json!({"requestId":"R"}));
    }
}
