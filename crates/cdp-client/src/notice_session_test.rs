struct NoticeWire<F> {
    reply: F,
    inbox: VecDeque<String>,
    waits: Rc<RefCell<Vec<Duration>>>,
}

impl<F: FnMut(&Value) -> Vec<Value>> Transport for NoticeWire<F> {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call = serde_json::from_str(text).unwrap();
        self.inbox.extend((self.reply)(&call).into_iter().map(|v| v.to_string()));
        Ok(())
    }

    fn recv_text(&mut self, deadline: Instant) -> Result<Option<String>, String> {
        if let Some(message) = self.inbox.pop_front() { return Ok(Some(message)); }
        let wait = deadline.saturating_duration_since(Instant::now());
        self.waits.borrow_mut().push(wait);
        std::thread::sleep(wait);
        Ok(None)
    }
}

fn notice_wire(reply: impl FnMut(&Value) -> Vec<Value> + 'static) -> (Cdp, Rc<RefCell<Vec<Duration>>>) {
    let waits = Rc::new(RefCell::new(Vec::new()));
    let cdp = Cdp::from_transport(Box::new(NoticeWire { reply, inbox: VecDeque::new(), waits: waits.clone() }));
    (cdp, waits)
}

fn check_release_during_read(detail: bool) {
    let info = json!({"type":"page","targetId":"X","url":"about:blank","attached":true});
    let blank = info.clone();
    let detaches = Rc::new(RefCell::new(Vec::new()));
    let log = detaches.clone();
    let mut reads = 0;
    let (mut cdp, waits) = notice_wire(move |call| {
        let mut events = Vec::new();
        let result = match call["method"].as_str().unwrap() {
            "Target.attachToTarget" => json!({"sessionId":"private-X"}),
            "Target.getTargetInfo" => json!({"targetInfo":blank}),
            "Page.getFrameTree" => {
                reads += 1;
                if reads == 2 {
                    let mut changed = blank.clone();
                    changed["url"] = json!("https://ordinary.test/new");
                    events.push(round2_notice("Target.targetInfoChanged", &changed));
                }
                json!({"frameTree":{"frame":{"id":"X","url":"about:blank","securityOrigin":"null","loaderId":"L"}}})
            }
            "Target.detachFromTarget" => { log.borrow_mut().push(call["params"]["sessionId"].clone()); json!({}) }
            method => panic!("unexpected {method}"),
        };
        events.push(json!({"id":call["id"],"result":result}));
        events
    });
    cdp.absorb(round2_notice("Target.targetCreated", &info));
    assert_eq!(cdp.notice_sessions["X"], "private-X");
    if detail {
        cdp.call("Target.getTargetInfo", json!({"targetId":"X"}), None).unwrap();
    } else {
        cdp.absorb(round2_notice("Target.targetInfoChanged", &info));
    }
    assert!(cdp.notice_sessions.is_empty());
    assert_eq!(detaches.borrow().as_slice(), &[json!("private-X")]);
    assert!(waits.borrow().is_empty(), "waited for an unsent detach: {:?}", waits.borrow());
    if !cdp.detaching.is_empty() { assert!(cdp.pump(Instant::now()).unwrap()); }
}

#[test]
fn round5_navigation_releases_a_notice_read_without_waiting_twice() {
    check_release_during_read(false);
}

#[test]
fn round5_navigation_releases_a_detail_read_without_waiting_twice() {
    check_release_during_read(true);
}

#[test]
fn round5_unanswered_notice_refresh_preserves_root_and_opener_evidence() {
    for evidence in ["root", "opener"] {
        let mut info = json!({"type":"page","targetId":"X","url":"about:blank#x","attached":false,"title":"private title"});
        if evidence == "opener" { info["openerId"] = json!("UI"); }
        let mut reads = 0;
        let (mut cdp, waits) = notice_wire(move |call| {
            let result = match call["method"].as_str().unwrap() {
                "Target.attachToTarget" => json!({"sessionId":format!("private-{}",call["id"])}),
                "Target.getTargetInfo" => json!({"targetInfo":{"targetId":"UI","type":"browser_ui"}}),
                "Page.getFrameTree" => {
                    reads += 1;
                    if reads == 2 { return vec![]; }
                    let frame = match evidence {
                        "root" => json!({"id":"X","url":"about:blank","securityOrigin":"https://vault.sliccy.ai"}),
                        _ => json!({"id":"X","url":"about:blank","securityOrigin":"null"}),
                    };
                    json!({"frameTree":{"frame":frame}})
                }
                "Target.detachFromTarget" => json!({}),
                method => panic!("unexpected {method}"),
            };
            vec![json!({"id":call["id"],"result":result})]
        });
        let mut first_session = None;
        for method in ["Target.targetCreated", "Target.targetInfoChanged"] {
            cdp.absorb(round2_notice(method, &info));
            let kept = &cdp.notice_sessions["X"];
            assert_eq!(first_session.get_or_insert_with(|| kept.clone()), kept);
            assert!(cdp.info_protected(&info), "{evidence}");
            assert_eq!(cdp.events().last().unwrap()["params"]["targetInfo"], super::shield::redacted(&info), "{evidence}");
        }
        assert_eq!(waits.borrow().len(), 1, "{evidence}");
        assert!(waits.borrow()[0] <= Duration::from_secs(1), "{evidence}: {:?}", waits.borrow());
        assert!(cdp.notice_sessions.contains_key("X"));
    }
}

