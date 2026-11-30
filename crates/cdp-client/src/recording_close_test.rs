use crate::net::{ReceiveBudget, RECEIVE_LIMITED, TEARDOWN_CLOSED};

struct RecordingRead {
    script: ClosingBackend,
    terminal: Box<dyn FnMut(Instant) -> Result<Option<String>, String>>,
}

impl Transport for RecordingRead {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.script.send_text(text)
    }

    fn recv_text(&mut self, deadline: Instant) -> Result<Option<String>, String> {
        if self.script.closed {
            (self.terminal)(deadline)
        } else {
            self.script.recv_text(deadline)
        }
    }
}

fn recording_read(status: &str, close_on: impl FnMut(&Value) -> bool + 'static) -> Cdp {
    let budget = ReceiveBudget::default();
    let terminal: Box<dyn FnMut(Instant) -> Result<Option<String>, String>> = match status {
        RECEIVE_LIMITED => {
            let mut peer = budget.oversized_peer();
            Box::new(move |deadline| peer.recv_text(deadline))
        }
        TEARDOWN_CLOSED => {
            let budget = budget.clone();
            Box::new(move |_| {
                budget.begin(Instant::now());
                Ok(None)
            })
        }
        _ => unreachable!(),
    };
    Cdp::from_transport_with(
        Box::new(RecordingRead {
            script: ClosingBackend {
                inbox: VecDeque::new(),
                closed: false,
                close_on: Box::new(close_on),
                fail: Box::new(|call| call["method"] == "Page.getFrameTree"),
                sent: Default::default(),
            },
            terminal,
        }),
        budget,
    )
}

fn assert_closed_readers(cdp: &Cdp, status: &str) {
    assert_eq!(cdp.connected().unwrap_err(), status);
    assert_eq!(cdp.refusal(), status);
    assert_eq!(cdp.unverified(), status);
    assert_eq!(cdp.page_changed(), status);
    cdp.unplaceable.set(true);
    assert_eq!(cdp.document_refusal(), status);
}

#[test]
fn recording_recv_keeps_receive_limit() {
    let budget = ReceiveBudget::default();
    let mut cdp = Cdp::from_transport_with(Box::new(budget.oversized_peer()), budget);
    assert_eq!(cdp.recv(Instant::now()).unwrap_err(), RECEIVE_LIMITED);
    assert_closed_readers(&cdp, RECEIVE_LIMITED);
}

#[test]
fn recording_send_keeps_receive_limit() {
    let budget = ReceiveBudget::default();
    let mut other = budget.oversized_peer();
    let mut cdp = Cdp::from_transport_with(Box::new(budget.oversized_peer()), budget);
    assert_eq!(
        other.recv_text(Instant::now()).unwrap_err(),
        RECEIVE_LIMITED
    );
    assert_eq!(
        cdp.send("Target.getTargets", json!({}), None).unwrap_err(),
        RECEIVE_LIMITED
    );
    assert_closed_readers(&cdp, RECEIVE_LIMITED);
}

#[test]
fn recording_recv_keeps_teardown_expiry() {
    let budget = ReceiveBudget::default();
    let mut cdp = Cdp::from_transport_with(Box::new(budget.oversized_peer()), budget);
    cdp.begin_teardown(Instant::now());
    assert_eq!(cdp.recv(Instant::now()).unwrap_err(), TEARDOWN_CLOSED);
    assert_closed_readers(&cdp, TEARDOWN_CLOSED);
}

#[test]
fn recording_send_keeps_teardown_expiry() {
    let budget = ReceiveBudget::default();
    let mut cdp = Cdp::from_transport_with(Box::new(budget.oversized_peer()), budget);
    cdp.begin_teardown(Instant::now());
    assert_eq!(
        cdp.send("Target.getTargets", json!({}), None).unwrap_err(),
        TEARDOWN_CLOSED
    );
    assert_closed_readers(&cdp, TEARDOWN_CLOSED);
}

#[test]
fn recording_attach_abandons_and_protects_after_a_limited_tree_read() {
    let mut enabled = false;
    let mut cdp = recording_read(RECEIVE_LIMITED, move |call| {
        enabled |= call["method"] == "Runtime.enable";
        enabled && call["method"] == "Page.getFrameTree"
    });
    assert_eq!(
        cdp.call(
            "Target.attachToTarget",
            json!({"targetId":"T","flatten":true}),
            None
        )
        .unwrap_err(),
        RECEIVE_LIMITED
    );
    assert!(!cdp.guards.contains_key("T"));
    assert!(cdp.abandoned.contains("T"));
    assert!(cdp.protected_targets.contains("T"));
}

fn assert_recording_probe_fails(status: &str, method: &str, params: Value) {
    let mut cdp = recording_read(status, nth("Target.attachToTarget", 1));
    cdp.targets.insert(
        "T".into(),
        json!({"targetId":"T","type":"page","url":"https://example.test/"}),
    );
    assert_eq!(cdp.call(method, params, None).unwrap_err(), status);
    assert!(!cdp.documents.contains_key("E"));
}

#[test]
fn recording_listing_fails_after_a_limited_probe_attach_read() {
    assert_recording_probe_fails(RECEIVE_LIMITED, "Target.getTargets", json!({}));
}

#[test]
fn recording_target_info_fails_after_a_limited_probe_attach_read() {
    assert_recording_probe_fails(
        RECEIVE_LIMITED,
        "Target.getTargetInfo",
        json!({"targetId":"E"}),
    );
}

#[test]
fn recording_listing_fails_after_an_expired_probe_attach_read() {
    assert_recording_probe_fails(TEARDOWN_CLOSED, "Target.getTargets", json!({}));
}

#[test]
fn recording_target_info_fails_after_an_expired_probe_attach_read() {
    assert_recording_probe_fails(
        TEARDOWN_CLOSED,
        "Target.getTargetInfo",
        json!({"targetId":"E"}),
    );
}

#[test]
fn recording_refresh_fails_after_a_limited_tree_read() {
    let mut cdp = recording_read(RECEIVE_LIMITED, nth("Page.getFrameTree", 1));
    guarded_error_page(&mut cdp);
    assert_eq!(
        cdp.refresh("T", super::OPTIONAL_STEP).unwrap_err(),
        RECEIVE_LIMITED
    );
}
