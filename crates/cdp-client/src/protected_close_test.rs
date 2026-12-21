type TabReply = Box<dyn FnMut(&Value, &mut Value) -> Option<Value>>;

struct TabsBackend {
    reply: TabReply,
    inbox: VecDeque<String>,
    sent: std::rc::Rc<std::cell::RefCell<Vec<Value>>>,
}

const TABS: [(&str, &str, &str); 15] = [
    ("P", "page", "http://127.0.0.1:8085/?code=SECRETCODE"),
    ("C", "page", "https://seven.sliccy.ai/os/callback.html"),
    ("W", "page", "https://www.sliccy.ai/?code=SECRETCODE"),
    ("G", "page", "https://main--seven.sliccy.ai/?code=SECRETCODE"),
    ("N", "page", "https://www.sliccy.ai:8443/os/"),
    ("O", "page", "https://seven.sliccy.ai/os/"),
    ("D", "page", "https://seven.sliccy.ai./os/terminal?k=SECRETKEY"),
    ("M", "page", "https://www.sliccy.ai/os/index.html"),
    ("L", "page", "http://127.0.0.1:8085/os/"),
    ("V", "page", "https://vault.sliccy.ai/landing?k=SECRETKEY"),
    ("X", "page", "https://vault-x.sliccy.ai/"),
    ("H", "page", "http://vault.sliccy.ai:8080/"),
    ("U", "browser_ui", "chrome://omnibox-popup.top-chrome/"),
    ("T", "page", "https://example.test/"),
    ("OTHER", "page", "https://other.example/"),
];
const CLOSABLE: [&str; 4] = ["P", "C", "W", "G"];
const KEPT: [&str; 8] = ["O", "D", "M", "L", "V", "X", "H", "N"];

fn tab_info(target: &str) -> Value {
    let (id, kind, url) = TABS.iter().find(|(id, _, _)| *id == target).copied().unwrap_or(("T", "page", "https://example.test/"));
    json!({"targetId":id,"type":kind,"url":url,"title":if matches!(id, "T" | "OTHER") { "ordinary" } else { "SECRETTITLE" }})
}

impl Transport for TabsBackend {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let message: Value = serde_json::from_str(text).unwrap();
        self.sent.borrow_mut().push(message.clone());
        let target = message["params"]["targetId"]
            .as_str()
            .or_else(|| message["sessionId"].as_str().and_then(|session| session.strip_prefix('S')?.split(':').next()))
            .unwrap_or("T");
        let mut result = match message["method"].as_str().unwrap() {
            "Target.getTargetInfo" if message["params"]["targetId"].is_null() && message["sessionId"].is_null() => json!({"targetInfo":{"targetId":"B","type":"browser","url":""}}),
            "Target.getTargetInfo" => json!({"targetInfo":tab_info(target)}),
            "Target.getTargets" => json!({"targetInfos":Value::Array(TABS.iter().map(|(id, _, _)| tab_info(id)).collect())}),
            "Target.attachToTarget" => json!({"sessionId":format!("S{target}:{}", self.sent.borrow().len())}),
            "Page.getFrameTree" => {
                let info = tab_info(target);
                let url = info["url"].as_str().unwrap_or("");
                json!({"frameTree":{"frame":{"id":format!("F{target}"),"url":url,"securityOrigin":origin_of(url),"loaderId":"L"}}})
            }
            "Target.closeTarget" => json!({"success":true}),
            "Target.detachFromTarget" => json!({}),
            _ => json!({}),
        };
        if let Some(event) = (self.reply)(&message, &mut result) { self.inbox.push_back(event.to_string()); }
        self.inbox.push_back(json!({"id":message["id"],"result":result}).to_string());
        Ok(())
    }

    fn recv_text(&mut self, _: Instant) -> Result<Option<String>, String> {
        Ok(self.inbox.pop_front())
    }
}

fn tabs_client() -> (Cdp, std::rc::Rc<std::cell::RefCell<Vec<Value>>>) {
    tabs_with_reply(|_, _| None)
}

fn tabs_with_reply(reply: impl FnMut(&Value, &mut Value) -> Option<Value> + 'static) -> (Cdp, std::rc::Rc<std::cell::RefCell<Vec<Value>>>) {
    let sent = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut cdp = Cdp::from_transport(Box::new(TabsBackend { reply: Box::new(reply), inbox: VecDeque::new(), sent: std::rc::Rc::clone(&sent) }));
    cdp.protect_origins(&["http://127.0.0.1:8085"]);
    (cdp, sent)
}

fn forwarded(sent: &std::rc::Rc<std::cell::RefCell<Vec<Value>>>, method: &str, target: &str) -> bool {
    sent.borrow().iter().any(|call| call["method"] == method && call["params"]["targetId"] == target)
}

#[derive(Clone, Copy, Debug)]
enum ProbeMode {
    Ok,
    Timeout,
    Error,
}

struct CloseProbe {
    browser_route: bool,
    inbox: VecDeque<String>,
    sent: std::rc::Rc<std::cell::RefCell<Vec<Value>>>,
    info: std::rc::Rc<std::cell::RefCell<Value>>,
    frame: std::rc::Rc<std::cell::RefCell<Value>>,
    info_mode: std::rc::Rc<std::cell::RefCell<ProbeMode>>,
    frame_mode: std::rc::Rc<std::cell::RefCell<ProbeMode>>,
    attach_mode: std::rc::Rc<std::cell::RefCell<ProbeMode>>,
    frame_fails: std::rc::Rc<std::cell::RefCell<usize>>,
    info_queue: std::rc::Rc<std::cell::RefCell<VecDeque<Value>>>,
    frame_changed: std::rc::Rc<std::cell::RefCell<Option<Value>>>,
    opener: std::rc::Rc<std::cell::RefCell<Option<Value>>>,
}

impl Transport for CloseProbe {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let message: Value = serde_json::from_str(text).unwrap();
        self.sent.borrow_mut().push(message.clone());
        let method = message["method"].as_str().unwrap();
        let mode = match method {
            "Target.getTargetInfo" => {
                let target = message["params"]["targetId"].as_str().unwrap_or("T");
                if target != "T" {
                    if let Some(opener) = self.opener.borrow().as_ref() {
                        if opener.get("targetId").and_then(Value::as_str) == Some(target) {
                            self.inbox.push_back(json!({"id":message["id"],"result":{"targetInfo":opener}}).to_string());
                            return Ok(());
                        }
                    }
                }
                *self.info_mode.borrow()
            }
            "Target.attachToTarget" => *self.attach_mode.borrow(),
            "Page.getFrameTree" => {
                if let Some(changed) = self.frame_changed.borrow_mut().take() {
                    self.inbox.push_back(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":changed}}).to_string());
                }
                if *self.frame_fails.borrow() > 0 {
                    *self.frame_fails.borrow_mut() -= 1;
                    ProbeMode::Timeout
                } else {
                    *self.frame_mode.borrow()
                }
            }
            _ => ProbeMode::Ok,
        };
        match mode {
            ProbeMode::Timeout => return Ok(()),
            ProbeMode::Error => {
                self.inbox.push_back(json!({"id":message["id"],"error":{"message":"fake CDP error"}}).to_string());
                return Ok(());
            }
            ProbeMode::Ok => {}
        }
        let result = match method {
            "Target.createTarget" if self.browser_route => json!({"targetId":"T"}),
            "Target.getTargetInfo" if self.browser_route && message["sessionId"].is_null() && message["params"]["targetId"].is_null() => json!({"targetInfo":{"targetId":"B","type":"browser","url":""}}),
            "Target.getTargetInfo" => {
                let queued = self.info_queue.borrow_mut().pop_front();
                let target_info = queued.unwrap_or_else(|| self.info.borrow().clone());
                *self.info.borrow_mut() = target_info.clone();
                json!({"targetInfo":target_info})
            }
            "Target.getTargets" => json!({"targetInfos":[self.info.borrow().clone()]}),
            "Target.attachToTarget" => {
                let target = message["params"]["targetId"].as_str().unwrap_or("T");
                json!({"sessionId":format!("CLOSE-{target}")})
            }
            "Page.getFrameTree" => json!({"frameTree":{"frame":self.frame.borrow().clone()}}),
            "Target.closeTarget" => json!({"success":true}),
            "Target.detachFromTarget" => json!({}),
            _ => json!({}),
        };
        self.inbox.push_back(json!({"id":message["id"],"result":result}).to_string());
        Ok(())
    }

