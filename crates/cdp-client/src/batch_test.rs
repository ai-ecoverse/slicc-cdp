use crate::cdp::{Cdp, Transport, BATCH_LIMIT, PAGE_CHANGED};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

const UNSEEN: &str =
    "slicc: refused: that execution context or object is not exposed to browser automation\n";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Twist {
    None,
    Protected,
    ProtectedRoundTrip,
    SilentProtectedRoundTrip,
    ProtectedChild,
    ProtectedErrorPage,
    UnknownErrorPage,
    Reverted,
    Error,
    ContextLost,
    ContextNav,
    NodeNav,
    RevertedError,
    StartedError,
    StartedAfterError,
    LoaderAfterError,
    DetachedWithLoaderAfterError,
    DetachedDuringFrameRead,
    FragmentAfterError,
    AlreadyNavigating,
    ProtectedError,
    Disconnect,
    Silent,
    SilentNav,
    SilentPrivateCommit,
    SilentFragment,
    SilentUnknownFrame,
    SilentExtension,
    SilentStart,
    SilentUnverified,
    SilentProtectedStart,
    SilentProtectedInfo,
    SilentProtectedErrorPage,
    SilentUnknownErrorPage,
    DeadlineAfterNav,
    Commit,
    CommitThenDetach,
    UnknownFrame,
    EpochOnly,
    BetweenChunks,
}

struct Page {
    sent: Rc<RefCell<Vec<Value>>>,
    incoming: VecDeque<Value>,
    objects: usize,
    twist: Twist,
    described: usize,
    closed: bool,
    url: String,
    sessions: Vec<String>,
    pending: Option<Value>,
    later: Vec<Value>,
    detach_on_frame_read: Option<String>,
    loader: String,
    fired: bool,
    delay: Option<Duration>,
}

impl Page {
    fn info(&self) -> Value {
        json!({"targetId":"T","type":"page","url":self.url,"title":"","attached":true,"browserContextId":"CTX"})
    }

    fn started(&mut self, later: bool) {
        for session in self.sessions.clone() {
            let url = if self.twist == Twist::SilentProtectedStart { "https://seven.sliccy.ai/" } else { "https://other.test/" };
            let event = json!({"method":"Page.frameStartedNavigating","sessionId":session,"params":{"frameId":"T","url":url,"navigationType":"differentDocument"}});
            if later { self.later.push(event) } else { self.incoming.push_back(event) }
        }
    }

    fn fragment_navigation(&mut self) {
        self.fired = true;
        for session in &self.sessions {
            self.incoming.push_back(json!({"method":"Page.navigatedWithinDocument","sessionId":session,"params":{"frameId":"T","url":"https://example.test/#moved","navigationType":"fragment"}}));
        }
    }

    fn navigated(&mut self, loader: &str, url: &str) {
        self.loader = loader.into();
        self.url = url.into();
        self.frame_event(self.root_frame());
    }

    fn root_frame(&self) -> Value {
        let mut frame = json!({"id":"T","loaderId":self.loader,"url":self.url,"securityOrigin":self.url.trim_end_matches('/')});
        if self.url == "chrome-error://chromewebdata/" {
            frame["securityOrigin"] = json!("://");
            if matches!(self.twist, Twist::ProtectedErrorPage | Twist::SilentProtectedErrorPage) { frame["unreachableUrl"] = json!("https://seven.sliccy.ai/"); }
        }
        frame
    }

    fn frame_event(&mut self, frame: Value) {
        for session in &self.sessions {
            self.incoming.push_back(json!({"method":"Page.frameNavigated","sessionId":session,"params":{"type":"Navigation","frame":frame}}));
        }
    }

    fn protected_child(&self) -> Value {
        json!({"id":"child","parentId":"T","loaderId":"LC","url":"https://seven.sliccy.ai/","securityOrigin":"https://seven.sliccy.ai"})
    }
}

