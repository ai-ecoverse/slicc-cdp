#[derive(Clone)]
struct ChildFrame {
    id: String,
    loader: String,
    url: String,
    parent: Option<String>,
}

#[derive(Clone)]
struct ChildTarget {
    kind: String,
    url: String,
    frames: Vec<ChildFrame>,
    parent_frame: Option<String>,
    owner: Option<String>,
    unnamed: bool,
}

#[derive(Clone, Default)]
struct ChildSession {
    target: String,
    parent: Option<String>,
    auto: bool,
    wait: bool,
    page: bool,
    runtime: bool,
}

#[derive(Default)]
struct ChildBrowser {
    targets: std::collections::BTreeMap<String, ChildTarget>,
    sessions: std::collections::BTreeMap<String, ChildSession>,
    discover: bool,
    discover_filter: Vec<Value>,
    reported: std::collections::BTreeSet<String>,
    inbox: VecDeque<Value>,
    wire: Vec<Value>,
    next: u64,
    loaders: u64,
    contexts: u64,
    named_elsewhere: bool,
}

const CHILD_PROTECTED: &str = "https://vault.example";
const CHILD_ORDINARY: &str = "https://ordinary.example";

fn child_default_filter() -> Vec<Value> {
    vec![json!({"type":"browser","exclude":true}), json!({"type":"tab","exclude":true}), json!({})]
}

fn child_filter_matches(filter: &[Value], kind: &str) -> bool {
    for entry in filter {
        if entry.get("type").and_then(Value::as_str).is_none_or(|wanted| wanted == kind) {
            return entry.get("exclude").and_then(Value::as_bool) != Some(true);
        }
    }
    false
}

fn child_origin(url: &str) -> String {
    if url.starts_with("about:") || url.is_empty() { return "://".into() }
    url::Url::parse(url).unwrap().origin().ascii_serialization()
}

impl ChildBrowser {
    fn info(&self, id: &str) -> Value {
        let target = &self.targets[id];
        let attached = self.sessions.values().any(|s| s.target == id);
        let url = if target.unnamed { "" } else { target.url.as_str() };
        let mut info = json!({"targetId":id,"type":target.kind,"title":url,"url":url,"attached":attached,"canAccessOpener":false,"browserContextId":"CTX"});
        if let Some(parent) = &target.parent_frame { info["parentFrameId"] = json!(parent); }
        if target.kind == "worker" {
            if let Some(owner) = &target.owner { info["parentId"] = json!(owner); info["parentFrameId"] = json!(owner); }
        }
        info
    }

    fn tree(&self, id: &str) -> Value {
        fn node(frames: &[ChildFrame], frame: &ChildFrame) -> Value {
            let mut out = json!({"id":frame.id,"loaderId":frame.loader,"url":frame.url,"securityOrigin":child_origin(&frame.url),"mimeType":"text/html"});
            if let Some(parent) = &frame.parent { out["parentId"] = json!(parent); }
            let kids: Vec<Value> = frames.iter().filter(|child| child.parent.as_deref() == Some(&frame.id)).map(|child| node(frames, child)).collect();
            if kids.is_empty() { json!({"frame":out}) } else { json!({"frame":out,"childFrames":kids}) }
        }
        let target = &self.targets[id];
        json!({"frameTree":node(&target.frames, &target.frames[0])})
    }

    fn emit(&mut self, session: Option<&str>, method: &str, params: Value) {
        let mut value = json!({"method":method,"params":params});
        if let Some(session) = session { value["sessionId"] = json!(session); }
        self.inbox.push_back(value);
    }

    fn context(&mut self, session: &str, frame: Option<&str>, url: &str) {
        self.contexts += 1;
        let id = self.contexts;
        let aux = frame.map_or(json!({}), |frame| json!({"frameId":frame,"isDefault":true,"type":"default"}));
        self.emit(Some(session), "Runtime.executionContextCreated", json!({"context":{"id":id,"uniqueId":format!("u{id}"),"origin":child_origin(url),"name":"","auxData":aux}}));
    }