    fn recv_text(&mut self, _: Instant) -> Result<Option<String>, String> {
        Ok(self.inbox.pop_front())
    }
}

fn close_probe(url: &str) -> (Cdp, std::rc::Rc<std::cell::RefCell<Vec<Value>>>, std::rc::Rc<std::cell::RefCell<Value>>, std::rc::Rc<std::cell::RefCell<Value>>) {
    let (cdp, sent, info, frame, _, _, _, _, _, _) = close_probe_modes(url);
    (cdp, sent, info, frame)
}

type CloseProbeModes = (
    Cdp,
    std::rc::Rc<std::cell::RefCell<Vec<Value>>>,
    std::rc::Rc<std::cell::RefCell<Value>>,
    std::rc::Rc<std::cell::RefCell<Value>>,
    std::rc::Rc<std::cell::RefCell<ProbeMode>>,
    std::rc::Rc<std::cell::RefCell<ProbeMode>>,
    std::rc::Rc<std::cell::RefCell<ProbeMode>>,
    std::rc::Rc<std::cell::RefCell<usize>>,
    std::rc::Rc<std::cell::RefCell<Option<Value>>>,
    std::rc::Rc<std::cell::RefCell<Option<Value>>>,
);

fn close_probe_modes(url: &str) -> CloseProbeModes {
    close_probe_route(url, false)
}

fn close_probe_route(url: &str, browser_route: bool) -> CloseProbeModes {
    let sent = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let info = std::rc::Rc::new(std::cell::RefCell::new(json!({"targetId":"T","type":"page","url":url,"title":"SECRETTITLE"})));
    let frame = std::rc::Rc::new(std::cell::RefCell::new(json!({"id":"F","url":url,"securityOrigin":origin_of(url),"loaderId":"L"})));
    let info_mode = std::rc::Rc::new(std::cell::RefCell::new(ProbeMode::Ok));
    let frame_mode = std::rc::Rc::new(std::cell::RefCell::new(ProbeMode::Ok));
    let attach_mode = std::rc::Rc::new(std::cell::RefCell::new(ProbeMode::Ok));
    let frame_fails = std::rc::Rc::new(std::cell::RefCell::new(0usize));
    let info_queue = std::rc::Rc::new(std::cell::RefCell::new(VecDeque::new()));
    let frame_changed = std::rc::Rc::new(std::cell::RefCell::new(None));
    let opener = std::rc::Rc::new(std::cell::RefCell::new(None));
    let mut cdp = Cdp::from_transport(Box::new(CloseProbe {
        inbox: VecDeque::new(),
        sent: std::rc::Rc::clone(&sent),
        info: std::rc::Rc::clone(&info),
        frame: std::rc::Rc::clone(&frame),
        info_mode: std::rc::Rc::clone(&info_mode),
        frame_mode: std::rc::Rc::clone(&frame_mode),
        attach_mode: std::rc::Rc::clone(&attach_mode),
        frame_fails: std::rc::Rc::clone(&frame_fails),
        info_queue: std::rc::Rc::clone(&info_queue),
        frame_changed: std::rc::Rc::clone(&frame_changed),
        opener: std::rc::Rc::clone(&opener),
        browser_route,
    }));
    cdp.protect_origins(&["http://127.0.0.1:8085"]);
    (cdp, sent, info, frame, info_mode, frame_mode, attach_mode, frame_fails, frame_changed, opener)
}

fn close_probe_queue(url: &str) -> (
    Cdp,
    std::rc::Rc<std::cell::RefCell<Vec<Value>>>,
    std::rc::Rc<std::cell::RefCell<Value>>,
    std::rc::Rc<std::cell::RefCell<ProbeMode>>,
    std::rc::Rc<std::cell::RefCell<ProbeMode>>,
    std::rc::Rc<std::cell::RefCell<usize>>,
    std::rc::Rc<std::cell::RefCell<Option<Value>>>,
    std::rc::Rc<std::cell::RefCell<VecDeque<Value>>>,
) {
    let sent = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let info = std::rc::Rc::new(std::cell::RefCell::new(json!({"targetId":"T","type":"page","url":url,"title":"ordinary"})));
    let frame = std::rc::Rc::new(std::cell::RefCell::new(json!({"id":"F","url":url,"securityOrigin":origin_of(url),"loaderId":"L"})));
    let info_mode = std::rc::Rc::new(std::cell::RefCell::new(ProbeMode::Ok));
    let frame_mode = std::rc::Rc::new(std::cell::RefCell::new(ProbeMode::Ok));
    let attach_mode = std::rc::Rc::new(std::cell::RefCell::new(ProbeMode::Ok));
    let frame_fails = std::rc::Rc::new(std::cell::RefCell::new(0usize));
    let info_queue = std::rc::Rc::new(std::cell::RefCell::new(VecDeque::new()));
    let frame_changed = std::rc::Rc::new(std::cell::RefCell::new(None));
    let opener = std::rc::Rc::new(std::cell::RefCell::new(None));
    let mut cdp = Cdp::from_transport(Box::new(CloseProbe {
        inbox: VecDeque::new(),
        sent: std::rc::Rc::clone(&sent),
        info: std::rc::Rc::clone(&info),
        frame: std::rc::Rc::clone(&frame),
        info_mode: std::rc::Rc::clone(&info_mode),
        frame_mode: std::rc::Rc::clone(&frame_mode),
        attach_mode: std::rc::Rc::clone(&attach_mode),
        frame_fails: std::rc::Rc::clone(&frame_fails),
        info_queue: std::rc::Rc::clone(&info_queue),
        frame_changed: std::rc::Rc::clone(&frame_changed),
        opener: std::rc::Rc::clone(&opener),
        browser_route: false,
    }));
    cdp.protect_origins(&["http://127.0.0.1:8085"]);
    (cdp, sent, frame, frame_mode, attach_mode, frame_fails, frame_changed, info_queue)
}

fn origin_of(url: &str) -> String {
    url::Url::parse(url).ok().map(|parsed| parsed.origin().ascii_serialization()).unwrap_or_else(|| "://".into())
}

fn refuse_close(cdp: &mut Cdp, sent: &std::rc::Rc<std::cell::RefCell<Vec<Value>>>, label: &str) {
    let before = sent.borrow().len();
    let refused = cdp.call("Target.closeTarget", json!({"targetId":"T"}), None).unwrap_err();
    assert!(refused.starts_with("slicc: refused:"), "{label}: {refused}");
    assert!(!refused.contains("SECRET"), "{label}: {refused}");
    assert!(!sent.borrow()[before..].iter().any(|call| call["method"] == "Target.closeTarget"), "{label}");
}

fn allow_close(cdp: &mut Cdp, sent: &std::rc::Rc<std::cell::RefCell<Vec<Value>>>, label: &str) {
    let closed = cdp.call("Target.closeTarget", json!({"targetId":"T"}), None).unwrap();
    assert_eq!(closed, json!({"success":true}), "{label}");
    assert!(forwarded(sent, "Target.closeTarget", "T"), "{label}");
    assert!(!closed.to_string().contains("SECRET"), "{label}");
}

