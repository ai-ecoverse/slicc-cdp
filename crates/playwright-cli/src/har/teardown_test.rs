fn assert_local_drop(cdp: Cdp, peer: &Rc<RefCell<Peer>>) {
    let before = peer.borrow().methods.len();
    drop(cdp);
    let peer = peer.borrow();
    assert_eq!(peer.methods.len(), before);
    assert_eq!(peer.reads_after_shutdown, 0);
    assert_eq!(peer.shutdowns, 1);
}

#[test]
fn teardown_closes_before_the_completion_and_stopped_event() {
    for mode in ["answered", "expired", "unanswered"] {
        let root = scratch("end");
        let (mut cdp, peer) = capped_client(Vec::new());
        cdp.har_auto_attach("S").unwrap();
        let mut holder = holding(&root.0, &cdp, false);
        let file = completion(&holder.files, &holder.id);
        peer.borrow_mut().publication = Some(file.clone());
        let before = peer.borrow().methods.len();
        let deadline = match mode {
            "expired" => Instant::now(),
            "unanswered" => {
                for method in [
                    "Target.setAutoAttach",
                    "Target.detachFromTarget",
                    "Fetch.disable",
                ] {
                    peer.borrow_mut().answers.push((method.into(), Vec::new()));
                }
                Instant::now() + Duration::from_millis(15)
            }
            _ => Instant::now() + Duration::from_secs(30),
        };
        holder
            .end_until(&mut cdp, Ok("stop".into()), deadline, |event| {
                peer.borrow_mut().events.push("stopped");
                assert_eq!(read(&file), Some(event.clone()));
                assert_eq!(
                    event["teardown"].as_str(),
                    (mode != "answered").then_some("forced")
                );
                assert_eq!(event["reason"], "stop");
                assert_eq!(event["entries"], 0);
                Ok(())
            })
            .unwrap();
        assert_eq!(peer.borrow().events, ["shutdown", "stopped"]);
        let sent = peer.borrow().methods[before..].to_vec();
        if mode == "expired" {
            assert!(sent.is_empty(), "{sent:?}");
        } else if mode == "unanswered" {
            assert!(
                sent.is_empty() || sent == ["Target.setAutoAttach"],
                "{sent:?}"
            );
        } else {
            assert_eq!(
                sent,
                [
                    "Target.setAutoAttach",
                    "Target.detachFromTarget",
                    "Fetch.disable",
                    "Target.detachFromTarget"
                ]
            );
        }
        peer.borrow_mut().out.extend(oversized());
        assert_eq!(
            cdp.pump(Instant::now()),
            Err(crate::net::TEARDOWN_CLOSED.into())
        );
        assert!(cdp.receive_limit().is_none());
        assert_eq!(peer.borrow().out.len(), oversized().len());
        assert_local_drop(cdp, &peer);
    }
}

#[test]
fn teardown_watch_transport_errors_remain_errors_in_the_completion() {
    for (frame, error) in [
        (vec![0x88, 2, 3, 232], "websocket closed 1000"),
        (vec![], "websocket connection closed"),
        (
            vec![0x82, 0],
            "websocket closed: the browser sent a WebSocket frame this connection does not accept",
        ),
    ] {
        let root = scratch("transport-error");
        let (mut cdp, peer) = capped_client(Vec::new());
        let mut holder = holding(&root.0, &cdp, false);
        peer.borrow_mut().eof = frame.is_empty();
        peer.borrow_mut().out.extend(frame);
        let mut input: crate::holder_input::Input = Box::new(|| Err(mpsc::TryRecvError::Empty));
        let observed = holder.watch(&mut cdp, &Session::default(), "", &mut input);
        assert_eq!(observed, Err(format!("{error}\n")));
        let ended = holder.end_until(&mut cdp, observed, teardown_deadline(), |_| Ok(()));
        assert_eq!(ended, Err(format!("{error}\n")));
        let stopped = read(&completion(&holder.files, &holder.id)).unwrap();
        assert_eq!(stopped["reason"], "error");
        assert_eq!(stopped["error"], error);
        assert_eq!(acknowledged(&stopped).code, 1);
    }
}