    fn sessions_of(&self, target: &str) -> Vec<(String, ChildSession)> {
        self.sessions.iter().filter(|(_, s)| s.target == target).map(|(k, s)| (k.clone(), s.clone())).collect()
    }

    fn attach_child(&mut self, parent: &str, kid: &str) -> String {
        let wait = self.sessions[parent].wait;
        self.next += 1;
        let session = format!("SESS{}", self.next);
        self.sessions.insert(session.clone(), ChildSession { target: kid.into(), parent: Some(parent.into()), ..Default::default() });
        let info = self.info(kid);
        self.emit(Some(parent), "Target.attachedToTarget", json!({"sessionId":session,"targetInfo":info,"waitingForDebugger":wait}));
        session
    }

    fn reply(&mut self, call: &Value) {
        let session = call["sessionId"].as_str().map(str::to_string);
        let params = &call["params"];
        let answer = |browser: &mut ChildBrowser, body: Value| {
            let mut value = json!({"id":call["id"]});
            if body.get("code").is_some() { value["error"] = body } else { value["result"] = body }
            if let Some(session) = &session { value["sessionId"] = json!(session); }
            browser.inbox.push_back(value);
        };
        if session.as_ref().is_some_and(|s| !self.sessions.contains_key(s)) {
            return answer(self, json!({"code":-32001,"message":"Session with given id not found."}));
        }
        let own = session.as_ref().map(|s| self.sessions[s].target.clone());
        let worker = own.as_ref().is_some_and(|t| self.targets.get(t).is_some_and(|t| t.kind == "worker"));
        match call["method"].as_str().unwrap_or("") {
            "Target.getTargets" => {
                let filter = params.get("filter").and_then(Value::as_array).cloned().unwrap_or_else(child_default_filter);
                let infos: Vec<Value> = self.targets.keys().map(|id| self.info(id)).filter(|info| child_filter_matches(&filter, info["type"].as_str().unwrap_or(""))).collect();
                answer(self, json!({"targetInfos":infos}))
            }
            "Target.getTargetInfo" => match params["targetId"].as_str().map(str::to_string).or(own) {
                Some(id) if self.targets.contains_key(&id) => { let info = self.info(&id); answer(self, json!({"targetInfo":info})) }
                None => answer(self, json!({"targetInfo":{"targetId":"BROWSER","type":"browser","title":"","url":"","attached":true,"canAccessOpener":false}})),
                _ => answer(self, json!({"code":-32602,"message":"No target with given id found"})),
            },
            "Target.setDiscoverTargets" => {
                let filter = params.get("filter").and_then(Value::as_array).cloned();
                if params["discover"] != true && filter.as_ref().is_some_and(|entries| !entries.is_empty()) {
                    return answer(self, json!({"code":-32602,"message":"Filter should not be present with `discover` is off"}));
                }
                self.discover = params["discover"] == true;
                self.discover_filter = filter.unwrap_or_else(child_default_filter);
                if !self.discover { self.reported.clear(); }
                for id in self.targets.keys().cloned().collect::<Vec<_>>() { self.announce(&id); }
                answer(self, json!({}));
            }
            "Target.attachToTarget" => {
                let id = params["targetId"].as_str().unwrap_or("").to_string();
                if !self.targets.contains_key(&id) { return answer(self, json!({"code":-32602,"message":"No target with given id found"})) }
                self.next += 1;
                let child = format!("SESS{}", self.next);
                self.sessions.insert(child.clone(), ChildSession { target: id.clone(), ..Default::default() });
                let info = self.info(&id);
                self.emit(session.as_deref(), "Target.attachedToTarget", json!({"sessionId":child,"targetInfo":info,"waitingForDebugger":false}));
                answer(self, json!({"sessionId":child}))
            }
            "Target.detachFromTarget" => {
                let child = params["sessionId"].as_str().unwrap_or("").to_string();
                match self.sessions.remove(&child) {
                    Some(gone) => {
                        answer(self, json!({}));
                        self.emit(gone.parent.as_deref(), "Target.detachedFromTarget", json!({"sessionId":child,"targetId":gone.target}));
                    }
                    None => answer(self, json!({"code":-32602,"message":"No session with given id"})),
                }
            }
            "Target.setAutoAttach" => {
                let Some(s) = session.clone() else { return answer(self, json!({})) };
                let auto = params["autoAttach"] == true;
                let entry = self.sessions.get_mut(&s).unwrap();
                entry.auto = auto;
                entry.wait = params["waitForDebuggerOnStart"] == true;
                answer(self, json!({}));
                if auto {
                    let target = self.sessions[&s].target.clone();
                    let kids: Vec<String> = self.targets.iter().filter(|(_, t)| t.owner.as_deref() == Some(&target)).map(|(id, _)| id.clone()).collect();
                    for kid in kids { self.attach_child(&s, &kid); }
                }
            }
            "Network.enable" if worker => {
                answer(self, json!({}));
                self.emit(session.as_deref(), "Network.requestWillBeSent", json!({"requestId":"WR1","loaderId":"","documentURL":"","request":{"url":"https://api.ordinary.example/collect?n=WORKER-DATA","method":"GET","headers":{}},"timestamp":1.0,"wallTime":1.0,"initiator":{"type":"script"},"type":"Fetch"}));
            }
            "Page.enable" => { self.sessions.get_mut(session.as_ref().unwrap()).unwrap().page = true; answer(self, json!({})) }
            "Runtime.enable" => {
                let s = session.clone().unwrap();
                self.sessions.get_mut(&s).unwrap().runtime = true;
                let target = self.targets[&self.sessions[&s].target].clone();
                if target.kind == "worker" { self.context(&s, None, ""); }
                for frame in target.frames { self.context(&s, Some(&frame.id), &frame.url); }
                answer(self, json!({}))
            }
            "Page.getFrameTree" | "Page.getResourceTree" => {
                if worker { return answer(self, json!({"code":-32601,"message":"method not found"})) }
                let tree = self.tree(&own.unwrap());
                answer(self, tree)
            }
            "Runtime.evaluate" => {
                let value = if worker { "WORKER-DATA" } else if params["expression"] == "document.readyState" { "complete" } else { "page" };
                answer(self, json!({"result":{"type":"string","value":value}}))
            }
            _ => answer(self, json!({})),
        }
    }

