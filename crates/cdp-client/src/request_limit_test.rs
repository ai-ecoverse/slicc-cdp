use super::*;
use crate::cdp::Transport;
use serde_json::json;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

type Log = Rc<RefCell<Vec<Value>>>;

struct Backend(Rc<RefCell<VecDeque<String>>>, Log);

impl Transport for Backend {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let command: Value = serde_json::from_str(text).map_err(|err| err.to_string())?;
        self.0
            .borrow_mut()
            .push_back(json!({"id":command["id"],"result":{}}).to_string());
        self.1.borrow_mut().push(command);
        Ok(())
    }

    fn recv_text(&mut self, _deadline: Instant) -> Result<Option<String>, String> {
        Ok(self.0.borrow_mut().pop_front())
    }
}

fn client() -> (Cdp, Rc<RefCell<VecDeque<String>>>) {
    let (cdp, inbox, _) = logged();
    (cdp, inbox)
}

fn logged() -> (Cdp, Rc<RefCell<VecDeque<String>>>, Log) {
    let inbox = Rc::new(RefCell::new(VecDeque::new()));
    let log = Rc::new(RefCell::new(Vec::new()));
    (
        Cdp::from_transport(Box::new(Backend(inbox.clone(), log.clone()))),
        inbox,
        log,
    )
}

fn feed(cdp: &mut Cdp, inbox: &Rc<RefCell<VecDeque<String>>>, events: &[Value]) {
    for event in events {
        inbox.borrow_mut().push_back(event.to_string());
        while matches!(
            cdp.pump(Instant::now() + Duration::from_millis(5)),
            Ok(true)
        ) {}
    }
}

fn event(method: &str, session: &str, params: Value) -> Value {
    let mut value = json!({"method":method,"params":params});
    if !session.is_empty() {
        value["sessionId"] = json!(session);
    }
    value
}

fn sent(id: &str, session: &str, url: &str) -> Value {
    event(
        "Network.requestWillBeSent",
        session,
        json!({"requestId":id,"loaderId":"L","documentURL":"https://example.test/","type":"Fetch","timestamp":1,"request":{"url":url,"method":"GET","headers":{}}}),
    )
}

fn finished(id: &str, session: &str) -> Vec<Value> {
    vec![
        sent(id, session, "https://example.test/finished"),
        event(
            "Network.responseReceived",
            session,
            json!({"requestId":id,"timestamp":2,"response":{"url":"https://example.test/finished","status":200,"headers":{}}}),
        ),
        event(
            "Network.loadingFinished",
            session,
            json!({"requestId":id,"timestamp":3,"encodedDataLength":1}),
        ),
    ]
}

fn failed(id: &str, session: &str) -> Vec<Value> {
    vec![
        sent(id, session, "https://example.test/failed"),
        event(
            "Network.loadingFailed",
            session,
            json!({"requestId":id,"timestamp":2,"errorText":"net::ERR_FAILED","type":"Fetch"}),
        ),
    ]
}

fn never_finishing(id: &str, session: &str) -> Vec<Value> {
    vec![sent(id, session, "https://example.test/never")]
}

fn extra_info_only(id: &str, session: &str) -> Vec<Value> {
    vec![
        event(
            "Network.requestWillBeSentExtraInfo",
            session,
            json!({"requestId":id,"headers":{}}),
        ),
        event(
            "Network.responseReceivedExtraInfo",
            session,
            json!({"requestId":id,"statusCode":200,"headers":{}}),
        ),
    ]
}

fn fetch_paused_only(id: &str, session: &str) -> Vec<Value> {
    vec![event(
        "Fetch.requestPaused",
        session,
        json!({"requestId":id,"frameId":"F","resourceType":"Fetch","request":{"url":"https://example.test/paused","method":"GET","headers":{}}}),
    )]
}

fn redirect_chain(id: &str, session: &str) -> Vec<Value> {
    let mut hop = sent(id, session, "https://example.test/after");
    hop["params"]["redirectResponse"] =
        json!({"url":"https://example.test/before","status":302,"headers":{"Location":"/after"}});
    let mut chain = vec![sent(id, session, "https://example.test/before"), hop];
    chain.extend(finished(id, session).into_iter().skip(1));
    chain
}

type Kind = fn(&str, &str) -> Vec<Value>;