#[test]
fn teardown_buffered_finishes_reach_disk_and_a_cap_in_catch_up_wins() {
    let root = scratch("buffered");
    let (mut cdp, peer) = capped_client(Vec::new());
    let mut holder = holding(&root.0, &cdp, false);
    cdp.limit_requests(2);
    queue(&peer, &exchange("FINISHED"));
    queue(&peer, &exchange("CAP")[..1]);
    assert!(!cdp.request_limit_reached());
    holder
        .end_until(
            &mut cdp,
            Ok("stop".into()),
            teardown_deadline(),
            |stopped| {
                assert_eq!(stopped["reason"], "limit");
                assert_eq!(stopped["entries"], 1);
                assert!(stopped.get("teardown").is_none());
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(
        read(&holder.path).unwrap()["log"]["entries"][0]["request"]["url"],
        "https://example.test/api/FINISHED"
    );
}

#[test]
fn teardown_expiry_marks_only_otherwise_eligible_entries() {
    for mode in [
        "eligible",
        "paused",
        "no-session",
        "non-ordinary",
        "omit",
        "verified-mismatch",
    ] {
        let root = scratch("eligible");
        let (mut cdp, peer) = capped_client(Vec::new());
        let mut holder = holding(&root.0, &cdp, mode != "omit");
        queue(&peer, &exchange("BODY")[..2]);
        drain(&mut cdp);
        holder.absorb(&mut cdp).unwrap();
        let mut pending = holder.pending.remove("BODY").unwrap();
        holder.paused = mode == "paused";
        if mode == "no-session" {
            holder.session = None;
        }
        let id = if mode == "non-ordinary" {
            "UNKNOWN"
        } else {
            "BODY"
        };
        assert_eq!(cdp.ordinary_response_body("S", id), mode != "non-ordinary");
        if mode == "verified-mismatch" {
            pending.loader = "OLD".into();
        } else {
            cdp.begin_teardown(Instant::now());
        }
        holder.admit(&mut cdp, id, pending, true).unwrap();
        let [entry] = holder.entries.as_slice() else {
            panic!("{mode}")
        };
        assert_eq!(
            entry.get("_embed"),
            (mode == "eligible").then_some(&json!("withheld")),
            "{mode}"
        );
        assert!(entry["response"]["content"].get("text").is_none());
        assert!(entry["request"].get("postData").is_none());
    }
}

#[test]
fn teardown_destruction_during_protected_detach_precedes_retry_and_refuses_a_new_dial() {
    let root = scratch("destruction");
    let (listener, endpoint) = listener();
    let (mut cdp, peer) = capped_client(vec![("Target.detachFromTarget", Vec::new())]);
    cdp.protect_origins(&["https://private.example.test"]);
    queue(
        &peer,
        &[
            json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","loaderId":"L2","url":"https://private.example.test/","securityOrigin":"https://private.example.test"}}}),
        ],
    );
    drain(&mut cdp);
    assert!(cdp.content_blocked("S") || cdp.is_protected_target("fixture-page"));
    let mut holder = holding(&root.0, &cdp, false);
    queue(
        &peer,
        &[
            json!({"method":"Target.targetDestroyed","params":{"targetId":"fixture-page"}}),
            json!({"id":0,"result":{}}),
        ],
    );
    assert!(!cdp.teardown_started());
    let mut input: crate::holder_input::Input = Box::new(|| Err(mpsc::TryRecvError::Empty));
    let observed = holder.watch(&mut cdp, &Session::default(), &endpoint, &mut input);
    assert_eq!(observed, Ok("closed".into()));
    assert!(holder.session.is_none() && !cdp.teardown_started());
    undialed(&listener);
    cdp.begin_teardown(teardown_deadline());
    assert_eq!(
        holder.reattach(&mut cdp, &Session::default(), &endpoint),
        Err(crate::net::TEARDOWN_CLOSED.into())
    );
    undialed(&listener);
    holder
        .end_until(&mut cdp, observed, teardown_deadline(), |stopped| {
            assert_eq!(stopped["reason"], "closed");
            assert!(stopped.get("teardown").is_none());
            Ok(())
        })
        .unwrap();
}

#[test]
fn teardown_starts_in_conclude_after_a_nested_read_observes_the_cap_or_target_destruction() {
    for reason in ["limit", "closed"] {
        let root = scratch(reason);
        let (mut cdp, peer) = capped_client(Vec::new());
        let mut holder = holding(&root.0, &cdp, false);
        cdp.limit_requests(1);
        let event = if reason == "closed" {
            json!({"method":"Target.targetDestroyed","params":{"targetId":holder.target}})
        } else {
            exchange("CAP").remove(0)
        };
        let mut reply = served(&event);
        reply.extend(served(&json!({"id":0,"result":{}})));
        peer.borrow_mut()
            .answers
            .push(("Target.setAutoAttach".into(), reply));
        cdp.har_auto_attach("S").unwrap();
        assert_eq!(cdp.request_limit_reached(), reason == "limit");
        assert!(cdp
            .events()
            .iter()
            .any(|item| item["method"] == event["method"]));
        assert!(!cdp.teardown_started());
        let mut input: crate::holder_input::Input =
            Box::new(|| panic!("missed the terminal event"));
        let observed = holder.watch(&mut cdp, &Session::default(), "", &mut input);
        assert_eq!(observed, Ok(reason.to_string()));
        assert!(!cdp.teardown_started());
        let deadline = teardown_deadline();
        holder
            .end_until(&mut cdp, observed, deadline, |stopped| {
                assert_eq!(stopped["reason"], reason);
                assert!(stopped.get("teardown").is_none());
                assert!(stopped.get("error").is_none());
                Ok(())
            })
            .unwrap();
        assert!(cdp.teardown_started());
        assert_eq!(
            cdp.begin_teardown(deadline + Duration::from_secs(30)),
            deadline
        );
    }
}

#[test]
fn teardown_answered_stdin_has_no_forced_field() {
    let root = scratch("stdin");
    let (mut cdp, _) = capped_client(Vec::new());
    let mut holder = holding(&root.0, &cdp, false);
    let mut input: crate::holder_input::Input = Box::new(|| Err(mpsc::TryRecvError::Disconnected));
    let observed = holder.watch(&mut cdp, &Session::default(), "", &mut input);
    holder
        .end_until(&mut cdp, observed, teardown_deadline(), |stopped| {
            assert_eq!(stopped["reason"], "stdin");
            assert!(stopped.get("teardown").is_none());
            Ok(())
        })
        .unwrap();
    assert!(!completion(&holder.files, &holder.id).exists());
}

#[test]
fn teardown_records_the_control_verbs_parameters_and_sessions() {
    for refuse in [false, true] {
        let (mut cdp, peer) = capped_client(Vec::new());
        cdp.har_auto_attach("S").unwrap();
        let start = peer.borrow().commands.len();
        if refuse {
            peer.borrow_mut().answers.push((
                "Target.setAutoAttach".into(),
                served(&json!({"id":0,"error":{"message":"refused"}})),
            ));
        }
        let deadline = teardown_deadline();
        cdp.har_stop_until("S", deadline);
        assert_eq!(
            peer.borrow().commands.len() - start,
            if refuse { 2 } else { 1 }
        );
        cdp::detach_until(&mut cdp, "S", deadline);
        assert_eq!(peer.borrow().commands.len() - start, 2);
        cdp.retire_private_sessions(deadline);
        let detach = |session: &str| json!({"method":"Target.detachFromTarget","params":{"sessionId":session}});
        let mut expected = vec![
            json!({"sessionId":"S","method":"Target.setAutoAttach","params":{"autoAttach":false,"waitForDebuggerOnStart":false,"flatten":true}}),
        ];
        expected.extend([
            detach("S"),
            json!({"sessionId":"fixture-guard","method":"Fetch.disable","params":{}}),
            detach("fixture-guard"),
        ]);
        let mut commands = peer.borrow().commands[start..].to_vec();
        for call in &mut commands {
            call.as_object_mut().unwrap().remove("id");
        }
        assert_eq!(commands, expected);
    }
}

#[test]
fn teardown_navigation_neither_pauses_nor_resumes_and_only_checkpoints_before_expiry() {
    const NAME: &str = "har::tests::teardown_navigation_neither_pauses_nor_resumes_and_only_checkpoints_before_expiry";
    if std::env::var_os(RECEIVE_CHILD).is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
            .env(RECEIVE_CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8(child.stdout).unwrap();
        assert!(
            child.status.success(),
            "{stdout} {}",
            String::from_utf8_lossy(&child.stderr)
        );
        let events: Vec<String> = stdout
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line.get(line.find('{')?..)?).ok())
            .filter_map(|v| v["event"].as_str().map(str::to_string))
            .collect();
        assert_eq!(
            events,
            ["stopped", "checkpoint", "stopped", "checkpoint", "stopped"]
        );
        return;
    }
    for mode in ["expired", "pause", "resume"] {
        let root = scratch("navigation");
        let (mut cdp, peer) = capped_client(Vec::new());
        let mut holder = holding(&root.0, &cdp, false);
        holder.paused = mode == "resume";
        queue(
            &peer,
            &[
                json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","loaderId":"L","url":"https://example.test/","securityOrigin":"https://example.test"}}}),
            ],
        );
        drain(&mut cdp);
        if mode == "pause" {
            peer.borrow_mut().answers.push((
                "Page.getFrameTree".into(),
                served(&json!({"id":0,"result":{}})),
            ));
        }
        let deadline = if mode == "expired" {
            Instant::now()
        } else {
            Instant::now() + Duration::from_secs(30)
        };
        holder
            .end_until(&mut cdp, Ok("stop".into()), deadline, emit)
            .unwrap();
        assert_eq!(holder.paused, mode != "resume");
        assert!(read(&holder.path).is_some());
    }
}