    fn add_page(&mut self, id: &str, url: &str) {
        self.loaders += 1;
        let frame = ChildFrame { id: id.into(), loader: format!("L{}", self.loaders), url: url.into(), parent: None };
        self.targets.insert(id.into(), ChildTarget { kind: "page".into(), url: url.into(), frames: vec![frame], parent_frame: None, owner: None, unnamed: false });
    }

    fn navigate(&mut self, target: &str, frame: &str, url: &str) {
        self.loaders += 1;
        let loader = format!("L{}", self.loaders);
        let entry = self.targets.get_mut(target).unwrap();
        let root = entry.frames[0].id == frame;
        let found = entry.frames.iter_mut().find(|f| f.id == frame).unwrap();
        found.url = url.into();
        found.loader = loader.clone();
        let parent = found.parent.clone();
        if root { entry.url = url.into(); }
        for (s, state) in self.sessions_of(target) {
            if state.runtime && root { self.emit(Some(&s), "Runtime.executionContextsCleared", json!({})); }
            if state.page {
                let mut committed = json!({"id":frame,"loaderId":loader,"url":url,"securityOrigin":child_origin(url),"mimeType":"text/html"});
                if let Some(parent) = &parent { committed["parentId"] = json!(parent); }
                self.emit(Some(&s), "Page.frameNavigated", json!({"frame":committed,"type":"Navigation"}));
            }
            if state.runtime { self.context(&s, Some(frame), url); }
        }
        if root { self.info_changed(target); }
        for (s, state) in self.sessions_of(target) {
            if state.page {
                self.emit(Some(&s), "Page.domContentEventFired", json!({"timestamp":1.0}));
                self.emit(Some(&s), "Page.loadEventFired", json!({"timestamp":1.0}));
                self.emit(Some(&s), "Page.frameStoppedLoading", json!({"frameId":frame}));
            }
        }
    }