#[test]
fn a_protected_tab_can_be_closed_but_not_reached() {
    for tab in CLOSABLE {
        let (mut cdp, sent) = tabs_client();
        assert!(cdp.target_protected(tab, false).unwrap(), "{tab}");
        for (method, params) in [
            ("Target.attachToTarget", json!({"targetId":tab,"flatten":true})),
            ("Target.activateTarget", json!({"targetId":tab})),
            ("Browser.getWindowForTarget", json!({"targetId":tab})),
        ] {
            let before = sent.borrow().len();
            let refused = cdp.call(method, params, None).unwrap_err();
            assert!(refused.starts_with("slicc: refused:"), "{tab} {method}: {refused}");
            assert!(!sent.borrow()[before..].iter().any(|call| call["method"] == method), "{tab} {method}");
        }
        cdp.session_targets.insert(format!("S{tab}"), tab.to_string());
        for (method, params) in [
            ("Runtime.evaluate", json!({"expression":"document.title"})),
            ("Page.navigate", json!({"url":"about:blank"})),
            ("Target.closeTarget", json!({"targetId":tab})),
        ] {
            let refused = cdp.call(method, params, Some(&format!("S{tab}"))).unwrap_err();
            assert!(refused.starts_with("slicc: refused:"), "{tab} {method} on its session: {refused}");
        }
        assert!(!forwarded(&sent, "Target.closeTarget", tab), "{tab}");
        let closed = cdp.call("Target.closeTarget", json!({"targetId":tab}), None).unwrap();
        assert_eq!(closed, json!({"success":true}), "{tab}");
        assert!(forwarded(&sent, "Target.closeTarget", tab), "{tab}");
        let listed = cdp.call("Target.getTargets", json!({}), None).unwrap().to_string();
        assert!(!listed.contains("SECRET"), "{listed}");
    }
}

#[test]
fn a_browser_route_can_close_an_eligible_protected_tab_found_only_by_id() {
    let (mut cdp, sent) = tabs_client();
    cdp.protect_target("P");
    assert!(!cdp.targets.get("P").is_some());
    assert_eq!(cdp.call("Target.closeTarget", json!({"targetId":"P"}), None).unwrap(), json!({"success":true}));
    assert!(forwarded(&sent, "Target.closeTarget", "P"));
    assert!(cdp.call("Target.attachToTarget", json!({"targetId":"P","flatten":true}), None).unwrap_err().starts_with("slicc: refused:"));
}

#[test]
fn protected_browser_ui_and_unknown_targets_stay_unclosable() {
    let (mut cdp, sent) = tabs_client();
    let refused = cdp.call("Target.closeTarget", json!({"targetId":"U"}), None).unwrap_err();
    assert!(refused.starts_with("slicc: refused:"), "{refused}");
    assert!(!forwarded(&sent, "Target.closeTarget", "U"));
    let (mut cdp, sent) = tabs_client();
    cdp.protect_target("X");
    cdp.targets.insert("X".into(), json!({"targetId":"X","url":"https://seven.sliccy.ai/"}));
    assert!(cdp.call("Target.closeTarget", json!({"targetId":"X"}), None).unwrap_err().starts_with("slicc: refused:"));
    assert!(!forwarded(&sent, "Target.closeTarget", "X"));
}

#[test]
fn a_live_seven_ui_or_vault_page_stays_unclosable() {
    for tab in KEPT {
        let (mut cdp, sent) = tabs_client();
        assert!(cdp.target_protected(tab, false).unwrap(), "{tab}");
        for (method, params) in [
            ("Target.closeTarget", json!({"targetId":tab})),
            ("Target.attachToTarget", json!({"targetId":tab,"flatten":true})),
        ] {
            let refused = cdp.call(method, params, None).unwrap_err();
            assert!(refused.starts_with("slicc: refused:"), "{tab} {method}: {refused}");
        }
        assert!(!forwarded(&sent, "Target.closeTarget", tab), "{tab}");
    }
}

#[test]
fn an_error_page_left_by_a_failed_vault_or_seven_ui_load_can_be_closed() {
    for url in ["https://vault.sliccy.ai/path?secret", "https://seven.sliccy.ai/os/?secret"] {
        let (mut cdp, sent, info, frame) = close_probe(url);
        cdp.session_targets.insert("S".into(), "T".into());
        cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"type":"BackForwardCacheRestore","frame":{"id":"F","url":url,"securityOrigin":origin_of(url),"loaderId":"L0"}}}));
        *info.borrow_mut() = json!({"targetId":"T","type":"page","url":url,"title":"SECRETTITLE"});
        *frame.borrow_mut() = json!({"id":"F","url":url,"securityOrigin":origin_of(url),"loaderId":"L0"});
        assert!(cdp.protected_targets.contains("T"), "{url} protected_set");
        refuse_close(&mut cdp, &sent, &format!("restored {url}"));
        cdp.session_targets.insert("S".into(), "T".into());
        cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":url,"loaderId":"L1"}}}));
        *info.borrow_mut() = json!({"targetId":"T","type":"page","url":url,"title":"SECRETTITLE"});
        *frame.borrow_mut() = json!({"id":"F","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":url,"loaderId":"L1"});
        assert!(!cdp.target_protected("T", false).unwrap(), "{url}");
        assert!(cdp.content_blocked("S"));
        allow_close(&mut cdp, &sent, &format!("error {url}"));
    }
}

#[test]
fn inner_scheme_vault_and_seven_ui_pages_stay_unclosable() {
    for url in [
        "view-source:https://vault.sliccy.ai/secret?k=SECRET",
        "blob:https://vault.sliccy.ai/11111111-1111-1111-1111-111111111111",
        "filesystem:https://vault.sliccy.ai/temporary/a",
        "view-source:https://seven.sliccy.ai/os/",
    ] {
        let (mut cdp, sent, _, _) = close_probe(url);
        assert!(cdp.target_protected("T", false).unwrap(), "{url}");
        refuse_close(&mut cdp, &sent, url);
        assert!(cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap_err().starts_with("slicc: refused:"), "{url}");
        assert!(cdp.call("Target.activateTarget", json!({"targetId":"T"}), None).unwrap_err().starts_with("slicc: refused:"), "{url}");
    }
}

#[test]
fn seven_ui_with_userinfo_stays_unclosable() {
    let url = "https://user:secret@seven.sliccy.ai/os/index.html";
    let (mut cdp, sent, _, _) = close_probe(url);
    assert!(cdp.target_protected("T", false).unwrap(), "{url}");
    refuse_close(&mut cdp, &sent, url);
}

#[test]
fn userinfo_on_kept_origins_stays_unclosable() {
    for url in [
        "http://user:pass@127.0.0.1:8085/os/index.html",
        "http://user:pass@seven.sliccy.ai:9443/os/",
        "https://user:pass@seven.sliccy.ai/os/index.html",
        "http://user:pass@vault.sliccy.ai:8080/secret",
        "https://user:pass@vault.sliccy.ai/app?k=SECRET",
    ] {
        let (mut cdp, sent, _, _) = close_probe(url);
        assert!(cdp.target_protected("T", false).unwrap(), "{url}");
        refuse_close(&mut cdp, &sent, url);
    }
}

#[test]
fn userinfo_on_seven_callback_stays_closable() {
    let url = "https://user:pass@seven.sliccy.ai/os/callback.html?code=SECRET";
    let (mut cdp, sent, _, _) = close_probe(url);
    assert!(cdp.target_protected("T", false).unwrap(), "{url}");
    allow_close(&mut cdp, &sent, url);
}