#[test]
fn teardown_calls_stop_at_the_first_deadline() {
    for method in [
        "Target.setAutoAttach",
        "Target.detachFromTarget",
        "Fetch.disable",
    ] {
        let (mut cdp, peer) = capped_client(Vec::new());
        if method == "Target.setAutoAttach" {
            cdp.har_auto_attach("S").unwrap();
        }
        peer.borrow_mut().answers.push((method.into(), Vec::new()));
        let start = Instant::now();
        let end = start + Duration::from_millis(8);
        let before = peer.borrow().methods.len();
        match method {
            "Target.setAutoAttach" => cdp.har_stop_until("S", end),
            "Target.detachFromTarget" => cdp::detach_until(&mut cdp, "S", end),
            _ => cdp.retire_private_sessions(end),
        }
        assert!(Instant::now() >= end);
        let later = Instant::now() + Duration::from_secs(1);
        assert_eq!(cdp.begin_teardown(later), end);
        cdp.har_stop_until("S", later);
        cdp::detach_until(&mut cdp, "S", later);
        cdp.retire_private_sessions(later);
        assert!(start.elapsed() < Duration::from_secs(30));
        let sent = peer.borrow().methods[before..].to_vec();
        assert!(sent.is_empty() || sent == [method], "{sent:?}");
        assert_local_drop(cdp, &peer);
    }
}