    fn add_oopif(&mut self, page: &str, id: &str, url: &str) {
        self.loaders += 1;
        let frame = ChildFrame { id: id.into(), loader: format!("L{}", self.loaders), url: url.into(), parent: Some(page.into()) };
        for (s, state) in self.sessions_of(page) {
            if state.page { self.emit(Some(&s), "Page.frameAttached", json!({"frameId":id,"parentFrameId":page})); }
        }
        self.targets.insert(id.into(), ChildTarget { kind: "iframe".into(), url: url.into(), frames: vec![frame], parent_frame: Some(page.into()), owner: Some(page.into()), unnamed: false });
        self.announce(id);
        for (s, state) in self.sessions_of(page) {
            if state.auto { self.attach_child(&s, id); }
        }
    }

    fn spawn_worker(&mut self, owner: &str, url: &str) -> Vec<String> {
        self.spawn("worker", owner, url)
    }

    fn destroy(&mut self, id: &str) {
        self.targets.remove(id);
        if self.reported.remove(id) { self.emit(None, "Target.targetDestroyed", json!({"targetId":id})); }
    }

    fn announce(&mut self, id: &str) {
        let info = self.info(id);
        if self.discover && child_filter_matches(&self.discover_filter, info["type"].as_str().unwrap_or("")) && self.reported.insert(id.to_string()) {
            self.emit(None, "Target.targetCreated", json!({"targetInfo":info}));
        }
    }

    fn info_changed(&mut self, id: &str) {
        if self.reported.contains(id) { let info = self.info(id); self.emit(None, "Target.targetInfoChanged", json!({"targetInfo":info})); }
    }

    fn rename(&mut self, id: &str, url: &str) {
        self.targets.get_mut(id).unwrap().url = url.into();
        self.info_changed(id);
    }

    fn add_target(&mut self, id: &str, kind: &str, url: &str, owner: Option<&str>) {
        self.targets.insert(id.into(), ChildTarget { kind: kind.into(), url: url.into(), frames: vec![], parent_frame: None, owner: owner.map(str::to_string), unnamed: false });
        self.announce(id);
    }

    fn spawn(&mut self, kind: &str, owner: &str, url: &str) -> Vec<String> {
        let dedicated = kind == "worker";
        self.targets.insert("W".into(), ChildTarget { kind: kind.into(), url: url.into(), frames: vec![], parent_frame: None, owner: Some(owner.into()), unnamed: dedicated });
        self.announce("W");
        let mut delivered = vec![];
        if dedicated && self.named_elsewhere {
            self.targets.get_mut("W").unwrap().unnamed = false;
            self.info_changed("W");
        }
        for (s, state) in self.sessions_of(owner) {
            if state.auto {
                if dedicated && self.targets["W"].unnamed {
                    self.targets.get_mut("W").unwrap().unnamed = false;
                    self.info_changed("W");
                }
                delivered.push(self.attach_child(&s, "W"));
            }
        }
        delivered
    }
}

struct ChildWire(std::rc::Rc<std::cell::RefCell<ChildBrowser>>);

impl Transport for ChildWire {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(text).unwrap();
        let mut browser = self.0.borrow_mut();
        browser.wire.push(call.clone());
        browser.reply(&call);
        Ok(())
    }

    fn recv_text(&mut self, deadline: Instant) -> Result<Option<String>, String> {
        if let Some(value) = self.0.borrow_mut().inbox.pop_front() { return Ok(Some(value.to_string())) }
        let now = Instant::now();
        if deadline > now { std::thread::sleep((deadline - now).min(Duration::from_millis(2))); }
        Ok(self.0.borrow_mut().inbox.pop_front().map(|value| value.to_string()))
    }
}