#[test]
fn navigating_to_the_vault_stays_unclosable() {
    let start = "https://example.test/start";
    let vault = "https://vault.sliccy.ai/app?k=SECRET";
    let (mut cdp, sent, info, frame) = close_probe(start);
    cdp.session_targets.insert("S".into(), "T".into());
    cdp.guards.insert("T".into(), "S".into());
    cdp.guard_sessions.insert("S".into());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":start,"securityOrigin":"https://example.test","loaderId":"L0"}}}));
    cdp.absorb(json!({"method":"Page.frameStartedNavigating","sessionId":"S","params":{"frameId":"F","url":vault,"navigationType":"differentDocument"}}));
    *info.borrow_mut() = json!({"targetId":"T","type":"page","url":start,"title":"ordinary"});
    *frame.borrow_mut() = json!({"id":"F","url":start,"securityOrigin":"https://example.test","loaderId":"L0"});
    assert!(cdp.call("Target.activateTarget", json!({"targetId":"T"}), None).unwrap_err().starts_with("slicc: refused:"));
    refuse_close(&mut cdp, &sent, vault);
}

#[test]
fn an_error_page_with_a_different_reported_kept_url_stays_sealed_and_closable() {
    let failed = "https://vault.sliccy.ai/failed?k=SECRET";
    let live = "https://vault.sliccy.ai/app?k=SECRET";
    let (mut cdp, sent, info, frame) = close_probe(live);
    cdp.session_targets.insert("S".into(), "T".into());
    cdp.guards.insert("T".into(), "S".into());
    cdp.guard_sessions.insert("S".into());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":"https://example.test/start","securityOrigin":"https://example.test","loaderId":"L0"}}}));
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":failed,"loaderId":"L1"}}}));
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":{"targetId":"T","type":"page","url":live,"title":"SECRETTITLE"}}}));
    *info.borrow_mut() = json!({"targetId":"T","type":"page","url":live,"title":"SECRETTITLE"});
    *frame.borrow_mut() = json!({"id":"F","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":failed,"loaderId":"L1"});
    assert!(cdp.call("Target.activateTarget", json!({"targetId":"T"}), None).is_ok());
    allow_close(&mut cdp, &sent, live);
}

#[test]
fn about_blank_with_a_kept_security_origin_stays_unclosable() {
    for (url, origin) in [
        ("about:blank", "https://vault.sliccy.ai"),
        ("about:srcdoc", "https://vault.sliccy.ai"),
        ("about:blank", "https://seven.sliccy.ai"),
        ("about:srcdoc", "https://seven.sliccy.ai"),
    ] {
        let (mut cdp, sent, info, frame) = close_probe(url);
        cdp.session_targets.insert("S".into(), "T".into());
        cdp.guards.insert("T".into(), "S".into());
        cdp.guard_sessions.insert("S".into());
        cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":url,"securityOrigin":origin,"loaderId":"L0"}}}));
        *info.borrow_mut() = json!({"targetId":"T","type":"page","url":url,"title":""});
        *frame.borrow_mut() = json!({"id":"F","url":url,"securityOrigin":origin,"loaderId":"L0"});
        assert!(cdp.is_protected_target("T"), "{url} {origin}");
        assert!(cdp.call("Target.activateTarget", json!({"targetId":"T"}), None).unwrap_err().starts_with("slicc: refused:"), "{url} {origin}");
        refuse_close(&mut cdp, &sent, &format!("{url} {origin}"));
    }
}

#[test]
fn about_blank_popup_with_vault_opener_and_opaque_origin_stays_unclosable() {
    let blank = "about:blank";
    let vault = "http://vault.sliccy.ai:9443/blank-open?n=tag";
    let (mut cdp, sent, info, frame, _, _, _, _, _, opener) = close_probe_modes(blank);
    *opener.borrow_mut() = Some(json!({"targetId":"O","type":"page","url":vault,"title":"SECRETTITLE"}));
    *info.borrow_mut() = json!({"targetId":"T","type":"page","url":blank,"title":"","openerId":"O"});
    *frame.borrow_mut() = json!({"id":"F","url":blank,"securityOrigin":"://","loaderId":"L"});
    refuse_close(&mut cdp, &sent, "blank with vault opener and :// origin");
    assert!(cdp.is_protected_target("T"));
}

#[test]
fn about_blank_popup_with_vault_opener_stays_unclosable_when_frame_read_fails() {
    let blank = "about:blank";
    let vault = "https://vault.sliccy.ai/app?k=SECRET";
    for mode in [ProbeMode::Timeout, ProbeMode::Error] {
        let (mut cdp, sent, info, frame, _, frame_mode, _, _, _, opener) = close_probe_modes(blank);
        *opener.borrow_mut() = Some(json!({"targetId":"O","type":"page","url":vault,"title":"SECRETTITLE"}));
        *info.borrow_mut() = json!({"targetId":"T","type":"page","url":blank,"title":"","openerId":"O"});
        *frame.borrow_mut() = json!({"id":"F","url":blank,"securityOrigin":"://","loaderId":"L"});
        *frame_mode.borrow_mut() = mode;
        refuse_close(&mut cdp, &sent, &format!("blank vault opener frame {mode:?}"));
        assert!(!sent.borrow().iter().any(|call| call["method"] == "Target.closeTarget"), "{mode:?}");
    }
}

#[test]
fn empty_popup_with_kept_opener_frame_stays_unclosable() {
    let vault = "https://vault.sliccy.ai/app?k=SECRET";
    let (mut cdp, sent, info, frame) = close_probe("");
    *info.borrow_mut() = json!({"targetId":"T","type":"page","url":"","title":"","openerFrameId":"OF"});
    *frame.borrow_mut() = json!({"id":"F","url":"","securityOrigin":"://","loaderId":"L"});
    cdp.frames.insert("OF".into(), vec![vault.to_string(), "https://vault.sliccy.ai".into()]);
    refuse_close(&mut cdp, &sent, "empty url with kept openerFrameId");
    assert!(cdp.is_protected_target("T"));
}

#[test]
fn about_blank_popup_with_ordinary_opener_stays_closable() {
    let blank = "about:blank";
    let (mut cdp, sent, info, frame, _, _, _, _, _, opener) = close_probe_modes(blank);
    *opener.borrow_mut() = Some(json!({"targetId":"O","type":"page","url":"https://example.test/start","title":"ordinary"}));
    *info.borrow_mut() = json!({"targetId":"T","type":"page","url":blank,"title":"","openerId":"O"});
    *frame.borrow_mut() = json!({"id":"F","url":blank,"securityOrigin":"://","loaderId":"L"});
    allow_close(&mut cdp, &sent, "blank with ordinary opener");
}

#[test]
fn intended_protected_closes_still_work_after_kept_hardening() {
    for url in [
        "http://127.0.0.1:8085/?code=SECRET",
        "https://seven.sliccy.ai/os/callback.html?code=SECRET",
        "https://www.sliccy.ai/?code=SECRET",
        "https://seven.sliccy.ai/landing?k=SECRET",
        "https://main--seven.sliccy.ai/landing?k=SECRET",
    ] {
        let (mut cdp, sent, _, _) = close_probe(url);
        assert!(cdp.target_protected("T", false).unwrap(), "{url}");
        allow_close(&mut cdp, &sent, url);
    }
    for url in ["https://get.sliccy.ai/os/", "https://echo.sliccy.ai/os/x", "https://lease-pilot.sliccy.ai/os/x", "https://sliccy.ai/os/x"] {
        let (mut cdp, sent, _, _) = close_probe(url);
        assert!(!cdp.target_protected("T", false).unwrap(), "{url}");
        allow_close(&mut cdp, &sent, url);
    }
}