fn kinds() -> Vec<(&'static str, Kind)> {
    vec![
        ("finished", finished),
        ("failed", failed),
        ("never finishing", never_finishing),
        ("extra info only", extra_info_only),
        ("fetch paused only", fetch_paused_only),
        ("redirect chain", redirect_chain),
    ]
}

fn count(limit: &mut RequestLimit, events: &[Value]) -> Vec<bool> {
    events
        .iter()
        .map(|event| {
            limit.observe(event);
            limit.reached()
        })
        .collect()
}

#[test]
fn every_kind_of_request_id_counts_once() {
    for (name, kind) in kinds() {
        let mut limit = RequestLimit::new(2);
        let reached = count(&mut limit, &kind("R1", "S1"));
        assert_eq!(limit.seen.len(), 1, "{name}");
        assert!(reached.iter().all(|reached| !reached), "{name}");
        limit.observe(&sent("R2", "S1", "https://example.test/next"));
        assert!(limit.reached(), "{name}");
    }
}

#[test]
fn the_limit_is_reached_exactly_at_the_cap_th_distinct_pair() {
    let mut events = Vec::new();
    for (index, (_, kind)) in kinds().into_iter().enumerate() {
        events.extend(kind(&format!("R{index}"), "S1"));
        events.extend(kind(&format!("R{index}"), "S1"));
    }
    events.extend(finished("SHARED", "S1"));
    events.extend(finished("SHARED", "S2"));
    let cap = kinds().len() + 2;
    let mut limit = RequestLimit::new(cap);
    let reached = count(&mut limit, &events);
    let first = reached.iter().position(|reached| *reached).unwrap();
    assert_eq!(first, events.len() - 3);
    assert!(reached[first..].iter().all(|reached| *reached));
    let mut roomy = RequestLimit::new(cap + 1);
    assert!(count(&mut roomy, &events).iter().all(|reached| !reached));
    assert_eq!(roomy.seen.len(), cap);
}

#[test]
fn the_same_request_id_on_two_sessions_counts_twice() {
    let mut limit = RequestLimit::new(2);
    count(&mut limit, &finished("R1", "S1"));
    assert!(!limit.reached());
    count(&mut limit, &finished("R1", "S2"));
    assert!(limit.reached());
    assert_eq!(limit.seen.len(), 2);
}

#[test]
fn a_repeated_session_and_request_id_counts_once() {
    let mut limit = RequestLimit::new(2);
    for _ in 0..5 {
        count(&mut limit, &finished("R1", "S1"));
        count(&mut limit, &extra_info_only("R1", "S1"));
    }
    assert!(!limit.reached());
    assert_eq!(limit.seen.len(), 1);
}

#[test]
fn a_redirect_hop_reusing_its_request_id_counts_once() {
    let mut limit = RequestLimit::new(2);
    let mut chain = redirect_chain("R1", "S1");
    let mut second = sent("R1", "S1", "https://example.test/third");
    second["params"]["redirectResponse"] =
        json!({"url":"https://example.test/after","status":301,"headers":{}});
    chain.insert(2, second);
    count(&mut limit, &chain);
    assert!(!limit.reached());
    assert_eq!(limit.seen.len(), 1);
}

#[test]
fn a_fetch_pause_counts_under_its_network_id() {
    let mut limit = RequestLimit::new(2);
    count(&mut limit, &finished("R1", "S1"));
    let mut paused = fetch_paused_only("interception-job-1.0", "S1").remove(0);
    paused["params"]["networkId"] = json!("R1");
    limit.observe(&paused);
    assert_eq!(limit.seen.len(), 1);
    count(&mut limit, &fetch_paused_only("interception-job-2.0", "S1"));
    assert!(limit.reached());
}

fn auth_required(id: &str, session: &str) -> Value {
    event(
        "Fetch.authRequired",
        session,
        json!({"requestId":id,"request":{"url":"https://example.test/auth","method":"GET","headers":{}},"authChallenge":{"origin":"https://example.test","scheme":"basic","realm":"r"}}),
    )
}

#[test]
fn a_fetch_fallback_id_has_its_own_namespace() {
    let mut limit = RequestLimit::new(10);
    count(&mut limit, &finished("SAME", "S1"));
    count(&mut limit, &fetch_paused_only("SAME", "S1"));
    assert_eq!(limit.seen.len(), 2);
    limit.observe(&auth_required("SAME", "S1"));
    assert_eq!(limit.seen.len(), 2);
    let mut aliased = fetch_paused_only("interception-job-3.0", "S1").remove(0);
    aliased["params"]["networkId"] = json!("SAME");
    limit.observe(&aliased);
    assert_eq!(limit.seen.len(), 2);
    limit.observe(&auth_required("interception-job-4.0", "S1"));
    count(&mut limit, &finished("NETWORK-4", "S1"));
    assert_eq!(limit.seen.len(), 4);
}