type ChildShared = std::rc::Rc<std::cell::RefCell<ChildBrowser>>;

fn child_pump(cdp: &mut Cdp, ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end { let _ = cdp.pump(Instant::now() + Duration::from_millis(5)); }
}

fn child_subscribed() -> (ChildShared, Cdp, String) {
    let browser: ChildShared = std::rc::Rc::new(std::cell::RefCell::new(ChildBrowser::default()));
    browser.borrow_mut().add_page("P", "about:blank");
    let mut cdp = Cdp::from_transport(Box::new(ChildWire(browser.clone())));
    cdp.protect_origins(&[CHILD_PROTECTED]);
    let session = cdp.call("Target.attachToTarget", json!({"targetId":"P","flatten":true}), None).unwrap()["sessionId"].as_str().unwrap().to_string();
    cdp.call("Target.setAutoAttach", json!({"autoAttach":true,"waitForDebuggerOnStart":true,"flatten":true,"filter":[{}]}), Some(&session)).unwrap();
    child_pump(&mut cdp, 30);
    (browser, cdp, session)
}

fn child_worker_urls() -> [String; 3] {
    [format!("{CHILD_ORDINARY}/worker.js"), "data:text/javascript,postMessage(1)".into(), String::new()]
}

fn child_admitted(cdp: &mut Cdp, browser: &ChildShared, delivered: &[String], url: &str, label: &str) {
    child_pump(cdp, 60);
    assert_eq!(delivered.len(), 1, "{label}");
    let child = &delivered[0];
    let shown = cdp.events().iter().find(|e| e["method"] == "Target.attachedToTarget" && e["params"]["sessionId"] == child.as_str()).cloned();
    assert!(shown.as_ref().is_some_and(|e| e["params"]["targetInfo"]["url"] == url && e["params"]["targetInfo"]["targetId"] == "W"), "{label}: {:?}", cdp.events());
    let from = browser.borrow().wire.len();
    cdp.call("Runtime.runIfWaitingForDebugger", json!({}), Some(child)).unwrap();
    cdp.call_enable("Network.enable", json!({}), Some(child)).unwrap();
    child_pump(cdp, 30);
    let reached: Vec<_> = browser.borrow().wire[from..].iter().filter(|c| c["sessionId"] == child.as_str()).map(|c| c["method"].clone()).collect();
    assert_eq!(reached, vec![json!("Runtime.runIfWaitingForDebugger"), json!("Network.enable")], "{label}");
    assert!(cdp.events().iter().any(|e| e["sessionId"] == child.as_str() && e.to_string().contains("WORKER-DATA")), "{label}");
    assert!(!browser.borrow().wire.iter().any(|c| c["method"] == "Target.detachFromTarget" && c["params"]["sessionId"] == child.as_str()), "{label}");
    let attach = cdp.call("Target.attachToTarget", json!({"targetId":"W","flatten":true}), None);
    assert!(attach.is_ok(), "{label}: {attach:?}");
    let info = cdp.call("Target.getTargetInfo", json!({"targetId":"W"}), None).unwrap();
    assert_eq!(info["targetInfo"]["url"], url, "{label}");
}

fn child_detached(cdp: &mut Cdp, browser: &ChildShared, session: &str, delivered: &[String], label: &str) {
    child_pump(cdp, 60);
    assert_eq!(delivered.len(), 1, "{label}");
    assert!(cdp.session_blocked(session), "{label}");
    let child = &delivered[0];
    assert!(cdp.session_blocked(child), "{label}");
    assert!(!cdp.events().iter().any(|e| e.to_string().contains(&format!("\"{child}\""))), "{label}");
    assert!(browser.borrow().wire.iter().any(|c| c["method"] == "Target.detachFromTarget" && c["params"]["sessionId"] == child.as_str()), "{label}: {:?}", browser.borrow().wire);
    assert!(!browser.borrow().sessions.contains_key(child), "{label}");
    let from = browser.borrow().wire.len();
    assert!(cdp.call("Runtime.runIfWaitingForDebugger", json!({}), Some(child)).is_err(), "{label}");
    assert!(cdp.call_enable("Network.enable", json!({}), Some(child)).is_err(), "{label}");
    assert!(!browser.borrow().wire[from..].iter().any(|c| c["sessionId"] == child.as_str()), "{label}");
}