#[test]
fn a_failed_or_timed_out_close_proof_refuses_a_protected_tab() {
    let landing = "https://seven.sliccy.ai/landing?k=SECRET";
    let live = "https://seven.sliccy.ai/os/?k=SECRET";
    for mode in [ProbeMode::Timeout, ProbeMode::Error] {
        let (mut cdp, sent, _info, frame, info_mode, _, _, _, _, _) = close_probe_modes(landing);
        *frame.borrow_mut() = json!({"id":"F","url":live,"securityOrigin":"https://seven.sliccy.ai","loaderId":"L"});
        assert!(cdp.call("Target.activateTarget", json!({"targetId":"T"}), None).unwrap_err().starts_with("slicc: refused:"));
        *info_mode.borrow_mut() = mode;
        refuse_close(&mut cdp, &sent, &format!("getTargetInfo {mode:?}"));
        assert!(!sent.borrow().iter().any(|call| call["method"] == "Target.closeTarget"), "{mode:?}");
    }
    let vault = "https://vault.sliccy.ai/app?k=SECRET";
    let (mut cdp, sent, info, frame, _, frame_mode, _, _, _, _) = close_probe_modes(vault);
    cdp.session_targets.insert("S".into(), "T".into());
    cdp.guards.insert("T".into(), "S".into());
    cdp.guard_sessions.insert("S".into());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":vault,"loaderId":"L1"}}}));
    *info.borrow_mut() = json!({"targetId":"T","type":"page","url":vault,"title":"SECRETTITLE"});
    *frame.borrow_mut() = json!({"id":"F","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":vault,"loaderId":"L1"});
    assert!(!cdp.target_protected("T", false).unwrap());
    *frame_mode.borrow_mut() = ProbeMode::Timeout;
    refuse_close(&mut cdp, &sent, "getFrameTree timeout over stale error");
    let blank = "about:blank";
    let (mut cdp, sent, info, frame, _, frame_mode, _, _, _, opener) = close_probe_modes(blank);
    *opener.borrow_mut() = Some(json!({"targetId":"O","type":"page","url":"https://vault.sliccy.ai/app","title":""}));
    *info.borrow_mut() = json!({"targetId":"T","type":"page","url":blank,"title":"","openerId":"O"});
    *frame.borrow_mut() = json!({"id":"F","url":blank,"securityOrigin":"https://vault.sliccy.ai","loaderId":"L"});
    cdp.session_targets.insert("S".into(), "T".into());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":blank,"securityOrigin":"https://vault.sliccy.ai","loaderId":"L"}}}));
    assert!(cdp.target_protected("T", false).unwrap());
    *frame_mode.borrow_mut() = ProbeMode::Error;
    refuse_close(&mut cdp, &sent, "getFrameTree CDP error on about:blank");
}

#[test]
fn a_failed_close_proof_with_a_kept_target_info_still_refuses() {
    let start = "https://example.test/start";
    let vault = "https://vault.sliccy.ai/app?k=SECRET";
    let start_info = json!({"targetId":"T","type":"page","url":start,"title":"ordinary"});
    let vault_info = json!({"targetId":"T","type":"page","url":vault,"title":"SECRETTITLE"});
    for (label, frame_mode_set, attach_mode_set) in [
        ("vault then getFrameTree timeout", Some(ProbeMode::Timeout), None),
        ("vault then getFrameTree error", Some(ProbeMode::Error), None),
        ("vault then attach timeout", None, Some(ProbeMode::Timeout)),
    ] {
        let (mut cdp, sent, frame, frame_mode, attach_mode, _, _, info_queue) = close_probe_queue(start);
        info_queue.borrow_mut().push_back(start_info.clone());
        info_queue.borrow_mut().push_back(vault_info.clone());
        *frame.borrow_mut() = json!({"id":"F","url":start,"securityOrigin":"https://example.test","loaderId":"L"});
        if let Some(mode) = frame_mode_set {
            *frame_mode.borrow_mut() = mode;
        }
        if let Some(mode) = attach_mode_set {
            *attach_mode.borrow_mut() = mode;
        }
        assert!(!cdp.protected_targets.contains("T"), "{label}");
        refuse_close(&mut cdp, &sent, label);
        assert!(!sent.borrow().iter().any(|call| call["method"] == "Target.closeTarget"), "{label}");
    }
}

#[test]
fn an_unmarked_unresponsive_ordinary_page_closes_after_retries() {
    let start = "https://example.test/start";
    let start_info = json!({"targetId":"T","type":"page","url":start,"title":"ordinary"});
    let (mut cdp, sent, frame, frame_mode, _, _, _, info_queue) = close_probe_queue(start);
    info_queue.borrow_mut().push_back(start_info.clone());
    info_queue.borrow_mut().push_back(start_info);
    *frame.borrow_mut() = json!({"id":"F","url":start,"securityOrigin":"https://example.test","loaderId":"L"});
    *frame_mode.borrow_mut() = ProbeMode::Timeout;
    assert!(!cdp.protected_targets.contains("T"));
    allow_close(&mut cdp, &sent, "ordinary hung frame");
    let frames = sent.borrow().iter().filter(|call| call["method"] == "Page.getFrameTree").count();
    assert!(frames >= 2, "expected retries, got {frames}");
}

#[test]
fn a_hung_frame_during_navigation_to_the_vault_stays_unclosable() {
    let start = "https://example.test/start";
    let vault = "https://vault.sliccy.ai/app?k=SECRET";
    let start_info = json!({"targetId":"T","type":"page","url":start,"title":"ordinary"});
    let (mut cdp, sent, frame, frame_mode, _, _, _, info_queue) = close_probe_queue(start);
    cdp.session_targets.insert("S".into(), "T".into());
    cdp.guards.insert("T".into(), "S".into());
    cdp.guard_sessions.insert("S".into());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":start,"securityOrigin":"https://example.test","loaderId":"L0"}}}));
    cdp.absorb(json!({"method":"Page.frameStartedNavigating","sessionId":"S","params":{"frameId":"F","url":vault,"navigationType":"differentDocument"}}));
    assert!(cdp.documents.get("T").is_some_and(|doc| doc.navigating && doc.navigation_url == vault), "navigation state recorded");
    info_queue.borrow_mut().push_back(start_info.clone());
    info_queue.borrow_mut().push_back(start_info);
    *frame.borrow_mut() = json!({"id":"F","url":start,"securityOrigin":"https://example.test","loaderId":"L0"});
    *frame_mode.borrow_mut() = ProbeMode::Timeout;
    refuse_close(&mut cdp, &sent, "hung while navigating to vault");
    assert!(!sent.borrow().iter().any(|call| call["method"] == "Target.closeTarget"));
}

#[test]
fn a_new_tab_whose_first_frame_read_fails_then_succeeds_closes() {
    let start = "https://example.test/fresh";
    let start_info = json!({"targetId":"T","type":"page","url":start,"title":"ordinary"});
    let (mut cdp, sent, frame, _, _, frame_fails, _, info_queue) = close_probe_queue(start);
    info_queue.borrow_mut().push_back(start_info.clone());
    info_queue.borrow_mut().push_back(start_info);
    *frame.borrow_mut() = json!({"id":"F","url":start,"securityOrigin":"https://example.test","loaderId":"L"});
    *frame_fails.borrow_mut() = 1;
    allow_close(&mut cdp, &sent, "first frame fail then succeed");
    let frames = sent.borrow().iter().filter(|call| call["method"] == "Page.getFrameTree").count();
    assert!(frames >= 2, "expected a retry after the first failure, got {frames}");
}