#[test]
fn teardown_status_is_exact_and_requires_local_disposal() {
    let status = crate::net::TEARDOWN_CLOSED;
    let reply = served(&json!({"id":0,"error":{"message": status.trim_end()}}));
    let (mut cdp, _) = capped_client(vec![("Page.navigate", reply)]);
    let peer_error = cdp
        .call(
            "Page.navigate",
            json!({"url":"https://example.test/"}),
            Some("S"),
        )
        .unwrap_err();
    assert!(!cdp.closed_by_teardown(status));
    cdp.force_close();
    assert!(cdp.closed_by_teardown(status));
    assert!(peer_error.contains(status));
    assert!(!cdp.closed_by_teardown(&peer_error));
    assert!(!cdp.closed_by_teardown(&format!("copy: {status}")));
}

#[test]
fn teardown_retirement_selects_receive_limit_before_publication() {
    let Some((event, stderr)) = in_child(
        "teardown_retirement_selects_receive_limit_before_publication",
        || {
            let root = scratch("retirement");
            let (mut cdp, peer) = capped_client(vec![("Fetch.disable", oversized())]);
            let mut holder = holding(&root.0, &cdp, false);
            let mut stopped = None;
            holder
                .end_until(&mut cdp, Ok("stop".into()), teardown_deadline(), |event| {
                    assert_eq!(peer.borrow().shutdowns, 1);
                    stopped = Some(event);
                    Ok(())
                })
                .unwrap();
            assert_local_drop(cdp, &peer);
            stopped.unwrap()
        },
    ) else {
        return;
    };
    assert_eq!(stderr, size_warning());
    assert_eq!(event["reason"], "receive-limit");
    assert!(event.get("teardown").is_none());
    assert!(event.get("error").is_none());
}