#[test]
fn a_worker_attach_dropped_on_a_cut_session_detaches_its_child() {
    for url in child_worker_urls() {
        let (browser, mut cdp, session) = child_subscribed();
        browser.borrow_mut().navigate("P", "P", &format!("{CHILD_PROTECTED}/doc"));
        let delivered = browser.borrow_mut().spawn_worker("P", &url);
        child_detached(&mut cdp, &browser, &session, &delivered, &format!("worker {url:?}"));
    }
}

#[test]
fn an_iframe_attach_dropped_on_a_cut_session_detaches_its_child() {
    let (browser, mut cdp, session) = child_subscribed();
    browser.borrow_mut().navigate("P", "P", &format!("{CHILD_PROTECTED}/doc"));
    browser.borrow_mut().add_oopif("P", "I1", "https://other.example/frame");
    let delivered: Vec<String> = browser.borrow().sessions.iter().filter(|(_, s)| s.target == "I1").map(|(id, _)| id.clone()).collect();
    child_detached(&mut cdp, &browser, &session, &delivered, "iframe");
}

#[test]
fn an_ordinary_iframe_attach_keeps_its_session() {
    let (browser, mut cdp, session) = child_subscribed();
    browser.borrow_mut().navigate("P", "P", &format!("{CHILD_ORDINARY}/doc"));
    child_pump(&mut cdp, 60);
    browser.borrow_mut().add_oopif("P", "I1", "https://other.example/frame");
    child_pump(&mut cdp, 60);
    let child = browser.borrow().sessions.iter().find(|(_, s)| s.target == "I1" && s.parent.as_deref() == Some(session.as_str())).map(|(id, _)| id.clone()).unwrap();
    assert!(cdp.events().iter().any(|e| e["method"] == "Target.attachedToTarget" && e["params"]["sessionId"] == child.as_str()), "{:?}", cdp.events());
    assert!(!cdp.session_blocked(&child));
    assert!(!browser.borrow().wire.iter().any(|c| c["method"] == "Target.detachFromTarget" && c["params"]["sessionId"] == child.as_str()));
    let from = browser.borrow().wire.len();
    cdp.call("Runtime.runIfWaitingForDebugger", json!({}), Some(&child)).unwrap();
    assert!(browser.borrow().wire[from..].iter().any(|c| c["sessionId"] == child.as_str() && c["method"] == "Runtime.runIfWaitingForDebugger"));
}

#[test]
fn ordinary_workers_keep_their_attach_and_events() {
    for url in child_worker_urls() {
        let (browser, mut cdp, _) = child_subscribed();
        browser.borrow_mut().navigate("P", "P", &format!("{CHILD_ORDINARY}/doc"));
        child_pump(&mut cdp, 60);
        let delivered = browser.borrow_mut().spawn_worker("P", &url);
        child_admitted(&mut cdp, &browser, &delivered, &url, &format!("ordinary {url:?}"));
    }
}

fn worker_shown(cdp: &Cdp, from: usize) -> Vec<Value> {
    cdp.events()[from..].iter().filter(|e| e.pointer("/params/targetInfo/targetId") == Some(&json!("W")) || e.pointer("/params/targetId") == Some(&json!("W"))).cloned().collect()
}