#[test]
fn a_kept_target_info_changed_during_a_hung_frame_stays_unclosable() {
    let start = "https://example.test/start";
    let vault = "https://vault.sliccy.ai/app?k=SECRET";
    let start_info = json!({"targetId":"T","type":"page","url":start,"title":"ordinary"});
    let (mut cdp, sent, frame, frame_mode, _, _, frame_changed, info_queue) = close_probe_queue(start);
    info_queue.borrow_mut().push_back(start_info.clone());
    info_queue.borrow_mut().push_back(start_info);
    *frame.borrow_mut() = json!({"id":"F","url":start,"securityOrigin":"https://example.test","loaderId":"L"});
    *frame_mode.borrow_mut() = ProbeMode::Timeout;
    *frame_changed.borrow_mut() = Some(json!({"targetId":"T","type":"page","url":vault,"title":"SECRETTITLE"}));
    refuse_close(&mut cdp, &sent, "targetInfoChanged to vault during hung frame");
    assert!(cdp.is_protected_target("T"), "kept URL latched from targetInfoChanged");
    assert!(!sent.borrow().iter().any(|call| call["method"] == "Target.closeTarget"));
}

#[test]
fn a_kept_target_info_changed_before_close_is_not_cleared_by_ordinary_get_target_info() {
    let start = "https://example.test/start";
    let vault = "https://vault.sliccy.ai/app?k=SECRET";
    let start_info = json!({"targetId":"T","type":"page","url":start,"title":"ordinary"});
    let (mut cdp, sent, frame, frame_mode, _, _, _, info_queue) = close_probe_queue(start);
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":{"targetId":"T","type":"page","url":vault,"title":"SECRETTITLE"}}}));
    assert!(!cdp.events().iter().any(|event| event.to_string().contains("SECRET")), "event redacted");
    info_queue.borrow_mut().push_back(start_info.clone());
    info_queue.borrow_mut().push_back(start_info);
    *frame.borrow_mut() = json!({"id":"F","url":start,"securityOrigin":"https://example.test","loaderId":"L"});
    *frame_mode.borrow_mut() = ProbeMode::Timeout;
    refuse_close(&mut cdp, &sent, "ordinary getTargetInfo after latched vault");
    assert!(cdp.is_protected_target("T"), "ordinary getTargetInfo must not clear the kept latch");
    assert!(!sent.borrow().iter().any(|call| call["method"] == "Target.closeTarget"));
}

#[test]
fn a_popup_whose_target_info_changed_to_the_vault_during_a_hung_frame_stays_unclosable() {
    let start = "https://example.test/start";
    let blank = "about:blank";
    let vault = "https://vault.sliccy.ai/app?k=SECRET";
    let blank_info = json!({"targetId":"T","type":"page","url":blank,"title":"","openerId":"O"});
    let (mut cdp, sent, info, frame, _, frame_mode, _, _, frame_changed, opener) = close_probe_modes(blank);
    *opener.borrow_mut() = Some(json!({"targetId":"O","type":"page","url":start,"title":"ordinary"}));
    *info.borrow_mut() = blank_info.clone();
    *frame.borrow_mut() = json!({"id":"F","url":blank,"securityOrigin":"https://example.test","loaderId":"L"});
    *frame_mode.borrow_mut() = ProbeMode::Timeout;
    *frame_changed.borrow_mut() = Some(json!({"targetId":"T","type":"page","url":vault,"title":"SECRETTITLE"}));
    refuse_close(&mut cdp, &sent, "popup targetInfoChanged to vault during hung frame");
    assert!(cdp.is_protected_target("T"), "popup kept URL latched");
    assert!(!sent.borrow().iter().any(|call| call["method"] == "Target.closeTarget"));
}

#[test]
fn an_empty_frame_url_with_a_seven_security_origin_stays_unclosable() {
    let (mut cdp, sent, info, frame) = close_probe("");
    *info.borrow_mut() = json!({"targetId":"T","type":"page","url":"","title":""});
    *frame.borrow_mut() = json!({"id":"F","url":"","securityOrigin":"https://seven.sliccy.ai","loaderId":"L"});
    refuse_close(&mut cdp, &sent, "empty url with seven origin");
    assert!(sent.borrow().iter().any(|call| call["method"] == "Page.getFrameTree"), "empty-url frame read");
}

#[test]
fn a_target_info_frame_disagreement_without_a_session_stays_unclosable() {
    let vault = "https://vault.sliccy.ai/app?k=SECRET";
    let decoy = "https://example.test/start";
    let (mut cdp, sent, info, frame) = close_probe(vault);
    assert!(cdp.call("Target.activateTarget", json!({"targetId":"T"}), None).unwrap_err().starts_with("slicc: refused:"));
    assert!(!cdp.guards.contains_key("T"));
    assert!(!cdp.runtime_sessions.contains_key("T"));
    *info.borrow_mut() = json!({"targetId":"T","type":"page","url":decoy,"title":"ordinary"});
    *frame.borrow_mut() = json!({"id":"F","url":vault,"securityOrigin":"https://vault.sliccy.ai","loaderId":"L"});
    refuse_close(&mut cdp, &sent, "decoy targetInfo over vault frame");
    assert!(sent.borrow().iter().any(|call| call["method"] == "Page.getFrameTree"), "frame must be read");
}

#[test]
fn a_data_document_from_the_vault_stays_unclosable() {
    let data = "data:text/html,SECRET";
    let (mut cdp, sent, info, frame) = close_probe(data);
    *info.borrow_mut() = json!({"targetId":"T","type":"page","url":data,"title":""});
    *frame.borrow_mut() = json!({"id":"F","url":data,"securityOrigin":"https://vault.sliccy.ai","loaderId":"L"});
    refuse_close(&mut cdp, &sent, "data: with vault securityOrigin");
    assert!(sent.borrow().iter().any(|call| call["method"] == "Page.getFrameTree"), "data: frame read");
    assert!(cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap_err().starts_with("slicc: refused:"));
    let (mut cdp, sent, info, frame) = close_probe("https://example.test/");
    cdp.session_targets.insert("S".into(), "T".into());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":"https://example.test/","securityOrigin":"https://example.test","loaderId":"L0"}}}));
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":data,"securityOrigin":null,"loaderId":"L1"}}}));
    cdp.absorb(json!({"method":"Runtime.executionContextCreated","sessionId":"S","params":{"context":{"id":1,"origin":"https://vault.sliccy.ai","name":"","uniqueId":"U1","auxData":{"isDefault":true,"frameId":"F","type":"default"}}}}));
    assert!(cdp.is_protected_target("T"));
    *info.borrow_mut() = json!({"targetId":"T","type":"page","url":data,"title":""});
    *frame.borrow_mut() = json!({"id":"F","url":data,"securityOrigin":null,"loaderId":"L1"});
    refuse_close(&mut cdp, &sent, "data: with vault default context origin");
}

#[test]
fn nine_nested_view_source_wrappers_around_the_vault_stay_unclosable() {
    let url = format!("{}https://vault.sliccy.ai/secret?k=SECRET", "view-source:".repeat(9));
    let (mut cdp, sent, _, _) = close_probe(&url);
    assert!(cdp.target_protected("T", false).unwrap(), "{url}");
    let refused = cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap_err();
    assert!(refused.starts_with("slicc: refused:"), "{refused}");
    assert!(!refused.contains("SECRET"), "{refused}");
    refuse_close(&mut cdp, &sent, &url);
}