#[test]
fn new_request_ids_after_the_cap_are_not_admitted_while_known_ids_and_events_without_ids_are() {
    let mut limit = RequestLimit::new(1);
    count(&mut limit, &finished("R1", "S1"));
    assert!(limit.reached());
    for (name, kind) in kinds() {
        for event in kind("NEW", "S1") {
            limit.observe(&event);
            assert!(!limit.admitted(&event), "{name}");
        }
    }
    for event in finished("R1", "S2") {
        limit.observe(&event);
        assert!(!limit.admitted(&event));
    }
    for event in finished("R1", "S1") {
        assert!(limit.admitted(&event));
    }
    assert!(limit.admitted(&event(
        "Page.frameNavigated",
        "S1",
        json!({"frame":{"id":"F","url":"https://example.test/"}})
    )));
    assert!(limit.admitted(&event(
        "Target.targetDestroyed",
        "",
        json!({"targetId":"T"})
    )));
    assert_eq!(limit.seen.len(), 1);
    assert!(limit.reached());
}

fn protected(events: Vec<Value>) -> Vec<Value> {
    events
        .into_iter()
        .map(|mut event| {
            event["params"]["request"]["url"] = json!("https://vault.sliccy.ai/secret");
            event
        })
        .collect()
}

fn protected_document_pause(id: &str, session: &str) -> Vec<Value> {
    let mut events = protected(fetch_paused_only(id, session));
    events[0]["params"]["resourceType"] = json!("Document");
    events
}

fn answered(log: &Log, id: &str, session: &str) -> Vec<Value> {
    log.borrow()
        .iter()
        .filter(|command| {
            command["method"]
                .as_str()
                .is_some_and(|method| method.starts_with("Fetch."))
                && command["params"]["requestId"] == id
                && command["sessionId"] == session
        })
        .map(|command| json!({"method":command["method"],"params":command["params"]}))
        .collect()
}

#[test]
fn a_limited_client_counts_request_ids_that_the_guard_holds_or_drops() {
    let (mut cdp, inbox, log) = logged();
    cdp.limit_requests(3);
    feed(&mut cdp, &inbox, &extra_info_only("HELD", "S1"));
    feed(
        &mut cdp,
        &inbox,
        &protected(never_finishing("PROTECTED", "S1")),
    );
    assert!(cdp.events().is_empty(), "{:?}", cdp.events());
    assert!(cdp.held.contains_key("HELD"));
    assert!(!cdp.request_limit_reached());
    feed(&mut cdp, &inbox, &protected_document_pause("PAUSED", "S1"));
    assert!(cdp.events().is_empty(), "{:?}", cdp.events());
    assert!(cdp.paused.is_empty());
    assert_eq!(
        answered(&log, "PAUSED", "S1"),
        vec![
            json!({"method":"Fetch.failRequest","params":{"requestId":"PAUSED","errorReason":"BlockedByClient"}})
        ]
    );
    assert!(cdp.request_limit_reached());
}

#[test]
fn a_protected_fetch_pause_after_the_cap_is_answered_like_an_unlimited_client() {
    let script = |cdp: &mut Cdp, inbox: &Rc<RefCell<VecDeque<String>>>| {
        feed(cdp, inbox, &never_finishing("R1", "S1"));
        feed(cdp, inbox, &protected_document_pause("LATE", "S1"));
        feed(
            cdp,
            inbox,
            &protected(fetch_paused_only("LATE-FETCH", "S1")),
        );
    };
    let (mut limited, limited_inbox, limited_log) = logged();
    limited.limit_requests(1);
    script(&mut limited, &limited_inbox);
    assert!(limited.request_limit_reached());
    let (mut unlimited, unlimited_inbox, unlimited_log) = logged();
    script(&mut unlimited, &unlimited_inbox);
    assert_eq!(
        answered(&limited_log, "LATE", "S1"),
        vec![
            json!({"method":"Fetch.failRequest","params":{"requestId":"LATE","errorReason":"BlockedByClient"}})
        ]
    );
    assert_eq!(
        answered(&limited_log, "LATE-FETCH", "S1"),
        vec![json!({"method":"Fetch.continueRequest","params":{"requestId":"LATE-FETCH"}})]
    );
    assert_eq!(*limited_log.borrow(), *unlimited_log.borrow());
    assert!(limited.paused.is_empty());
}