#[test]
fn protected_workers_are_left_out_of_listing_and_discovery() {
    for kind in ["worker", "shared_worker", "service_worker"] {
        let (browser, mut cdp, _) = child_subscribed();
        browser.borrow_mut().named_elsewhere = true;
        let creator = if kind == "worker" { CHILD_PROTECTED } else { CHILD_ORDINARY };
        browser.borrow_mut().navigate("P", "P", &format!("{creator}/doc"));
        child_pump(&mut cdp, 60);
        let from = cdp.events().len();
        let delivered = browser.borrow_mut().spawn(kind, "P", &format!("{CHILD_PROTECTED}/worker.js?n=1"));
        child_pump(&mut cdp, 60);
        for child in &delivered {
            assert!(browser.borrow().wire.iter().any(|c| c["method"] == "Target.detachFromTarget" && c["params"]["sessionId"] == child.as_str()), "{kind}: {child}");
            assert!(!browser.borrow().sessions.contains_key(child), "{kind}: {child}");
        }
        let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
        assert!(!listed["targetInfos"].as_array().unwrap().iter().any(|i| i["targetId"] == "W"), "{kind}: {listed}");
        assert!(listed["targetInfos"].as_array().unwrap().iter().any(|i| i["targetId"] == "P"), "{kind}: {listed}");
        let info = cdp.call("Target.getTargetInfo", json!({"targetId":"W"}), None);
        assert!(info.as_ref().is_err_and(|e| e.starts_with("slicc: refused:")), "{kind}: {info:?}");
        let attach = cdp.call("Target.attachToTarget", json!({"targetId":"W","flatten":true}), None);
        assert!(attach.as_ref().is_err_and(|e| e.starts_with("slicc: refused:")), "{kind}: {attach:?}");
        browser.borrow_mut().destroy("W");
        child_pump(&mut cdp, 60);
        assert_eq!(worker_shown(&cdp, from), Vec::<Value>::new(), "{kind}");
    }
}

#[test]
fn data_and_empty_workers_of_a_protected_page_stay_listed() {
    for url in ["data:text/javascript,postMessage(1)", ""] {
        let (browser, mut cdp, _) = child_subscribed();
        browser.borrow_mut().navigate("P", "P", &format!("{CHILD_PROTECTED}/doc"));
        child_pump(&mut cdp, 60);
        let from = cdp.events().len();
        browser.borrow_mut().spawn("worker", "P", url);
        child_pump(&mut cdp, 60);
        assert_eq!(worker_shown(&cdp, from), Vec::<Value>::new(), "{url:?}");
        let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
        assert!(listed["targetInfos"].as_array().unwrap().iter().any(|i| i["targetId"] == "W" && i["url"] == ""), "{url:?}: {listed}");
        let info = cdp.call("Target.getTargetInfo", json!({"targetId":"W"}), None).unwrap();
        assert_eq!(info["targetInfo"]["url"], "");
        let session = cdp.call("Target.attachToTarget", json!({"targetId":"W","flatten":true}), None).expect(url)["sessionId"].as_str().unwrap().to_string();
        cdp.call_enable("Network.enable", json!({}), Some(&session)).unwrap();
        child_pump(&mut cdp, 30);
        assert!(cdp.events().iter().any(|e| e["sessionId"] == session.as_str() && e.to_string().contains("WORKER-DATA")), "{url:?}");
        browser.borrow_mut().destroy("W");
        child_pump(&mut cdp, 60);
        let discovery: Vec<Value> = worker_shown(&cdp, from).into_iter().filter(|e| matches!(e["method"].as_str(), Some("Target.targetCreated" | "Target.targetInfoChanged" | "Target.targetDestroyed"))).collect();
        assert_eq!(discovery, Vec::<Value>::new(), "{url:?}");
    }
}