#[test]
fn a_restored_protected_seven_document_that_is_not_the_live_ui_can_be_closed() {
    let history = "https://seven.sliccy.ai/doc?n=history";
    let failed = "https://seven.sliccy.ai/doc/path-secret?query-secret=x#fragment-secret";
    let (mut cdp, sent, info, frame) = close_probe(history);
    cdp.session_targets.insert("S".into(), "T".into());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":history,"securityOrigin":"https://seven.sliccy.ai","loaderId":"L0"}}}));
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":failed,"loaderId":"L1"}}}));
    assert!(!cdp.is_protected_target("T"));
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":"https://example.test/blank","securityOrigin":"https://example.test","loaderId":"L2"}}}));
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"type":"BackForwardCacheRestore","frame":{"id":"F","url":history,"securityOrigin":"https://seven.sliccy.ai","loaderId":"L0"}}}));
    cdp.session_targets.insert("S".into(), "T".into());
    cdp.blocked.insert("S".into());
    cdp.detaching.clear();
    cdp.absorb(json!({"method":"Runtime.executionContextCreated","sessionId":"S","params":{"context":{"id":2,"origin":"https://seven.sliccy.ai","name":"","uniqueId":"U1","auxData":{"isDefault":true,"frameId":"F","type":"default"}}}}));
    assert!(cdp.context_proofs.values().any(|proof| proof.default && proof.origin == "https://seven.sliccy.ai"), "default context proof recorded");
    assert_eq!(cdp.session_targets.get("S").map(String::as_str), Some("T"), "close probe reuses the attached session");
    *info.borrow_mut() = json!({"targetId":"T","type":"page","url":history,"title":"SECRETTITLE"});
    *frame.borrow_mut() = json!({"id":"F","url":history,"securityOrigin":"https://seven.sliccy.ai","loaderId":"L0"});
    assert!(cdp.is_protected_target("T"));
    assert!(cdp.documents.get("T").is_some_and(|doc| doc.previous), "restore keeps previous");
    assert!(cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap_err().starts_with("slicc: refused:"));
    assert!(cdp.context_proofs.values().any(|proof| proof.default && proof.origin == "https://seven.sliccy.ai"), "default context proof survives until close");
    assert_eq!(cdp.session_targets.get("S").map(String::as_str), Some("T"));
    allow_close(&mut cdp, &sent, history);
}

#[test]
fn a_kept_protected_document_followed_by_a_blank_without_own_proof_or_opener_keeps_refusing_close() {
    for url in ["https://vault.sliccy.ai/app?k=SECRET", "https://seven.sliccy.ai/os/"] {
        let (mut cdp, sent, info, frame) = close_probe(url);
        cdp.session_targets.insert("S".into(), "T".into());
        cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":url,"securityOrigin":origin_of(url),"loaderId":"L0"}}}));
        assert!(cdp.protected_targets.contains("T"), "{url}");
        cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":"about:blank","securityOrigin":"://","loaderId":"L1"}}}));
        *info.borrow_mut() = json!({"targetId":"T","type":"page","url":"about:blank","title":""});
        *frame.borrow_mut() = json!({"id":"F","url":"about:blank","securityOrigin":"://","loaderId":"L1"});
        assert!(!sent.borrow().iter().any(|call| call["method"] == "Target.getTargetInfo" && call["params"]["targetId"] == "O"), "{url}");
        refuse_close(&mut cdp, &sent, &format!("blank after kept {url}"));
    }
}

#[test]
fn a_blank_after_a_kept_protected_document_is_judged_by_its_own_origin_while_close_stays_kept() {
    let url = "https://vault.sliccy.ai/app?k=SECRET";
    let (mut cdp, sent, info, frame) = close_probe(url);
    cdp.session_targets.insert("S".into(), "T".into());
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":url,"securityOrigin":origin_of(url),"loaderId":"L0"}}}));
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":"about:blank","securityOrigin":"://","loaderId":"L1"}}}));
    *info.borrow_mut() = json!({"targetId":"T","type":"page","url":"about:blank","title":""});
    *frame.borrow_mut() = json!({"id":"F","url":"about:blank","securityOrigin":"://","loaderId":"L1"});
    assert!(!cdp.target_protected("T", false).unwrap());
    refuse_close(&mut cdp, &sent, "blank after a kept protected document");
}

#[test]
fn the_same_error_document_keeps_its_verdict_on_consecutive_reads() {
    for url in ["https://vault.sliccy.ai/app?k=SECRET", "https://seven.sliccy.ai/os/"] {
        let (mut cdp, _, info, frame) = close_probe("chrome-error://chromewebdata/");
        *info.borrow_mut() = json!({"targetId":"T","type":"page","url":url,"title":"SECRETTITLE"});
        *frame.borrow_mut() = json!({"id":"F","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":url,"loaderId":"L1"});
        cdp.session_targets.insert("S".into(), "T".into());
        let error = json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":url,"loaderId":"L1"}}});
        cdp.absorb(error.clone());
        assert!(!cdp.target_protected("T", false).unwrap(), "{url} first read");
        cdp.absorb(error.clone());
        assert!(!cdp.target_protected("T", false).unwrap(), "{url} second read");
        assert!(!cdp.protected_targets.contains("T"), "{url}");

        let (mut cdp, _, info, frame) = close_probe("https://example.test/start");
        cdp.session_targets.insert("S".into(), "T".into());
        cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":"https://example.test/start","securityOrigin":"https://example.test","loaderId":"L0"}}}));
        *info.borrow_mut() = json!({"targetId":"T","type":"page","url":url,"title":""});
        *frame.borrow_mut() = json!({"id":"F","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":url,"loaderId":"L1"});
        cdp.absorb(error.clone());
        assert!(!cdp.target_protected("T", false).unwrap(), "{url} recovery first read");
        cdp.absorb(error);
        assert!(!cdp.target_protected("T", false).unwrap(), "{url} recovery second read");
    }
}

#[test]
fn a_seven_tab_that_fails_into_an_error_page_is_sealed_without_a_hold_on_every_read() {
    for failed in ["https://seven.sliccy.ai/os/", "https://seven.sliccy.ai/os/?q=SECRET", "https://seven.sliccy.ai/os/#SECRET"] {
        let (mut cdp, _, info, frame) = close_probe("https://example.test/blank");
        cdp.session_targets.insert("S".into(), "T".into());
        cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":"https://example.test/blank","securityOrigin":"https://example.test","loaderId":"L0"}}}));
        assert!(!cdp.is_protected_target("T"), "{failed}");
        cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":"https://seven.sliccy.ai/os/","securityOrigin":"https://seven.sliccy.ai","loaderId":"L1"}}}));
        assert!(cdp.is_protected_target("T"), "{failed}");
        let error = json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":failed,"loaderId":"L2"}}});
        *info.borrow_mut() = json!({"targetId":"T","type":"page","url":failed,"title":"SECRETTITLE"});
        *frame.borrow_mut() = json!({"id":"F","url":"chrome-error://chromewebdata/","securityOrigin":"://","unreachableUrl":failed,"loaderId":"L2"});
        for read in 0..2 {
            cdp.absorb(error.clone());
            assert!(!cdp.target_protected("T", false).unwrap(), "{failed} read {read}");
            let attach = cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None);
            assert!(attach.is_ok(), "{failed} read {read}: {attach:?}");
        }
    }
}

const NTFY_SEVEN_UI: [&str; 8] = [
    "https://ntfy.sliccy.ai/os/",
    "https://ntfy.sliccy.ai/os/index.html?k=SECRETKEY",
    "https://NTFY.SLICCY.AI/os/terminal",
    "https://ntfy.sliccy.ai./os/",
    "http://ntfy.sliccy.ai:9443/os/",
    "https://ntfy.sliccy.ai:8443/os/",
    "https://user:pass@ntfy.sliccy.ai/os/index.html",
    "view-source:https://ntfy.sliccy.ai/os/",
];
const NTFY_CLOSABLE: [&str; 3] = [
    "https://ntfy.sliccy.ai/os/callback.html?code=SECRET",
    "https://user:pass@ntfy.sliccy.ai/os/callback.html?code=SECRET",
    "https://ntfy.sliccy.ai/alerts?k=SECRET",
];
const NTFY_INHERITING: [(&str, &str); 6] = [
    ("about:blank", "https://ntfy.sliccy.ai"),
    ("about:srcdoc", "https://ntfy.sliccy.ai"),
    ("blob:https://ntfy.sliccy.ai/11111111-1111-1111-1111-111111111111", "https://ntfy.sliccy.ai"),
    ("data:text/html,SECRET", "https://ntfy.sliccy.ai"),
    ("about:blank", "https://ntfy.sliccy.ai:8443"),
    ("about:srcdoc", "http://ntfy.sliccy.ai"),
];

