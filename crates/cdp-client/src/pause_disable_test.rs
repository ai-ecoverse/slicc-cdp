fn queued_at_disable(timed_out_call: bool) -> (Cdp, PauseWire, i64) {
    let (mut cdp, wire) = pause_page();
    cdp.call("Fetch.enable", json!({}), Some("S")).unwrap();
    deliver_pause(&mut cdp, "request", "F");
    cdp.call("Fetch.continueRequest", json!({"requestId":"R","url":PAUSE_URL}), Some("S")).unwrap();
    cdp.absorb(pause_notice("request", PAUSE_URL, "F"));
    cdp.ws = Box::new(PausePeer {
        inner: Box::new(Pending { inbox: VecDeque::new(), answer: |_| vec![] }),
        wire: wire.clone(),
    });
    wire.borrow_mut().clear();
    if timed_out_call {
        let error = cdp.call_for("Fetch.disable", json!({}), Some("S"), Duration::from_millis(50)).unwrap_err();
        assert!(error.ends_with(" timed out\n"), "{error}");
    } else {
        cdp.notify("Fetch.disable", json!({}), Some("S")).unwrap();
    }
    assert_eq!(pause_forwarded(&wire, "Fetch.enable"), 1);
    assert_eq!(pause_forwarded(&wire, "Fetch.disable"), 0);
    let disable = pause_sent_answer(&wire, "Fetch.enable");
    (cdp, wire, disable)
}

#[test]
fn disable_cleanup_follows_the_stage_from_queue_to_either_delivery() {
    for view in ["event", "typed"] {
        for success in [true, false] {
            let (mut cdp, wire, disable) = queued_at_disable(view == "typed");
            if view == "event" {
                assert!(cdp.pump(Instant::now()).unwrap());
                assert_eq!(cdp.events().last().unwrap()["method"], "Fetch.requestPaused");
            } else {
                assert_eq!(cdp.next_paused(Some("S"), Duration::ZERO).unwrap().unwrap().request_id, "R");
            }
            assert_eq!(pause_forwarded(&wire, "Fetch.continueRequest"), 0);
            let reply = if success { json!({"id":disable,"result":{}}) } else { json!({"id":disable,"error":{"message":"rejected"}}) };
            cdp.absorb(reply);
            assert_eq!(pause_forwarded(&wire, "Fetch.continueRequest"), usize::from(success), "{view}: release on successful disable only");
            let answer = cdp.notify("Fetch.continueRequest", json!({"requestId":"R"}), Some("S"));
            assert_eq!(answer.is_ok(), !success, "{view}: the owner can answer only after a rejected disable");
            assert_eq!(pause_forwarded(&wire, "Fetch.continueRequest"), 1);
            if success { assert!(cdp.next_paused(Some("S"), Duration::ZERO).unwrap().is_none()); }
        }
    }
}

#[test]
fn disable_cleanup_waits_for_an_answer_sent_after_handoff() {
    for accepted in [true, false] {
        let (mut cdp, wire, disable) = queued_at_disable(false);
        cdp.next_paused(None, Duration::ZERO).unwrap().unwrap();
        cdp.notify("Fetch.continueRequest", json!({"requestId":"R"}), Some("S")).unwrap();
        let answer = pause_sent_answer(&wire, "Fetch.continueRequest");
        cdp.absorb(json!({"id":disable,"result":{}}));
        assert_eq!(pause_forwarded(&wire, "Fetch.continueRequest"), 1);
        let reply = if accepted { json!({"id":answer,"result":{}}) } else { json!({"id":answer,"error":{"message":"rejected"}}) };
        cdp.absorb(reply);
        assert_eq!(pause_forwarded(&wire, "Fetch.continueRequest"), if accepted {1} else {2});
        pause_second_refused(&mut cdp, &wire, "Fetch.continueRequest", &json!({"requestId":"R"}));
    }
}

#[test]
fn disable_cleanup_leaves_a_later_stage_with_the_same_id_to_its_owner() {
    let (mut cdp, wire, disable) = queued_at_disable(false);
    cdp.absorb(pause_notice("response", PAUSE_URL, "F"));
    assert!(cdp.next_paused(None, Duration::ZERO).unwrap().unwrap().is_response());
    cdp.absorb(json!({"id":disable,"result":{}}));
    assert_eq!(pause_forwarded(&wire, "Fetch.continueRequest"), 0);
    cdp.notify("Fetch.continueResponse", json!({"requestId":"R"}), Some("S")).unwrap();
    assert_eq!(pause_forwarded(&wire, "Fetch.continueResponse"), 1);
}