#[test]
fn round5_inheriting_notice_does_not_override_a_committed_error_document() {
    let (mut cdp, _, sent) = logging_browser(vec![]);
    cdp.session_targets.insert("S".into(), "X".into());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"X","loaderId":"E","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":"https://seven.sliccy.ai/failed"}}}));
    let info = json!({"type":"page","targetId":"X","url":"about:blank?x","attached":false,"title":"private title"});
    cdp.absorb(round2_notice("Target.targetInfoChanged", &info));
    assert!(!cdp.info_protected(&info));
    assert!(cdp.content_blocked("S"));
    assert_eq!(cdp.events().last().unwrap()["params"]["targetInfo"]["url"], "https://seven.sliccy.ai");
    assert!(!sent.borrow().iter().any(|call| call["method"] == "Target.attachToTarget"));
}

fn check_browser_detach_during_refresh(prior_positive: bool) {
    let info = json!({"type":"iframe","targetId":"X","parentFrameId":"TOP","url":"about:blank","attached":true});
    let public = json!({"method":"Target.detachedFromTarget","params":{"sessionId":"PUBLIC"}});
    let public_event = public.clone();
    let calls = Rc::new(RefCell::new(Vec::new()));
    let log = calls.clone();
    let mut attaches = 0;
    let mut reads = 0;
    let (mut cdp, waits) = notice_wire(move |call| {
        log.borrow_mut().push(call.clone());
        let result = match call["method"].as_str().unwrap() {
            "Target.attachToTarget" => { attaches += 1; json!({"sessionId":format!("private-{attaches}")}) }
            "Page.getFrameTree" => {
                reads += 1;
                if reads == 2 {
                    return vec![public_event.clone(), json!({"method":"Target.detachedFromTarget","params":{"sessionId":call["sessionId"]}})];
                }
                let origin = if prior_positive || call["sessionId"] == "private-2" { "https://vault.sliccy.ai" } else { "https://ordinary.test" };
                json!({"frameTree":{"frame":{"id":"X","parentId":"TOP","url":"about:blank","securityOrigin":origin}}})
            }
            "Target.detachFromTarget" => json!({}),
            method => panic!("unexpected {method}"),
        };
        vec![json!({"id":call["id"],"result":result})]
    });
    cdp.client_sessions.insert("PUBLIC".into());
    cdp.session_targets.insert("PUBLIC".into(), "OTHER".into());
    cdp.absorb(round2_notice("Target.targetCreated", &info));
    assert_eq!(cdp.notice_sessions["X"], "private-1");
    assert_eq!(cdp.info_protected(&info), prior_positive);
    cdp.absorb(round2_notice("Target.targetInfoChanged", &info));
    assert!(cdp.info_protected(&info));
    assert_eq!(cdp.events().iter().filter(|e| e["method"] == "Target.detachedFromTarget").collect::<Vec<_>>(), [&public]);
    assert!(!cdp.notice_sessions.contains_key("X"), "browser-detached channel is still retained");
    assert!(cdp.blocked.contains("private-1"));
    let published = cdp.events().len();
    cdp.absorb(round2_notice("Target.targetInfoChanged", &info));
    assert_eq!(cdp.notice_sessions["X"], "private-2");
    assert!(cdp.info_protected(&info));
    assert_eq!(cdp.events().len(), published);
    drop(cdp);
    let calls = calls.borrow();
    assert_eq!(calls.iter().filter(|c| c["method"] == "Page.getFrameTree").map(|c| c["sessionId"].as_str().unwrap()).collect::<Vec<_>>(), ["private-1", "private-1", "private-2"]);
    assert_eq!(calls.iter().filter(|c| c["method"] == "Target.detachFromTarget").map(|c| c["params"]["sessionId"].as_str().unwrap()).collect::<Vec<_>>(), ["private-2"]);
    assert!(waits.borrow().is_empty());
}

