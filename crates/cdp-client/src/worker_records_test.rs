fn worker_record_peer(kind: &str) -> (Cdp, ChildShared) {
    let peer = ChildShared::default();
    let mut cdp = Cdp::from_transport(Box::new(ChildWire(peer.clone())));
    cdp.protect_origins(&[CHILD_PROTECTED]);
    let mut browser = peer.borrow_mut();
    browser.add_page("P", CHILD_ORDINARY);
    browser.add_target("W", kind, "", None);
    for (session, target) in [("Page", "P"), ("A", "W"), ("B", "W")] {
        browser.sessions.insert(
            session.into(),
            ChildSession {
                target: target.into(),
                ..Default::default()
            },
        );
        cdp.targets.insert(target.into(), browser.info(target));
        cdp.session_targets.insert(session.into(), target.into());
        cdp.client_sessions.insert(session.into());
    }
    drop(browser);
    (cdp, peer)
}

fn check_worker_record(source: &str, kind: &str, url: &str, protected: bool) {
    let (mut cdp, peer) = worker_record_peer(kind);
    let url = url.replace("$protected", CHILD_PROTECTED);
    peer.borrow_mut().targets.get_mut("W").unwrap().url = url.clone();
    let info = peer.borrow().info("W");
    let mut sessions = vec!["A", "B"];
    match source {
        "attached" | "nested" | "recording" => {
            if source == "recording" {
                cdp.har_auto_attach("Page").unwrap();
            }
            let parent = (source != "attached").then_some("Page");
            peer.borrow_mut().sessions.insert(
                "C".into(),
                ChildSession {
                    target: "W".into(),
                    parent: parent.map(str::to_string),
                    ..Default::default()
                },
            );
            let mut notice = json!({"method":"Target.attachedToTarget","params":{"sessionId":"C","targetInfo":info,"waitingForDebugger":false}});
            if let Some(parent) = parent {
                notice["sessionId"] = json!(parent);
            }
            cdp.absorb(notice);
            sessions.push("C");
        }
        "created" => {
            cdp.absorb(json!({"method":"Target.targetCreated","params":{"targetInfo":info}}))
        }
        "changed" => {
            cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":info}}))
        }
        "listing" => {
            cdp.raw_call("Target.getTargets", json!({}), None, Duration::from_secs(1))
                .unwrap();
        }
        "detail" => {
            cdp.raw_call(
                "Target.getTargetInfo",
                json!({"targetId":"W"}),
                None,
                Duration::from_secs(1),
            )
            .unwrap();
        }
        "notification" => {
            cdp.notify("Target.getTargets", json!({}), None).unwrap();
            cdp.raw_call(
                "Browser.getVersion",
                json!({}),
                None,
                Duration::from_secs(1),
            )
            .unwrap();
        }
        _ => unreachable!(),
    }
    let case = format!("{source} {kind} {url:?}");
    assert_eq!(cdp.is_protected_target("W"), protected, "{case}");
    for session in sessions {
        assert_eq!(cdp.session_blocked(session), protected, "{case} {session}");
        let browser = peer.borrow();
        assert_eq!(
            browser.sessions.contains_key(session),
            !protected,
            "{case} {session}"
        );
        let detaches = browser
            .wire
            .iter()
            .filter(|call| {
                call["method"] == "Target.detachFromTarget"
                    && call["params"]["sessionId"] == session
            })
            .count();
        assert_eq!(detaches, usize::from(protected), "{case} {session}");
    }
    assert!(!cdp.session_blocked("Page"), "{case}");
    let event = json!({"method":"Log.entryAdded","sessionId":"A","params":{"entry":{"source":"javascript","level":"info","text":"worker ready","timestamp":1}}});
    cdp.absorb(event.clone());
    assert_eq!(cdp.events().contains(&event), !protected, "{case}");
}

#[test]
fn worker_records_set_the_same_state_on_all_sessions() {
    for source in [
        "attached",
        "nested",
        "created",
        "changed",
        "listing",
        "detail",
        "notification",
    ] {
        for kind in ["worker", "service_worker", "shared_worker"] {
            for (url, protected) in [
                ("$protected/w.js", true),
                ("blob:$protected/id", true),
                ("", false),
                ("data:,ready", false),
                ("https://ordinary.test/w.js", false),
            ] {
                check_worker_record(source, kind, url, protected);
            }
        }
    }
    for (url, protected) in [
        ("$protected/w.js", true),
        ("https://ordinary.test/w.js", false),
    ] {
        check_worker_record("recording", "worker", url, protected);
    }
}

#[test]
fn only_matching_target_replies_set_worker_state() {
    let (mut cdp, _) = worker_record_peer("worker");
    let info = json!({"type":"worker","targetId":"W","url":format!("{CHILD_PROTECTED}/w.js")});
    cdp.absorb(json!({"id":20,"result":{"targetInfo":info}}));
    assert!(!cdp.session_blocked("A"));
    for (requested, route, expected) in [
        ("P", None, false),
        ("W", Some("Page"), false),
        ("W", None, true),
    ] {
        let mut reply = json!({"id":cdp.next_id + 1,"result":{"targetInfo":info}});
        if let Some(route) = route {
            reply["sessionId"] = json!(route);
        }
        cdp.ws = Box::new(Pending {
            inbox: [reply.to_string()].into(),
            answer: |_| vec![],
        });
        let _ = cdp.raw_call(
            "Target.getTargetInfo",
            json!({"targetId":requested}),
            None,
            Duration::from_secs(1),
        );
        for session in ["A", "B"] {
            assert_eq!(
                cdp.session_blocked(session),
                expected,
                "{requested} {route:?}"
            );
        }
    }
}