#[test]
fn teardown_catch_up_withholds_both_bodies_at_expiry() {
    let root = scratch("body-deadline");
    let (mut cdp, peer) = capped_client(vec![("Network.getResponseBody", Vec::new())]);
    let mut holder = holding(&root.0, &cdp, true);
    let mut events = exchange("LAST");
    events[0]["params"]["request"]["postData"] = json!("posted");
    queue(&peer, &events);
    drain(&mut cdp);
    let start = Instant::now();
    holder
        .end_until(
            &mut cdp,
            Ok("stop".into()),
            start + Duration::from_millis(15),
            |event| {
                assert_eq!(event["entries"], 1);
                assert_eq!(event["teardown"], "forced");
                assert!(event.get("error").is_none());
                Ok(())
            },
        )
        .unwrap();
    assert!(start.elapsed() < Duration::from_secs(30));
    assert!(peer.borrow().body_timeout <= Duration::from_millis(15));
    let archive = read(&holder.path).unwrap();
    let entry = &archive["log"]["entries"][0];
    assert_eq!(entry["_embed"], "withheld");
    assert_eq!(entry["response"]["status"], 200);
    assert!(entry["response"]["content"].get("text").is_none());
    assert!(entry["request"].get("postData").is_none());
}

#[test]
fn teardown_drop_after_refusal_checkpoint_failure_and_setup_latch_is_local() {
    for path in ["refused", "checkpoint", "latch"] {
        let root = scratch(path);
        let (mut cdp, peer) = capped_client(Vec::new());
        match path {
            "checkpoint" => {
                let mut holder = holding(&root.0, &cdp, false);
                holder.path = root.0.clone();
                let message = holder.start(&cdp).err().unwrap();
                assert_eq!(
                    setup::refused(&mut cdp, Some("S"), Some(&holder), message.into(), |_| {}).code,
                    1
                );
                assert!(!holder.announced);
            }
            "latch" => {
                peer.borrow_mut().out.extend(oversized());
                assert_eq!(
                    cdp.pump(Instant::now()),
                    Err(crate::net::RECEIVE_LIMITED.into())
                );
                assert_eq!(
                    setup::refused(
                        &mut cdp,
                        Some("S"),
                        None,
                        String::from("setup failed").into(),
                        |_| {}
                    )
                    .stderr,
                    crate::net::RECEIVE_LIMITED
                );
            }
            _ => assert_eq!(
                setup::refused(
                    &mut cdp,
                    None,
                    None,
                    String::from("setup failed").into(),
                    |_| {}
                )
                .stderr,
                "setup failed\n"
            ),
        }
        assert_eq!(peer.borrow().shutdowns, 1);
        assert_local_drop(cdp, &peer);
    }
}

#[test]
fn teardown_unwinding_an_armed_recording_only_closes_the_transport() {
    let (mut cdp, peer) = capped_client(Vec::new());
    let before = peer.borrow().methods.len();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        setup::refused(
            &mut cdp,
            None,
            None,
            String::from("setup failed").into(),
            |_| panic!("holder interrupted"),
        );
    }));
    assert!(result.is_err());
    assert_eq!(peer.borrow().methods.len(), before);
    assert_eq!(peer.borrow().shutdowns, 1);
}

fn assert_watch_before_stop(
    mut holder: Holder,
    mut cdp: Cdp,
    mut input: crate::holder_input::Input,
    reason: &str,
) {
    fs::write(&holder.files.stop, &holder.id).unwrap();
    let observed = holder.watch(&mut cdp, &Session::default(), "", &mut input);
    assert_eq!(observed.as_deref(), Ok(reason));
    holder
        .end_until(&mut cdp, observed, teardown_deadline(), |stopped| {
            assert_eq!(stopped["reason"], reason);
            Ok(())
        })
        .unwrap();
}

#[test]
fn watch_absorbs_target_destruction_before_a_pending_stop() {
    let root = scratch("closed-before-stop");
    let (mut cdp, peer) = capped_client(Vec::new());
    let mut holder = holding(&root.0, &cdp, false);
    drop(holder.start(&cdp).unwrap());
    queue(
        &peer,
        &[json!({"method":"Target.targetDestroyed","params":{"targetId":holder.target}})],
    );
    drain(&mut cdp);
    assert_watch_before_stop(
        holder,
        cdp,
        Box::new(|| Err(mpsc::TryRecvError::Empty)),
        "closed",
    );
}

#[test]
fn watch_handles_stdin_eof_before_a_pending_stop() {
    let root = scratch("stdin-before-stop");
    let (cdp, _) = capped_client(Vec::new());
    let mut holder = holding(&root.0, &cdp, false);
    drop(holder.start(&cdp).unwrap());
    assert_watch_before_stop(
        holder,
        cdp,
        Box::new(|| Err(mpsc::TryRecvError::Disconnected)),
        "stdin",
    );
}