#[test]
fn guard_session_traffic_is_not_counted_and_still_reaches_the_guard() {
    let (mut cdp, inbox) = client();
    cdp.limit_requests(1);
    cdp.guard_sessions.insert("GUARD".into());
    feed(&mut cdp, &inbox, &finished("R1", "GUARD"));
    feed(&mut cdp, &inbox, &extra_info_only("R2", "GUARD"));
    assert!(!cdp.request_limit_reached());
    feed(&mut cdp, &inbox, &never_finishing("R1", "S1"));
    assert!(cdp.request_limit_reached());
    feed(&mut cdp, &inbox, &finished("R3", "GUARD"));
    assert!(cdp.request_resources.contains_key("R3"));
    assert_eq!(cdp.request_limit.as_ref().unwrap().borrow().seen.len(), 1);
}

fn guard_state(cdp: &Cdp, log: &Log) -> String {
    [
        format!("events {:?}", cdp.events),
        format!("requests {:?}", cdp.requests),
        format!("redirects {:?}", cdp.redirects),
        format!("protected_body_requests {:?}", cdp.protected_body_requests),
        format!("seen_network {:?}", cdp.seen_network),
        format!("terminal_network {:?}", cdp.terminal_network),
        format!("request_aliases {:?}", cdp.request_aliases),
        format!("request_resources {:?}", cdp.request_resources),
        format!("protected_request_pages {:?}", cdp.protected_request_pages),
        format!("protected_resources {:?}", cdp.protected_resources),
        format!(
            "protected_target_resources {:?}",
            cdp.protected_target_resources
        ),
        format!("source_resources {:?}", cdp.source_resources),
        format!("held {:?}", cdp.held),
        format!("paused {:?}", cdp.paused),
        format!("handed {:?}", cdp.handed),
        format!("paused_documents {:?}", cdp.paused_documents),
        format!("answering {:?}", cdp.answering),
        format!("decided {:?}", cdp.decided),
        format!("trace_cookies {:?}", cdp.trace_cookies),
        format!("workers {:?}", cdp.har.workers),
        format!("worker_urls {:?}", cdp.har_worker_url("W1")),
        format!("worker_owned {:?}", cdp.har_owns("W1")),
        format!("session_targets {:?}", cdp.session_targets),
        format!("blocked {:?}", cdp.blocked),
        format!("fetch_errors {:?}", cdp.fetch_errors),
        format!("log {:?}", log.borrow()),
    ]
    .join("\n")
}

fn redirect_into_protected(network: &str, session: &str) -> Vec<Value> {
    let mut hop = sent(network, session, "https://vault.sliccy.ai/secret");
    hop["params"]["redirectResponse"] = json!({"url":"https://example.test/start","status":302,"headers":{"Location":"https://vault.sliccy.ai/secret"}});
    vec![
        event(
            "Fetch.requestPaused",
            session,
            json!({"requestId":"interception-job-9.0","networkId":network,"frameId":"F","resourceType":"Fetch","request":{"url":"https://example.test/start","method":"GET","headers":{}}}),
        ),
        sent(network, session, "https://example.test/start"),
        event(
            "Network.responseReceivedExtraInfo",
            session,
            json!({"requestId":network,"statusCode":302,"headers":{"Location":"https://vault.sliccy.ai/secret"}}),
        ),
        hop,
    ]
}

fn compare(script: &[Value]) -> (String, String, Cdp) {
    let (mut limited, limited_inbox, limited_log) = logged();
    limited.limit_requests(1);
    feed(&mut limited, &limited_inbox, &never_finishing("R1", "S1"));
    assert!(limited.request_limit_reached());
    feed(&mut limited, &limited_inbox, script);
    let (mut unlimited, unlimited_inbox, unlimited_log) = logged();
    feed(
        &mut unlimited,
        &unlimited_inbox,
        &never_finishing("R1", "S1"),
    );
    feed(&mut unlimited, &unlimited_inbox, script);
    (
        guard_state(&limited, &limited_log),
        guard_state(&unlimited, &unlimited_log),
        unlimited,
    )
}

