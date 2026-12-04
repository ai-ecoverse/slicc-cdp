const BROWSER_CACHE: &str = "slicc: refused: Network.clearBrowserCache would clear seven's cache\n";

#[derive(Default)]
struct BrowserCacheRecord {
    sent: Vec<Value>,
    inbox: VecDeque<String>,
}

struct BrowserCacheRecorder(std::rc::Rc<std::cell::RefCell<BrowserCacheRecord>>);

impl Transport for BrowserCacheRecorder {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let command: Value = serde_json::from_str(text).unwrap();
        let mut record = self.0.borrow_mut();
        let result = if command["method"] == "Target.getBrowserContexts" { json!({"browserContextIds":["OWN"]}) } else { json!({}) };
        record.inbox.push_back(json!({"id":command["id"],"result":result}).to_string());
        record.sent.push(command);
        Ok(())
    }

    fn recv_text(&mut self, _deadline: Instant) -> Result<Option<String>, String> {
        Ok(self.0.borrow_mut().inbox.pop_front())
    }
}

fn browser_cache_client() -> (Cdp, std::rc::Rc<std::cell::RefCell<BrowserCacheRecord>>) {
    let record = std::rc::Rc::new(std::cell::RefCell::new(BrowserCacheRecord::default()));
    let mut cdp = Cdp::from_transport(Box::new(BrowserCacheRecorder(record.clone())));
    cdp.protect_origins(&["https://private.example.invalid"]);
    cdp.contexts.insert("OWN".into());
    cdp.disposable_contexts.insert("OWN".into());
    for (session, target, kind, url) in [
        ("S", "T", "page", "https://ordinary.test/"),
        ("S-CHILD", "T-CHILD", "iframe", "https://child.ordinary.test/"),
        ("S-WORKER", "T-WORKER", "worker", "https://ordinary.test/worker.js"),
        ("S-SHARED", "T-SHARED", "shared_worker", "https://ordinary.test/shared.js"),
        ("S-SERVICE", "T-SERVICE", "service_worker", "https://ordinary.test/sw.js"),
    ] {
        cdp.session_targets.insert(session.into(), target.into());
        let mut info = json!({"targetId":target,"type":kind,"url":url,"browserContextId":"CTX"});
        if kind == "iframe" {
            info["parentFrameId"] = json!("F");
        }
        cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":info}}));
    }
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":"https://ordinary.test/","securityOrigin":"https://ordinary.test"}}}));
    (cdp, record)
}

fn browser_cache_sent(record: &std::rc::Rc<std::cell::RefCell<BrowserCacheRecord>>, method: &str) -> usize {
    record.borrow().sent.iter().filter(|command| command["method"] == method).count()
}

fn browser_cache_refused_on(session: Option<&str>) {
    for params in [json!({}), json!({"browserContextId":"OWN"})] {
        let (mut cdp, record) = browser_cache_client();
        assert_eq!(cdp.call("Network.clearBrowserCache", params.clone(), session).unwrap_err(), BROWSER_CACHE, "call {session:?} {params}");
        assert_eq!(cdp.call_for("Network.clearBrowserCache", params.clone(), session, Duration::from_secs(2)).unwrap_err(), BROWSER_CACHE, "call_for {session:?} {params}");
        assert_eq!(cdp.notify("Network.clearBrowserCache", params.clone(), session).unwrap_err(), BROWSER_CACHE, "notify {session:?} {params}");
        assert_eq!(cdp.call_batch("Network.clearBrowserCache", vec![params.clone()], session).unwrap_err(), BROWSER_CACHE, "batch {session:?} {params}");
        assert_eq!(cdp.call_batch("Network.clearBrowserCache", vec![params.clone(), params.clone()], session).unwrap_err(), BROWSER_CACHE, "batch of two {session:?} {params}");
        assert_eq!(browser_cache_sent(&record, "Network.clearBrowserCache"), 0, "{session:?} {params}: {:?}", record.borrow().sent);
    }
}

#[test]
fn browser_cache_clearing_is_refused_before_forwarding_on_a_page_session() {
    browser_cache_refused_on(Some("S"));
}

#[test]
fn browser_cache_clearing_is_refused_before_forwarding_on_a_child_frame_session() {
    browser_cache_refused_on(Some("S-CHILD"));
}

#[test]
fn browser_cache_clearing_is_refused_before_forwarding_on_worker_sessions() {
    browser_cache_refused_on(Some("S-WORKER"));
    browser_cache_refused_on(Some("S-SHARED"));
}

#[test]
fn browser_cache_clearing_is_refused_before_forwarding_on_a_service_worker_session() {
    browser_cache_refused_on(Some("S-SERVICE"));
}

#[test]
fn browser_cache_clearing_is_refused_before_forwarding_without_a_session() {
    browser_cache_refused_on(None);
    browser_cache_refused_on(Some(""));
}

#[test]
fn browser_cache_settled_answer_matches_admission() {
    for session in [Some("S"), Some("S-CHILD"), Some("S-WORKER"), Some("S-SERVICE"), None] {
        let (mut cdp, record) = browser_cache_client();
        let settled = cdp.settled_refusal("Network.clearBrowserCache", &json!({}), session);
        let admitted = cdp.call("Network.clearBrowserCache", json!({}), session).unwrap_err();
        assert_eq!(admitted, BROWSER_CACHE, "{session:?}");
        assert!(settled.is_none() || settled.as_deref() == Some(BROWSER_CACHE), "{session:?} {settled:?}");
        assert_eq!(browser_cache_sent(&record, "Network.clearBrowserCache"), 0, "{session:?}");
    }
}

#[test]
fn browser_cache_neighbours_keep_their_behaviour() {
    let (mut cdp, record) = browser_cache_client();
    for session in [Some("S"), Some("S-WORKER"), Some("S-SERVICE"), None] {
        assert_eq!(cdp.call("Network.setCacheDisabled", json!({"cacheDisabled":true}), session).unwrap_err(), super::PERSISTENT, "{session:?}");
        assert_eq!(cdp.notify("Network.setCacheDisabled", json!({"cacheDisabled":false}), session).unwrap_err(), super::PERSISTENT, "{session:?}");
    }
    assert_eq!(browser_cache_sent(&record, "Network.setCacheDisabled"), 0);
    assert_eq!(cdp.call("Network.clearBrowserCookies", json!({}), Some("S")).unwrap_err(), "slicc: refused: Network.clearBrowserCookies would clear seven's cookies\n");
    assert_eq!(browser_cache_sent(&record, "Network.clearBrowserCookies"), 0);
    cdp.call("Storage.clearCookies", json!({"browserContextId":"OWN"}), None).unwrap();
    assert_eq!(browser_cache_sent(&record, "Storage.clearCookies"), 1);
    cdp.call("Network.deleteCookies", json!({"name":"a","url":"https://ordinary.test/"}), Some("S")).unwrap();
    assert_eq!(browser_cache_sent(&record, "Network.deleteCookies"), 1);
}