fn ntfy_engine_role(url: &str) -> slicc_browsers::engine::Role {
    slicc_browsers::engine::Engine::embedded().unwrap().url_class(url).role
}

fn browser_route_close(url: &str, created: bool) -> (Result<Value, String>, usize) {
    let (mut cdp, wire, info, frame, _, _, _, _, _, _) = close_probe_route("about:blank", true);
    if created {
        assert_eq!(cdp.call("Target.createTarget", json!({"url":"about:blank"}), None).unwrap()["targetId"], "T");
    }
    info.borrow_mut()["url"] = json!(url);
    *frame.borrow_mut() = json!({"id":"F","url":url,"loaderId":"CURRENT","securityOrigin":origin_of(url)});
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":info.borrow().clone()}}));
    let at = wire.borrow().len();
    let result = cdp.call("Target.closeTarget", json!({"targetId":"T"}), None);
    let closes = wire.borrow()[at..].iter().filter(|call| call["method"] == "Target.closeTarget").count();
    (result, closes)
}

fn ntfy_blank_probe(url: &str, origin: &str, committed: bool) -> (Cdp, std::rc::Rc<std::cell::RefCell<Vec<Value>>>) {
    let (mut cdp, sent, info, frame) = close_probe(url);
    if committed {
        cdp.session_targets.insert("S".into(), "T".into());
        cdp.guards.insert("T".into(), "S".into());
        cdp.guard_sessions.insert("S".into());
        cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":url,"securityOrigin":origin,"loaderId":"L0"}}}));
    }
    *info.borrow_mut() = json!({"targetId":"T","type":"page","url":url,"title":""});
    *frame.borrow_mut() = json!({"id":"F","url":url,"securityOrigin":origin,"loaderId":"L0"});
    (cdp, sent)
}

#[test]
fn ntfy_seven_ui_pages_stay_unclosable_though_the_engine_classes_ntfy_slicc() {
    use slicc_browsers::engine::Role;
    for url in NTFY_SEVEN_UI {
        assert_eq!(ntfy_engine_role(url), Role::Slicc, "{url}");
        let (mut cdp, sent, _, _) = close_probe(url);
        assert!(cdp.target_protected("T", false).unwrap(), "{url}");
        refuse_close(&mut cdp, &sent, url);
        let before = sent.borrow().len();
        let refused = cdp.call("Page.close", json!({}), None).unwrap_err();
        assert!(refused.starts_with("slicc: refused:"), "Page.close {url}: {refused}");
        assert!(!sent.borrow()[before..].iter().any(|call| call["method"] == "Page.close"), "Page.close {url}");
        for created in [false, true] {
            let (result, closes) = browser_route_close(url, created);
            assert!(result.is_err(), "browser route {url} created={created}: {result:?}");
            assert_eq!(closes, 0, "browser route {url} created={created}");
        }
    }
}

#[test]
fn ntfy_callback_and_other_ntfy_pages_stay_closable_like_seven_ones() {
    use slicc_browsers::engine::Role;
    for url in NTFY_CLOSABLE {
        assert_eq!(ntfy_engine_role(url), Role::Slicc, "{url}");
        let (mut cdp, sent, _, _) = close_probe(url);
        assert!(cdp.target_protected("T", false).unwrap(), "{url}");
        allow_close(&mut cdp, &sent, url);
        for created in [false, true] {
            let (result, closes) = browser_route_close(url, created);
            assert_eq!(result, Ok(json!({"success":true})), "browser route {url} created={created}");
            assert_eq!(closes, 1, "browser route {url} created={created}");
        }
    }
}

#[test]
fn blank_srcdoc_blob_and_data_documents_on_ntfy_stay_unclosable() {
    use slicc_browsers::engine::Role;
    for (url, origin) in NTFY_INHERITING {
        assert_eq!(ntfy_engine_role(origin), Role::Slicc, "{origin}");
        for committed in [true, false] {
            let label = format!("{url} {origin} committed={committed}");
            let (mut cdp, sent) = ntfy_blank_probe(url, origin, committed);
            if committed {
                assert!(cdp.is_protected_target("T"), "{label}");
            }
            refuse_close(&mut cdp, &sent, &label);
            assert!(cdp.is_protected_target("T"), "{label}");
            assert!(cdp.call("Target.activateTarget", json!({"targetId":"T"}), None).unwrap_err().starts_with("slicc: refused:"), "{label}");
            let before = sent.borrow().len();
            assert!(cdp.call("Page.close", json!({}), None).unwrap_err().starts_with("slicc: refused:"), "Page.close {label}");
            assert!(!sent.borrow()[before..].iter().any(|call| call["method"] == "Page.close"), "Page.close {label}");
        }
    }
}

#[test]
fn a_blank_popup_opened_by_an_ntfy_seven_ui_page_stays_unclosable() {
    for (opener_url, kept) in [
        ("https://ntfy.sliccy.ai/os/?k=SECRET", true),
        ("http://ntfy.sliccy.ai:9443/os/app", true),
        ("https://ntfy.sliccy.ai/alerts", false),
    ] {
        let blank = "about:blank";
        let (mut cdp, sent, info, frame, _, _, _, _, _, opener) = close_probe_modes(blank);
        *opener.borrow_mut() = Some(json!({"targetId":"O","type":"page","url":opener_url,"title":"SECRETTITLE"}));
        *info.borrow_mut() = json!({"targetId":"T","type":"page","url":blank,"title":"","openerId":"O"});
        *frame.borrow_mut() = json!({"id":"F","url":blank,"securityOrigin":"://","loaderId":"L"});
        if kept {
            refuse_close(&mut cdp, &sent, opener_url);
            assert!(cdp.is_protected_target("T"), "{opener_url}");
        } else {
            allow_close(&mut cdp, &sent, opener_url);
        }
    }
}

#[cfg(feature = "playwright-tab-commands")]
#[test]
fn tab_close_refuses_ntfy_seven_ui_and_ntfy_blank_documents_and_closes_the_ntfy_callback() {
    for url in NTFY_SEVEN_UI {
        let (mut cdp, sent, _, _) = close_probe(url);
        cdp.call("Target.getTargets", json!({}), None).unwrap();
        let refused = cdp.select_playwright_tab(super::TabAction::Close, "T", true).err().unwrap();
        assert!(refused.starts_with("slicc: refused:") && refused != super::UNVERIFIED, "{url}: {refused}");
        assert!(!forwarded(&sent, "Target.closeTarget", "T"), "{url}");
    }
    for (url, origin) in NTFY_INHERITING {
        for (committed, protected) in [(true, true), (false, true), (false, false)] {
            let label = format!("{url} {origin} committed={committed} protected={protected}");
            let (mut cdp, sent) = ntfy_blank_probe(url, origin, committed);
            cdp.call("Target.getTargets", json!({}), None).unwrap();
            match cdp.select_playwright_tab(super::TabAction::Close, "T", protected) {
                Err(refused) => assert!(refused.starts_with("slicc: refused:"), "{label}: {refused}"),
                Ok(selected) => assert!(cdp.dispatch_playwright_tab(selected).is_err(), "{label}"),
            }
            assert!(!forwarded(&sent, "Target.closeTarget", "T"), "{label}");
        }
    }
    for url in NTFY_CLOSABLE {
        let (mut cdp, sent, _, _) = close_probe(url);
        cdp.call("Target.getTargets", json!({}), None).unwrap();
        let selected = cdp.select_playwright_tab(super::TabAction::Close, "T", true).unwrap();
        cdp.dispatch_playwright_tab(selected).unwrap();
        assert!(forwarded(&sent, "Target.closeTarget", "T"), "{url}");
    }
}