#[test]
fn a_late_protected_redirect_for_a_new_pair_after_the_cap_updates_the_guard_like_an_unlimited_client(
) {
    let (limited, unlimited, oracle) = compare(&redirect_into_protected("N2", "S1"));
    assert!(oracle.redirects.contains("N2"), "{unlimited}");
    assert!(
        oracle.redirects.contains("interception-job-9.0"),
        "{unlimited}"
    );
    assert_eq!(limited, unlimited);
}

#[test]
fn a_limited_client_keeps_guard_state_like_an_unlimited_client_after_the_cap() {
    let mut script = flood("NEW");
    script.extend(finished("R1", "S2"));
    script.extend(protected(never_finishing("PROTECTED", "S1")));
    script.extend(extra_info_only("HELD", "S1"));
    script.extend(fetch_paused_only("PAUSED", "S1"));
    script.push(event(
        "Network.dataReceived",
        "S1",
        json!({"requestId":"R1","dataLength":1}),
    ));
    let (limited, unlimited, oracle) = compare(&script);
    assert!(oracle.held.contains_key("HELD"));
    assert!(oracle.events.len() > 1);
    assert_eq!(limited, unlimited);
}

fn flood(prefix: &str) -> Vec<Value> {
    kinds()
        .into_iter()
        .filter(|(name, _)| *name != "fetch paused only")
        .flat_map(|(name, kind)| kind(&format!("{prefix}-{name}"), "S1"))
        .collect()
}

#[test]
fn the_limit_stays_latched_and_bounded_after_the_cap() {
    let (mut cdp, inbox) = client();
    cdp.limit_requests(1);
    feed(&mut cdp, &inbox, &never_finishing("R1", "S1"));
    assert!(cdp.request_limit_reached());
    feed(&mut cdp, &inbox, &flood("NEW"));
    assert!(cdp.request_limit_reached());
    assert_eq!(cdp.request_limit.as_ref().unwrap().borrow().seen.len(), 1);
    assert!(!cdp.request_admitted(&sent("NEW-finished", "S1", "https://example.test/")));
    assert!(cdp.request_admitted(&sent("R1", "S1", "https://example.test/")));
}

#[test]
fn an_unlimited_client_admits_everything_and_never_latches() {
    let (mut cdp, inbox) = client();
    feed(&mut cdp, &inbox, &finished("R1", "S1"));
    feed(&mut cdp, &inbox, &flood("NEW"));
    feed(&mut cdp, &inbox, &fetch_paused_only("PAUSED", "S1"));
    assert!(cdp.request_limit.is_none());
    assert!(!cdp.request_limit_reached());
    assert!(cdp.request_admitted(&finished("R9", "S1")[0]));
}

#[test]
fn a_shared_limit_counts_both_connections_together() {
    let (mut first, first_inbox) = client();
    let (mut second, second_inbox) = client();
    first.limit_requests(2);
    second.share_request_limit(&first);
    second.limit_requests(50);
    feed(&mut first, &first_inbox, &finished("R1", "S1"));
    assert!(!second.request_limit_reached());
    feed(&mut second, &second_inbox, &finished("R2", "S7"));
    assert!(first.request_limit_reached());
    assert!(second.request_limit_reached());
}

struct Withholding(Rc<RefCell<VecDeque<String>>>, Log);

impl Transport for Withholding {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let command: Value = serde_json::from_str(text).map_err(|err| err.to_string())?;
        let fetch = command["method"]
            .as_str()
            .is_some_and(|method| method.starts_with("Fetch."));
        if !fetch {
            self.0
                .borrow_mut()
                .push_back(json!({"id":command["id"],"result":{}}).to_string());
        }
        self.1.borrow_mut().push(command);
        Ok(())
    }

    fn recv_text(&mut self, _deadline: Instant) -> Result<Option<String>, String> {
        Ok(self.0.borrow_mut().pop_front())
    }
}

enum Step {
    Events(Vec<Value>),
    Answer(&'static str, &'static str),
}