#[test]
fn a_data_worker_of_a_protected_page_is_announced_once_chrome_names_it() {
    let url = "data:text/javascript,postMessage(1)";
    let (browser, mut cdp, _) = child_subscribed();
    browser.borrow_mut().named_elsewhere = true;
    browser.borrow_mut().navigate("P", "P", &format!("{CHILD_PROTECTED}/doc"));
    child_pump(&mut cdp, 60);
    let from = cdp.events().len();
    browser.borrow_mut().spawn("worker", "P", url);
    child_pump(&mut cdp, 60);
    let shown = worker_shown(&cdp, from);
    assert_eq!(shown.iter().filter(|e| e["method"] == "Target.targetCreated").count(), 1, "{shown:?}");
    assert_eq!(shown.iter().find(|e| e["method"] == "Target.targetCreated").unwrap()["params"]["targetInfo"]["url"], url);
    assert!(shown.iter().all(|e| e["params"]["targetInfo"]["url"] != ""), "{shown:?}");
    let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
    assert!(listed["targetInfos"].as_array().unwrap().iter().any(|i| i["targetId"] == "W" && i["url"] == url), "{listed}");
    assert!(cdp.call("Target.attachToTarget", json!({"targetId":"W","flatten":true}), None).is_ok());
    browser.borrow_mut().destroy("W");
    child_pump(&mut cdp, 60);
    assert!(worker_shown(&cdp, from).iter().any(|e| e["method"] == "Target.targetDestroyed"));
}

#[test]
fn a_protected_dedicated_worker_is_never_announced_even_once_chrome_names_it() {
    let (browser, mut cdp, _) = child_subscribed();
    browser.borrow_mut().named_elsewhere = true;
    browser.borrow_mut().navigate("P", "P", &format!("{CHILD_PROTECTED}/doc"));
    child_pump(&mut cdp, 60);
    let from = cdp.events().len();
    browser.borrow_mut().spawn("worker", "P", &format!("{CHILD_PROTECTED}/worker.js?n=1"));
    child_pump(&mut cdp, 60);
    browser.borrow_mut().rename("W", &format!("{CHILD_PROTECTED}/worker.js?n=2"));
    child_pump(&mut cdp, 60);
    browser.borrow_mut().destroy("W");
    child_pump(&mut cdp, 60);
    assert_eq!(worker_shown(&cdp, from), Vec::<Value>::new());
    assert!(!cdp.events()[from..].iter().any(|e| e.to_string().contains("vault.example/worker.js")));
}

#[test]
fn ordinary_workers_stay_listed_and_discovered() {
    for kind in ["worker", "shared_worker", "service_worker"] {
        for url in child_worker_urls() {
            let (browser, mut cdp, _) = child_subscribed();
            browser.borrow_mut().navigate("P", "P", &format!("{CHILD_ORDINARY}/doc"));
            child_pump(&mut cdp, 60);
            let from = cdp.events().len();
            browser.borrow_mut().spawn(kind, "P", &url);
            child_pump(&mut cdp, 60);
            let shown = worker_shown(&cdp, from);
            assert_eq!(shown.iter().filter(|e| e["method"] == "Target.targetCreated").count(), 1, "{kind} {url:?}: {shown:?}");
            assert!(shown.iter().any(|e| e["method"] == "Target.targetCreated" && e["params"]["targetInfo"]["url"] == url.as_str()) || shown.iter().any(|e| e["method"] == "Target.targetInfoChanged" && e["params"]["targetInfo"]["url"] == url.as_str()), "{kind} {url:?}: {shown:?}");
            let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
            assert!(listed["targetInfos"].as_array().unwrap().iter().any(|i| i["targetId"] == "W" && i["url"] == url.as_str()), "{kind} {url:?}: {listed}");
            assert_eq!(cdp.call("Target.getTargetInfo", json!({"targetId":"W"}), None).unwrap()["targetInfo"]["url"], url.as_str());
            assert!(cdp.call("Target.attachToTarget", json!({"targetId":"W","flatten":true}), None).is_ok(), "{kind} {url:?}");
            browser.borrow_mut().destroy("W");
            child_pump(&mut cdp, 60);
            assert!(worker_shown(&cdp, from).iter().any(|e| e["method"] == "Target.targetDestroyed"), "{kind} {url:?}");
        }
    }
}