impl Transport for Page {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        if self.closed { return Err("websocket closed 1006 \n".into()) }
        let message: Value = serde_json::from_str(text).unwrap();
        self.sent.borrow_mut().push(message.clone());
        let session = message["sessionId"].clone();
        let method = message["method"].as_str().unwrap();
        if method != "DOM.describeNode" {
            if self.twist == Twist::SilentNav && self.pending.is_some() && method == "Target.getTargets" { return Ok(()) }
            if let Some(late) = self.pending.take() { self.incoming.push_back(late) }
            self.incoming.extend(self.later.drain(..));
        }
        if method == "Runtime.enable" {
            self.incoming.push_back(json!({"method":"Runtime.executionContextCreated","sessionId":session,"params":{"context":{"id":1,"uniqueId":format!("world-{}", session.as_str().unwrap_or("")),"name":"","origin":"https://example.test","auxData":{"isDefault":true,"frameId":"T","type":"default"}}}}));
        }
        if method == "DOM.describeNode" {
            self.described += 1;
            if self.described == 5 {
                match self.twist {
                    Twist::Protected | Twist::SilentProtectedInfo => {
                        if self.twist == Twist::SilentProtectedInfo { self.navigated("L2", "https://other.test/"); }
                        self.url = "https://seven.sliccy.ai/".into();
                        let info = self.info();
                        self.incoming.push_back(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":info}}));
                        if self.twist == Twist::SilentProtectedInfo { return Ok(()) }
                    }
                    Twist::ProtectedRoundTrip | Twist::SilentProtectedRoundTrip => {
                        self.navigated("L2", "https://seven.sliccy.ai/");
                        self.navigated("L3", "https://other.test/");
                        if self.twist == Twist::SilentProtectedRoundTrip { return Ok(()) }
                    }
                    Twist::ProtectedChild => {
                        self.navigated("L2", "https://other.test/");
                        self.frame_event(self.protected_child());
                    }
                    Twist::ProtectedErrorPage | Twist::UnknownErrorPage | Twist::SilentProtectedErrorPage | Twist::SilentUnknownErrorPage => {
                        self.navigated("L2", "https://other.test/");
                        self.navigated("L3", "chrome-error://chromewebdata/");
                        if matches!(self.twist, Twist::SilentProtectedErrorPage | Twist::SilentUnknownErrorPage) { return Ok(()) }
                    }
                    Twist::Reverted => {
                        self.navigated("L2", "https://other.test/");
                        self.navigated("L", "https://example.test/");
                    }
                    Twist::Error => {
                        self.incoming.push_back(json!({"id":message["id"],"sessionId":session,"error":{"code":-32000,"message":"Could not find node with given id"}}));
                        return Ok(());
                    }
                    Twist::ContextLost | Twist::AlreadyNavigating | Twist::FragmentAfterError | Twist::DetachedDuringFrameRead => {
                        if self.twist == Twist::DetachedDuringFrameRead { self.detach_on_frame_read = Some(session.as_str().unwrap().to_string()); }
                        self.incoming.push_back(json!({"id":message["id"],"sessionId":session,"error":{"code":-32000,"message":"Cannot find context with specified id"}}));
                        return Ok(());
                    }
                    Twist::ContextNav => {
                        self.navigated("L2", "https://other.test/");
                        self.incoming.push_back(json!({"id":message["id"],"sessionId":session,"error":{"code":-32000,"message":"Cannot find context with specified id"}}));
                        return Ok(());
                    }
                    Twist::NodeNav => {
                        self.navigated("L2", "https://other.test/");
                        self.incoming.push_back(json!({"id":message["id"],"sessionId":session,"error":{"code":-32000,"message":"Could not find node with given id"}}));
                        return Ok(());
                    }
                    Twist::RevertedError => {
                        self.navigated("L2", "https://other.test/");
                        self.navigated("L", "https://example.test/");
                        self.incoming.push_back(json!({"id":message["id"],"sessionId":session,"error":{"code":-32000,"message":"Cannot find context with specified id"}}));
                        return Ok(());
                    }
                    Twist::StartedError => {
                        self.started(false);
                        self.incoming.push_back(json!({"id":message["id"],"sessionId":session,"error":{"code":-32000,"message":"Cannot find context with specified id"}}));
                        return Ok(());
                    }
                    Twist::StartedAfterError => {
                        self.incoming.push_back(json!({"id":message["id"],"sessionId":session,"error":{"code":-32000,"message":"Cannot find context with specified id"}}));
                        self.started(true);
                        return Ok(());
                    }
                    Twist::LoaderAfterError | Twist::DetachedWithLoaderAfterError => {
                        if self.twist == Twist::DetachedWithLoaderAfterError {
                            self.later.push(json!({"method":"Target.detachedFromTarget","params":{"sessionId":session,"targetId":"T"}}));
                        }
                        self.loader = "L2".into();
                        self.incoming.push_back(json!({"id":message["id"],"sessionId":session,"error":{"code":-32000,"message":"Cannot find context with specified id"}}));
                        return Ok(());
                    }
                    Twist::ProtectedError => {
                        self.url = "https://seven.sliccy.ai/".into();
                        let info = self.info();
                        self.incoming.push_back(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":info}}));
                        self.incoming.push_back(json!({"id":message["id"],"sessionId":session,"error":{"code":-32000,"message":"Cannot find context with specified id"}}));
                        return Ok(());
                    }
                    Twist::Disconnect => {
                        self.closed = true;
                        return Ok(());
                    }
                    Twist::Commit | Twist::CommitThenDetach | Twist::DeadlineAfterNav => {
                        self.navigated("L2", "https://other.test/");
                        if self.twist == Twist::CommitThenDetach { self.detach_on_frame_read = Some(session.as_str().unwrap().to_string()); }
                    }
                    Twist::UnknownFrame | Twist::EpochOnly => {
                        let owner = if self.twist == Twist::EpochOnly { session.as_str().unwrap() } else { "unknown" };
                        self.incoming.push_back(json!({"method":"Page.frameAttached","sessionId":owner,"params":{"frameId":"child","parentFrameId":"T"}}));
                    }
                    Twist::Silent | Twist::SilentNav | Twist::SilentPrivateCommit | Twist::SilentFragment | Twist::SilentStart | Twist::SilentProtectedStart | Twist::SilentUnverified | Twist::SilentUnknownFrame | Twist::SilentExtension => {
                        if matches!(self.twist, Twist::SilentNav | Twist::SilentPrivateCommit | Twist::SilentUnverified | Twist::SilentUnknownFrame | Twist::SilentExtension) { self.navigated("L2", "https://other.test/"); }
                        if self.twist == Twist::SilentPrivateCommit { self.incoming.retain(|v| v["method"] != "Page.frameNavigated" || v["sessionId"] != session); }
                        if self.twist == Twist::SilentFragment { self.fragment_navigation(); }
                        if self.twist == Twist::SilentUnverified {
                            self.incoming.push_back(json!({"method":"Page.frameNavigated","sessionId":session,"params":{"frame":{"id":"T","loaderId":"","url":"https://other.test/","securityOrigin":"https://other.test"}}}));
                        }
                        if self.twist == Twist::SilentUnknownFrame {
                            self.incoming.push_back(json!({"method":"Page.frameAttached","sessionId":"unknown","params":{"frameId":"child","parentFrameId":"T"}}));
                        }
                        if self.twist == Twist::SilentExtension {
                            self.incoming.push_back(json!({"method":"Target.targetCreated","params":{"targetInfo":{"targetId":"EXT","type":"iframe","url":"chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/frame.html","parentFrameId":"T","browserContextId":"CTX"}}}));
                        }
                        if matches!(self.twist, Twist::SilentStart | Twist::SilentProtectedStart) { self.started(false); }
                        self.pending = Some(json!({"id":message["id"],"sessionId":session,"result":{"node":{"nodeId":0,"backendNodeId":5}}}));
                        return Ok(());
                    }
                    Twist::None | Twist::BetweenChunks => {}
                }
            }
        }
        let after_first_chunk = self.twist == Twist::BetweenChunks && !self.fired && method == "Page.getFrameTree" && self.described == BATCH_LIMIT;
        if self.twist == Twist::FragmentAfterError && self.described >= 5 && method == "Target.getTargets" && !self.fired {
            self.fragment_navigation();
        }
        let result = match method {
            "Target.attachToTarget" => {
                let id = format!("S{}", self.sessions.len() + 1);
                self.sessions.push(id.clone());
                json!({"sessionId":id})
            }
            "Target.getTargetInfo" => json!({"targetInfo":self.info()}),
            "Target.getTargets" => json!({"targetInfos":[self.info()]}),
            "Page.getFrameTree" => {
                if let Some(requester) = self.detach_on_frame_read.take() {
                    assert_ne!(session, requester);
                    self.incoming.push_back(json!({"method":"Target.detachedFromTarget","params":{"sessionId":requester,"targetId":"T"}}));
                    self.sessions.retain(|id| id != &requester);
                    self.navigated("L2", "https://other.test/");
                }
                let mut frame = self.root_frame();
                if self.twist == Twist::FragmentAfterError && self.fired { frame["urlFragment"] = json!("#moved"); }
                let mut tree = json!({"frame":frame});
                if self.twist == Twist::ProtectedChild && self.described >= 5 { tree["childFrames"] = json!([{"frame":self.protected_child()}]); }
                json!({"frameTree":tree})
            }
            "Page.getNavigationHistory" => json!({"currentIndex":0,"entries":[{"id":1,"url":self.url,"userTypedURL":self.url,"title":""}]}),
            "Runtime.evaluate" => json!({"result":{"type":"object","objectId":"elements"}}),
            "Runtime.getProperties" => json!({"result":(0..self.objects).map(|i| json!({"name":i.to_string(),"value":{"type":"object","subtype":"node","objectId":format!("node-{i}")}})).collect::<Vec<_>>()}),
            "DOM.describeNode" => json!({"node":{"nodeId":0,"backendNodeId":self.described,"nodeType":1,"nodeName":"BUTTON","localName":"button","nodeValue":""}}),
            _ => json!({}),
        };
        self.incoming.push_back(json!({"id":message["id"],"result":result,"sessionId":session}));
        if self.twist == Twist::AlreadyNavigating && method == "Runtime.getProperties" { self.started(false); }
        if after_first_chunk { self.fragment_navigation(); }
        Ok(())
    }

    fn recv_text(&mut self, deadline: Instant) -> Result<Option<String>, String> {
        if let Some(value) = self.incoming.pop_front() {
            if self.twist == Twist::DeadlineAfterNav && value.pointer("/result/node/backendNodeId") == Some(&json!(5)) {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
            if let (Some(delay), true) = (self.delay, value.pointer("/result/node").is_some()) { std::thread::sleep(delay) }
            return Ok(Some(value.to_string()))
        }
        if self.closed { return Err("websocket closed 1006 \n".into()) }
        if self.twist == Twist::SilentNav && self.pending.is_some() && self.sent.borrow().last().is_some_and(|m| m["method"] == "Target.getTargets") {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
        Ok(None)
    }
}

fn page(objects: usize, twist: Twist) -> (Cdp, Rc<RefCell<Vec<Value>>>, Vec<Value>, String) {
    slow_page(objects, twist, None)
}

fn slow_page(objects: usize, twist: Twist, delay: Option<Duration>) -> (Cdp, Rc<RefCell<Vec<Value>>>, Vec<Value>, String) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let mut cdp = Cdp::from_transport(Box::new(Page { sent: sent.clone(), incoming: VecDeque::new(), objects, twist, described: 0, closed: false, url: "https://example.test/".into(), sessions: Vec::new(), pending: None, later: Vec::new(), detach_on_frame_read: None, loader: "L".into(), fired: false, delay }));
    let session = crate::cdp::attach(&mut cdp, "T").unwrap();
    cdp.call("Runtime.enable", json!({}), Some(&session)).unwrap();
    let handle = cdp.call("Runtime.evaluate", json!({"expression":"elements"}), Some(&session)).unwrap();
    let array = handle.pointer("/result/objectId").and_then(Value::as_str).unwrap().to_string();
    let properties = cdp.call("Runtime.getProperties", json!({"objectId":array,"ownProperties":true}), Some(&session)).unwrap();
    let batch = properties["result"].as_array().unwrap().iter().map(|item| json!({"objectId":item["value"]["objectId"]})).collect();
    sent.borrow_mut().clear();
    (cdp, sent, batch, session)
}

fn methods(sent: &Rc<RefCell<Vec<Value>>>) -> Vec<String> {
    sent.borrow().iter().filter_map(|message| message["method"].as_str()).filter(|method| matches!(*method, "DOM.describeNode" | "Target.getTargets")).map(str::to_string).collect()
}

fn inventories(sent: &Rc<RefCell<Vec<Value>>>) -> Vec<usize> {
    let mut runs = Vec::new();
    let mut count = 0;
    for method in methods(sent) {
        if method == "DOM.describeNode" { count += 1 } else if count > 0 { runs.push(count); count = 0 }
    }
    if count > 0 { runs.push(count) }
    runs
}

#[test]
fn a_batch_sends_every_call_between_one_check_before_and_one_after() {
    let (mut cdp, sent, batch, session) = page(20, Twist::None);
    let described = cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap();
    assert_eq!(described.len(), 20);
    assert_eq!(described[19]["node"]["backendNodeId"], 20);
    assert_eq!(inventories(&sent), vec![20]);
    let list = methods(&sent);
    assert_eq!(list.first().map(String::as_str), Some("Target.getTargets"));
    assert_eq!(list.last().map(String::as_str), Some("Target.getTargets"));
}

#[test]
fn the_cap_is_inside_call_batch_and_each_chunk_gets_its_own_checks() {
    let (mut cdp, sent, batch, session) = page(BATCH_LIMIT, Twist::None);
    assert_eq!(cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap().len(), BATCH_LIMIT);
    assert_eq!(inventories(&sent), vec![BATCH_LIMIT]);
    let (mut cdp, sent, batch, session) = page(BATCH_LIMIT + 1, Twist::None);
    assert_eq!(cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap().len(), BATCH_LIMIT + 1);
    assert_eq!(inventories(&sent), vec![BATCH_LIMIT, 1]);
    let list = methods(&sent);
    let first = list.iter().position(|method| method == "DOM.describeNode").unwrap();
    let last = list.iter().rposition(|method| method == "DOM.describeNode").unwrap();
    assert_eq!(list[first..last].iter().filter(|method| *method == "Target.getTargets").count(), 2);
}

#[test]
fn a_protected_target_or_a_detached_requester_keeps_the_guard_refusal() {
    for twist in [Twist::Protected, Twist::CommitThenDetach] {
        let (mut cdp, _, batch, session) = page(20, twist);
        let refusal = format!("{}\n", cdp.guard().refusal());
        assert_eq!(cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err(), refusal);
    }
}

#[test]
fn restricted_evidence_keeps_the_original_batch_diagnostic() {
    for twist in [Twist::ProtectedRoundTrip, Twist::SilentProtectedRoundTrip, Twist::ProtectedChild, Twist::ProtectedErrorPage, Twist::UnknownErrorPage] {
        let (mut cdp, _, batch, session) = page(20, twist);
        let refusal = format!("{}\n", cdp.guard().refusal());
        assert_eq!(cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err(), refusal, "{twist:?}");
    }
}

#[test]
fn a_navigation_that_reverts_before_the_post_check_refuses_the_whole_batch() {
    changed(Twist::Reverted);
}

#[test]
fn an_error_reply_mid_batch_fails_the_whole_batch_without_a_prefix() {
    let (mut cdp, _, batch, session) = page(20, Twist::Error);
    let message = cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err();
    assert_eq!(message, "DOM.describeNode: Could not find node with given id\n");
}

fn changed(twist: Twist) {
    let (mut cdp, _, batch, session) = page(20, twist);
    assert_eq!(cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err(), PAGE_CHANGED);
}

#[test]
fn a_missing_reply_reports_observed_root_movement_without_another_request_or_wait() {
    for twist in [Twist::SilentNav, Twist::SilentPrivateCommit, Twist::SilentFragment, Twist::SilentStart] {
        let (mut cdp, sent, batch, session) = page(20, twist);
        let budget = Duration::from_secs(1);
        cdp.batch_wait = budget;
        let start = Instant::now();
        let message = cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err();
        assert!(start.elapsed() < budget, "{twist:?}: exceeded the batch budget");
        assert_eq!(sent.borrow().last().unwrap()["method"], "DOM.describeNode", "{twist:?}");
        assert_eq!(message, PAGE_CHANGED, "{twist:?}");
    }
}

#[test]
fn a_missing_reply_without_a_confirmed_ordinary_change_keeps_the_timeout() {
    let cases = [Twist::SilentUnverified, Twist::SilentProtectedStart, Twist::SilentUnknownFrame, Twist::SilentExtension,
        Twist::SilentProtectedInfo, Twist::SilentProtectedErrorPage, Twist::SilentUnknownErrorPage];
    let messages = cases.map(|twist| {
        let (mut cdp, _, batch, session) = page(20, twist);
        (twist, cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err())
    });
    assert_eq!(messages, cases.map(|twist| (twist, "DOM.describeNode timed out\n".to_string())));
}

#[test]
fn a_spent_reply_deadline_after_an_observed_commit_reports_the_page_change() {
    let (mut cdp, sent, batch, session) = page(6, Twist::DeadlineAfterNav);
    cdp.batch_wait = Duration::from_millis(150);
    assert_eq!(cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err(), PAGE_CHANGED);
    assert_eq!(sent.borrow().last().unwrap()["method"], "DOM.describeNode");
}

#[test]
fn a_closing_proof_mismatch_after_an_ordinary_commit_reports_the_page_change() {
    changed(Twist::Commit);
}

#[test]
fn a_scope_epoch_alone_is_not_an_ordinary_page_change() {
    for twist in [Twist::UnknownFrame, Twist::EpochOnly] {
        let (mut cdp, _, batch, session) = page(20, twist);
        let refusal = format!("{}\n", cdp.guard().refusal());
        assert_eq!(cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err(), refusal);
    }
}

#[test]
fn a_navigation_before_a_context_error_reply_refuses_the_batch_as_a_page_change() {
    changed(Twist::ContextNav);
}

#[test]
fn a_navigation_before_a_node_error_reply_refuses_the_batch_as_a_page_change() {
    changed(Twist::NodeNav);
}

#[test]
fn a_navigation_that_reverts_before_the_error_reply_refuses_the_batch_as_a_page_change() {
    changed(Twist::RevertedError);
}

#[test]
fn a_navigation_that_starts_before_the_error_reply_refuses_the_batch_as_a_page_change() {
    changed(Twist::StartedError);
}

#[test]
fn a_navigation_that_starts_after_the_error_reply_during_the_page_check_refuses_the_batch_as_a_page_change() {
    changed(Twist::StartedAfterError);
}

#[test]
fn a_new_root_loader_in_the_page_check_after_an_error_reply_refuses_the_batch_as_a_page_change() {
    changed(Twist::LoaderAfterError);
}

#[test]
fn a_requesting_session_detached_during_the_post_check_keeps_the_guard_refusal_despite_a_new_loader() {
    let (mut cdp, _, batch, session) = page(20, Twist::DetachedWithLoaderAfterError);
    let refusal = format!("{}\n", cdp.guard().refusal());
    assert_eq!(cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err(), refusal);
}

#[test]
fn a_detach_during_the_closing_frame_read_keeps_the_guard_refusal_over_a_page_change() {
    let (mut cdp, _, batch, session) = page(20, Twist::DetachedDuringFrameRead);
    let refusal = format!("{}\n", cdp.guard().refusal());
    assert_eq!(cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err(), refusal);
}

#[test]
fn a_root_fragment_navigation_during_the_post_check_refuses_the_batch_as_a_page_change() {
    changed(Twist::FragmentAfterError);
}

#[test]
fn a_root_navigation_pending_before_the_first_check_keeps_the_redacted_error() {
    let (mut cdp, _, batch, session) = page(20, Twist::AlreadyNavigating);
    assert_eq!(cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err(), "DOM.describeNode: CDP error\n");
}

#[test]
fn a_target_that_turns_protected_before_an_error_reply_keeps_the_guard_refusal() {
    let (mut cdp, _, batch, session) = page(20, Twist::ProtectedError);
    let refusal = format!("{}\n", cdp.guard().refusal());
    assert_eq!(cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err(), refusal);
}

#[test]
fn a_context_error_without_a_page_change_keeps_the_chrome_message() {
    let (mut cdp, _, batch, session) = page(20, Twist::ContextLost);
    let message = cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err();
    assert_eq!(message, "DOM.describeNode: Cannot find context with specified id\n");
}

#[test]
fn a_disconnect_mid_batch_fails_the_whole_batch() {
    let (mut cdp, _, batch, session) = page(20, Twist::Disconnect);
    let message = cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err();
    assert!(message.contains("websocket closed"), "{message}");
}

#[test]
fn an_object_the_client_never_saw_refuses_the_batch_before_anything_is_sent() {
    let (mut cdp, sent, mut batch, session) = page(20, Twist::None);
    batch.push(json!({"objectId":"stale-object"}));
    assert_eq!(cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err(), UNSEEN);
    assert!(methods(&sent).iter().all(|method| method != "DOM.describeNode"));
}

#[test]
fn a_page_change_between_chunks_refuses_the_whole_call_and_never_resends_the_first_chunk() {
    let (mut cdp, sent, batch, session) = page(BATCH_LIMIT + 1, Twist::BetweenChunks);
    assert_eq!(cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err(), PAGE_CHANGED);
    let ids: Vec<Value> = sent.borrow().iter().filter(|message| message["method"] == "DOM.describeNode").map(|message| message["params"]["objectId"].clone()).collect();
    assert_eq!(ids.len(), BATCH_LIMIT);
    let unique: std::collections::BTreeSet<String> = ids.iter().map(Value::to_string).collect();
    assert_eq!(unique.len(), BATCH_LIMIT);
}

#[test]
fn a_reply_that_never_comes_fails_the_whole_batch_and_a_late_reply_cannot_answer_a_later_call() {
    let (mut cdp, _, batch, session) = page(20, Twist::Silent);
    let message = cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err();
    assert_eq!(message, "DOM.describeNode timed out\n");
    let next = cdp.call("Runtime.evaluate", json!({"expression":"elements"}), Some(&session)).unwrap();
    assert_eq!(next.pointer("/result/objectId").and_then(Value::as_str), Some("elements"));
}

#[test]
fn replies_that_each_fit_alone_but_not_together_fail_the_whole_batch_on_one_deadline() {
    let (mut cdp, sent, batch, session) = slow_page(5, Twist::None, Some(Duration::from_millis(60)));
    cdp.batch_wait = Duration::from_millis(150);
    let message = cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err();
    assert_eq!(message, "DOM.describeNode timed out\n");
    assert_eq!(methods(&sent).last().map(String::as_str), Some("DOM.describeNode"));
}

#[test]
fn a_budget_spent_before_the_first_send_fails_the_batch_with_the_same_timeout() {
    let (mut cdp, sent, batch, session) = page(5, Twist::None);
    cdp.batch_wait = Duration::ZERO;
    let message = cdp.call_batch("DOM.describeNode", batch, Some(&session)).unwrap_err();
    assert_eq!(message, "DOM.describeNode timed out\n");
    assert!(methods(&sent).iter().all(|method| method != "DOM.describeNode"));
}
