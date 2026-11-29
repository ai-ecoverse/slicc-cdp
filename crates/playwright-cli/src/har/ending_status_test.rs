fn assert_recording_ending(name: &str, reason: &str, warning: &str) {
    let Some((stopped, stderr)) = in_child(name, || {
        let root = scratch(reason);
        let (mut cdp, peer) = capped_client(Vec::new());
        cdp.har_auto_attach("S").unwrap();
        let mut holder = holding(&root.0, &cdp, false);
        let file = completion(&holder.files, &holder.id);
        let mut input: crate::holder_input::Input = Box::new(|| Err(mpsc::TryRecvError::Empty));
        match reason {
            "stop" => fs::write(&holder.files.stop, &holder.id).unwrap(),
            "stdin" => input = Box::new(|| Err(mpsc::TryRecvError::Disconnected)),
            "limit" => {
                cdp.limit_requests(1);
                queue(&peer, &exchange("CAP")[..1]);
                cdp.pump(Instant::now()).unwrap();
            }
            "closed" => {
                queue(
                    &peer,
                    &[
                        json!({"method":"Target.targetDestroyed","params":{"targetId":holder.target}}),
                    ],
                );
                cdp.pump(Instant::now()).unwrap();
            }
            "receive-limit" => peer.borrow_mut().out.extend(oversized()),
            _ => unreachable!(),
        }
        let observed = holder.watch(&mut cdp, &Session::default(), "", &mut input);
        let mut expected = json!({"event":"stopped","recordingId":"rec-1","tab":"fixture-page","path":holder.path,"entries":0,"reason":reason,"state":"stopped"});
        if reason != "receive-limit" {
            assert_eq!(observed.as_deref(), Ok(reason));
            peer.borrow_mut()
                .answers
                .push(("Target.setAutoAttach".into(), Vec::new()));
            cdp.set_waiter(Some(Box::new(|cdp| {
                cdp.begin_teardown(Instant::now());
            })));
            cdp.har_stop("S");
            cdp.set_waiter(None);
            assert!(peer.borrow().answers.is_empty());
            assert!(cdp.closed_by_teardown(crate::net::TEARDOWN_CLOSED));
            expected["teardown"] = json!("forced");
        }
        let mut published = None;
        holder
            .end_until(&mut cdp, observed, teardown_deadline(), |event| {
                assert_eq!(event, expected);
                assert_eq!(read(&file), (reason != "stdin").then_some(event.clone()));
                assert_eq!(acknowledged(&event).code, 0);
                assert!(acknowledged(&event).stderr.is_empty());
                published = Some(event);
                Ok(())
            })
            .unwrap();
        assert!(cdp.take_notices().is_empty());
        published.unwrap()
    }) else {
        return;
    };
    assert_eq!(stopped["reason"], reason);
    assert_eq!(stderr, warning);
}

#[test]
fn recording_ending_stop() {
    assert_recording_ending("recording_ending_stop", "stop", "");
}

#[test]
fn recording_ending_stdin() {
    assert_recording_ending("recording_ending_stdin", "stdin", "");
}

#[test]
fn recording_ending_limit() {
    assert_recording_ending("recording_ending_limit", "limit", &limit_warning());
}

#[test]
fn recording_ending_closed() {
    assert_recording_ending("recording_ending_closed", "closed", "");
}

#[test]
fn recording_ending_reported_teardown_is_closed_not_a_capture_error() {
    let root = scratch("reported");
    let (mut cdp, _) = capped_client(Vec::new());
    let mut holder = holding(&root.0, &cdp, false);
    cdp.begin_teardown(Instant::now());
    let observed = cdp.pump(Instant::now()).map(|_| unreachable!());
    assert_eq!(observed.as_ref().unwrap_err(), crate::net::TEARDOWN_CLOSED);
    holder
        .end_until(&mut cdp, observed, teardown_deadline(), |event| {
            assert_eq!(event["reason"], "closed");
            assert_eq!(event["teardown"], "forced");
            assert!(event.get("error").is_none());
            Ok(())
        })
        .unwrap();
}

#[test]
fn recording_ending_receive_limit() {
    assert_recording_ending(
        "recording_ending_receive_limit",
        "receive-limit",
        &size_warning(),
    );
}