fn retained(cap: Option<usize>, steps: &[Step]) -> Vec<String> {
    let inbox = Rc::new(RefCell::new(VecDeque::new()));
    let log = Rc::new(RefCell::new(Vec::new()));
    let mut cdp = Cdp::from_transport(Box::new(Withholding(inbox.clone(), log.clone())));
    if let Some(cap) = cap {
        cdp.limit_requests(cap);
    }
    for (session, target) in [("S1", "T1"), ("S2", "T2")] {
        cdp.session_targets.insert(session.into(), target.into());
        cdp.targets.insert(
            target.into(),
            json!({"targetId":target,"type":"page","url":"https://example.test/"}),
        );
    }
    cdp.har_auto_attach("S1").unwrap();
    cdp.set_decider("S2", Some(Box::new(|_| crate::fetch::Decision::default())));
    feed(&mut cdp, &inbox, &never_finishing("R1", "S1"));
    assert_eq!(cdp.request_limit_reached(), cap.is_some());
    let mut states = vec![guard_state(&cdp, &log)];
    for step in steps {
        match step {
            Step::Events(events) => feed(&mut cdp, &inbox, events),
            Step::Answer(id, session) => {
                cdp.notify(
                    "Fetch.continueRequest",
                    json!({"requestId":id}),
                    Some(session),
                )
                .unwrap();
                while matches!(
                    cdp.pump(Instant::now() + Duration::from_millis(5)),
                    Ok(true)
                ) {}
            }
        }
        states.push(guard_state(&cdp, &log));
    }
    states
}

fn document_pause(id: &str, session: &str) -> Vec<Value> {
    let mut events = fetch_paused_only(id, session);
    events[0]["params"]["resourceType"] = json!("Document");
    events
}

fn cookie_extra_info(id: &str, session: &str) -> Value {
    event(
        "Network.requestWillBeSentExtraInfo",
        session,
        json!({"requestId":id,"headers":{},"associatedCookies":[{"blockedReasons":[],"cookie":{"name":"a","value":"b","domain":"example.test","path":"/"}}]}),
    )
}

fn worker(owner: &str, session: &str) -> Value {
    json!({
        "method": "Target.attachedToTarget",
        "sessionId": owner,
        "params": {
            "sessionId": session,
            "targetInfo": {"targetId": format!("W-{session}"), "type": "worker", "url": "https://example.test/worker.js"},
            "waitingForDebugger": true
        }
    })
}

fn teardown_script() -> Vec<Step> {
    vec![
        Step::Events(fetch_paused_only("QUEUED", "S1")),
        Step::Events(fetch_paused_only("ANSWERED", "S1")),
        Step::Events(document_pause("DOCUMENT", "S1")),
        Step::Events(fetch_paused_only("DECIDED", "S2")),
        Step::Events(protected_document_pause("PROTECTED", "S1")),
        Step::Events(redirect_into_protected("N2", "S1")),
        Step::Events(vec![cookie_extra_info("COOKIE", "S1")]),
        Step::Events(vec![worker("S1", "W1")]),
        Step::Events(finished("WR1", "W1")),
        Step::Answer("ANSWERED", "S1"),
        Step::Events(vec![event(
            "Target.detachedFromTarget",
            "S1",
            json!({"sessionId":"W1","targetId":"W-W1"}),
        )]),
        Step::Events(vec![event(
            "Target.detachedFromTarget",
            "",
            json!({"sessionId":"S2","targetId":"T2"}),
        )]),
        Step::Events(vec![event(
            "Target.targetDestroyed",
            "",
            json!({"targetId":"T2"}),
        )]),
    ]
}

#[test]
fn a_limited_client_keeps_every_retained_structure_like_an_unlimited_client_through_teardown() {
    let steps = teardown_script();
    let limited = retained(Some(1), &steps);
    let unlimited = retained(None, &steps);
    let ever = |name: &str| {
        unlimited.iter().any(|state| {
            state
                .lines()
                .find(|line| line.starts_with(&format!("{name} ")))
                .is_some_and(|line| {
                    !line.ends_with(" {}")
                        && !line.ends_with(" []")
                        && !line.ends_with(" false")
                        && !line.ends_with(" None")
                })
        })
    };
    for name in [
        "paused",
        "handed",
        "paused_documents",
        "answering",
        "decided",
        "trace_cookies",
        "protected_target_resources",
        "protected_resources",
        "workers",
        "worker_owned",
        "held",
    ] {
        assert!(ever(name), "{name}\n{}", unlimited.join("\n\n"));
    }
    let last = unlimited.last().unwrap();
    assert!(last.contains("worker_owned false"), "{last}");
    assert!(last.contains("decided {}"), "{last}");
    assert_eq!(limited.len(), unlimited.len());
    for (index, (limited, unlimited)) in limited.iter().zip(&unlimited).enumerate() {
        assert_eq!(limited, unlimited, "step {index}");
    }
}