#[test]
fn round6_browser_detach_reopens_the_notice_channel_on_next_refresh() {
    check_browser_detach_during_refresh(false);
}

#[test]
fn round6_browser_detach_retires_the_channel_not_the_positive() {
    check_browser_detach_during_refresh(true);
}

#[test]
fn round6_session_only_detach_follows_its_queued_public_attach_during_create() {
    let info = json!({"type":"page","targetId":"X","url":"about:blank","attached":true});
    let (mut cdp, _, _) = logging_browser(vec![info.clone()]);
    cdp.creating_blank = true;
    let create = round2_notice("Target.targetCreated", &info);
    let attach = round2_notice("Target.attachedToTarget", &info);
    let detach = json!({"method":"Target.detachedFromTarget","params":{"sessionId":"PUBLIC"}});
    for event in [&create, &attach, &detach] { cdp.absorb(event.clone()); }
    assert!(cdp.events().is_empty());
    cdp.creating_blank = false;
    cdp.flush_probe_events();
    assert_eq!(cdp.events(), &[create, attach, detach]);
    assert!(cdp.blocked.contains("PUBLIC"));
    assert!(!cdp.client_sessions.contains("PUBLIC"));
}

#[test]
fn round6_session_only_admitted_detach_precedes_destroy_during_create() {
    let info = json!({"type":"page","targetId":"X","url":"about:blank","attached":true});
    let (mut cdp, _, _) = logging_browser(vec![info.clone()]);
    cdp.creating_blank = true;
    cdp.client_sessions.insert("PUBLIC".into());
    cdp.session_targets.insert("PUBLIC".into(), "X".into());
    let detach = json!({"method":"Target.detachedFromTarget","params":{"sessionId":"PUBLIC"}});
    let destroy = json!({"method":"Target.targetDestroyed","params":{"targetId":"X"}});
    cdp.absorb(round2_notice("Target.targetInfoChanged", &info));
    cdp.absorb(detach.clone());
    assert!(cdp.events().is_empty(), "detach overtook the queued notice");
    cdp.absorb(destroy.clone());
    assert_eq!(cdp.events(), &[detach, destroy]);
    cdp.creating_blank = false;
    cdp.flush_probe_events();
    assert_eq!(cdp.events().len(), 2);
}

#[test]
fn round6_retired_notice_tree_leaves_document_order_observations_pending() {
    let info = json!({"type":"iframe","targetId":"X","parentFrameId":"TOP","url":"about:blank","attached":true});
    let mut changed = info.clone();
    changed["url"] = json!("https://ordinary.test/new");
    let frame = json!({"id":"X","parentId":"TOP","loaderId":"L","url":"about:blank","securityOrigin":"https://ordinary.test"});
    let tree = json!({"frameTree":{"frame":frame}});
    let mut reads = 0;
    let (mut cdp, _) = notice_wire(move |call| {
        let mut events = Vec::new();
        let result = match call["method"].as_str().unwrap() {
            "Target.attachToTarget" => json!({"sessionId":"private-X"}),
            "Page.getFrameTree" => {
                reads += 1;
                if reads == 3 { events.push(round2_notice("Target.targetInfoChanged", &changed)); }
                tree.clone()
            }
            "Target.detachFromTarget" => json!({}),
            method => panic!("unexpected {method}"),
        };
        events.push(json!({"id":call["id"],"result":result}));
        events
    });
    cdp.absorb(round2_notice("Target.targetCreated", &info));
    cdp.absorb(json!({"method":"Target.attachedToTarget","params":{"sessionId":"private-X","targetInfo":info}}));
    assert_eq!(cdp.session_target("private-X").as_deref(), Some("X"));
    let key = ("X".into(), "peer".into(), "X".into());
    cdp.unchecked_documents.insert(key.clone(), super::document_order::ObservedDocument { frame, epoch:cdp.frame_epoch, root:None, retirement:None });
    assert!(cdp.read_probe_root(&info).is_none());
    assert!(cdp.notice_sessions.is_empty());
    assert!(cdp.unchecked_documents.contains_key(&key), "retired tree settled a document-order observation");
}
