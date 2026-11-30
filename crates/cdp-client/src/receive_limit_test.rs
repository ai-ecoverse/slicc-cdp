use super::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

const MIB: u64 = 1024 * 1024;
const OLD_MESSAGES: u64 = 150_000;
const OLD_BYTES: u64 = 128 * MIB;

#[derive(Default)]
struct Log {
    served: usize,
    reads: usize,
    calls: usize,
    written: Vec<u8>,
    shutdowns: usize,
    dropped: bool,
    timeouts: Vec<Option<Duration>>,
}

enum Step {
    Bytes(Vec<u8>),
    Fill(usize, u8),
    Stall,
    Late(Duration, Vec<u8>),
    End,
}

struct Wire {
    steps: VecDeque<Step>,
    log: Rc<RefCell<Log>>,
}

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut log = self.log.borrow_mut();
        log.calls += 1;
        log.reads += 1;
        let served = match self.steps.front_mut() {
            None => return Err(std::io::ErrorKind::WouldBlock.into()),
            Some(Step::Stall) => {
                self.steps.pop_front();
                std::thread::sleep(Duration::from_millis(30));
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            Some(Step::End) => return Ok(0),
            Some(Step::Late(pause, bytes)) => {
                std::thread::sleep(*pause);
                let n = buf.len().min(bytes.len());
                buf[..n].copy_from_slice(&bytes[..n]);
                bytes.drain(..n);
                (n, bytes.is_empty())
            }
            Some(Step::Bytes(bytes)) => {
                let n = buf.len().min(bytes.len());
                buf[..n].copy_from_slice(&bytes[..n]);
                bytes.drain(..n);
                (n, bytes.is_empty())
            }
            Some(Step::Fill(left, byte)) => {
                let n = buf.len().min(*left);
                buf[..n].fill(*byte);
                *left -= n;
                (n, *left == 0)
            }
        };
        if served.1 {
            self.steps.pop_front();
        }
        log.served += served.0;
        Ok(served.0)
    }
}

impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut log = self.log.borrow_mut();
        log.calls += 1;
        log.written.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.log.borrow_mut().calls += 1;
        Ok(())
    }
}

impl ReadWrite for Wire {
    fn set_nonblocking(&mut self, _on: bool) -> std::io::Result<()> {
        self.log.borrow_mut().calls += 1;
        Ok(())
    }

    fn read_timeout(&self) -> std::io::Result<Option<Duration>> {
        self.log.borrow_mut().calls += 1;
        Ok(Some(READ_SLICE))
    }

    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> std::io::Result<()> {
        let mut log = self.log.borrow_mut();
        log.calls += 1;
        log.timeouts.push(timeout);
        Ok(())
    }

    fn shutdown_both(&mut self) -> std::io::Result<()> {
        let mut log = self.log.borrow_mut();
        log.calls += 1;
        log.shutdowns += 1;
        Ok(())
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.log.borrow_mut().dropped = true;
    }
}

fn wire(steps: Vec<Step>) -> (Box<dyn ReadWrite>, Rc<RefCell<Log>>) {
    let log = Rc::new(RefCell::new(Log::default()));
    (
        Box::new(Wire {
            steps: steps.into(),
            log: log.clone(),
        }),
        log,
    )
}

fn capped(steps: Vec<Step>, budget: &ReceiveBudget) -> (Capped, Rc<RefCell<Log>>) {
    let (stream, log) = wire(steps);
    (Capped::new(stream, Vec::new(), budget.clone()), log)
}

impl ReceiveBudget {
    pub(crate) fn oversized_peer(&self) -> Capped {
        capped(
            vec![Step::Bytes(header(true, 1, RECEIVE_MESSAGE_LIMIT + 1))],
            self,
        )
        .0
    }
}

#[test]
fn recording_write_requires_timeout_support_only_after_teardown_starts() {
    use std::io::ErrorKind::{TimedOut, Unsupported};
    for (deadline, expected, writes) in [
        (None, Ok(1), 1),
        (Some(later()), Err(Unsupported), 0),
        (Some(Instant::now()), Err(TimedOut), 0),
    ] {
        let budget = ReceiveBudget::default();
        if let Some(end) = deadline {
            budget.begin(end);
        }
        let log = Rc::new(RefCell::new(Log::default()));
        let mut stream = Deadlined {
            inner: Wire {
                steps: VecDeque::new(),
                log: log.clone(),
            },
            deadline: Rc::default(),
            budget,
        };
        assert_eq!(stream.write(b"x").map_err(|err| err.kind()), expected);
        assert_eq!(log.borrow().calls, writes);
    }
}

fn header(fin: bool, opcode: u8, len: u64) -> Vec<u8> {
    let mut out = vec![if fin { 0x80 } else { 0 } | opcode];
    if len < 126 {
        out.push(len as u8);
    } else if len <= 0xffff {
        out.push(126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&len.to_be_bytes());
    }
    out
}

fn frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = header(fin, opcode, payload.len() as u64);
    out.extend_from_slice(payload);
    out
}

fn text(payload: &str) -> Vec<u8> {
    frame(true, 0x1, payload.as_bytes())
}

fn soon() -> Instant {
    Instant::now() + Duration::from_millis(10)
}

fn later() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

fn charged(budget: &ReceiveBudget) -> (u64, u64) {
    let charges = budget.0.borrow();
    (charges.bytes, charges.messages)
}

fn limited(dimension: Dimension, observed: u64, limit: u64) -> Option<ReceiveLimit> {
    Some(ReceiveLimit {
        dimension,
        observed,
        limit,
    })
}

#[test]
fn a_declared_length_above_the_message_ceiling_is_refused_before_any_payload_byte_is_read() {
    for declared in [RECEIVE_MESSAGE_LIMIT + 1, 4 * 1024 * MIB, u64::MAX] {
        let budget = ReceiveBudget::default();
        let head = header(true, 0x1, declared);
        let (mut ws, log) = capped(
            vec![Step::Bytes(head.clone()), Step::Fill(64 * 1024, b'x')],
            &budget,
        );
        assert_eq!(ws.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
        assert_eq!(log.borrow().served, head.len());
        assert!(log.borrow().served < head.len() + 1);
        assert_eq!(
            budget.limited(),
            limited(Dimension::MessageSize, declared, RECEIVE_MESSAGE_LIMIT)
        );
        assert_eq!(charged(&budget), (0, 0));
        assert_eq!(ws.message.capacity(), 0);
    }
}

#[test]
fn the_126_and_127_length_forms_and_masked_frames_are_charged_by_their_real_header_size() {
    let budget = ReceiveBudget::default();
    let medium = "m".repeat(200);
    let mut long = vec![0x81, 127];
    long.extend_from_slice(&5u64.to_be_bytes());
    long.extend_from_slice(b"short");
    let mut masked = vec![0x81, 0x80 | 3, 1, 2, 3, 4];
    masked.extend(
        b"abc"
            .iter()
            .enumerate()
            .map(|(i, byte)| byte ^ [1, 2, 3, 4][i % 4]),
    );
    let mut steps = vec![
        Step::Bytes(text(&medium)),
        Step::Bytes(long),
        Step::Bytes(masked),
    ];
    steps.push(Step::Bytes(text(&"l".repeat(70_000))));
    let (mut ws, _) = capped(steps, &budget);
    assert_eq!(
        ws.recv_text(later()).unwrap().as_deref(),
        Some(medium.as_str())
    );
    assert_eq!(charged(&budget), (4 + 200, 1));
    assert_eq!(ws.recv_text(later()).unwrap().as_deref(), Some("short"));
    assert_eq!(charged(&budget), (204 + 10 + 5, 2));
    assert_eq!(ws.recv_text(later()).unwrap().as_deref(), Some("abc"));
    assert_eq!(charged(&budget), (219 + 6 + 3, 3));
    assert_eq!(
        ws.recv_text(later()).unwrap().map(|text| text.len()),
        Some(70_000)
    );
    assert_eq!(charged(&budget), (228 + 10 + 70_000, 4));
}

#[test]
fn fragments_add_up_against_one_message_ceiling_and_the_crossing_fragment_is_not_read() {
    let half = (RECEIVE_MESSAGE_LIMIT / 2) as usize;
    let budget = ReceiveBudget::default();
    let steps = vec![
        Step::Bytes(header(false, 0x1, half as u64)),
        Step::Fill(half, b'a'),
        Step::Bytes(header(true, 0x0, half as u64)),
        Step::Fill(half, b'b'),
    ];
    let (mut ws, _) = capped(steps, &budget);
    let whole = ws.recv_text(later()).unwrap().unwrap();
    assert_eq!(whole.len() as u64, RECEIVE_MESSAGE_LIMIT);
    assert_eq!(charged(&budget), (2 * (10 + half as u64), 1));
    let budget = ReceiveBudget::default();
    let steps = vec![
        Step::Bytes(header(false, 0x1, half as u64)),
        Step::Fill(half, b'a'),
        Step::Bytes(header(false, 0x0, half as u64)),
        Step::Fill(half, b'b'),
        Step::Bytes(header(true, 0x0, 1)),
        Step::Bytes(b"c".to_vec()),
    ];
    let (mut ws, log) = capped(steps, &budget);
    assert_eq!(ws.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    assert_eq!(log.borrow().served, 2 * (10 + half) + 2);
    assert_eq!(
        budget.limited(),
        limited(
            Dimension::MessageSize,
            RECEIVE_MESSAGE_LIMIT + 1,
            RECEIVE_MESSAGE_LIMIT
        )
    );
}

#[test]
fn empty_continuations_charge_their_headers_and_share_the_message_slot() {
    let budget = ReceiveBudget::default();
    let mut steps = vec![Step::Bytes(frame(false, 0x1, b"ab"))];
    for _ in 0..3 {
        steps.push(Step::Bytes(frame(false, 0x0, b"")));
    }
    steps.push(Step::Bytes(frame(true, 0x0, b"c")));
    let (mut ws, _) = capped(steps, &budget);
    assert_eq!(ws.recv_text(later()).unwrap().as_deref(), Some("abc"));
    assert_eq!(charged(&budget), (4 + 3 * 2 + 3, 1));
}

#[test]
fn control_frames_charge_bytes_but_take_no_message_slot_and_pings_are_answered_inside_a_message() {
    let budget = ReceiveBudget::default();
    let steps = vec![
        Step::Bytes(frame(false, 0x1, b"he")),
        Step::Bytes(frame(true, 0x9, b"abc")),
        Step::Bytes(frame(true, 0xA, b"")),
        Step::Bytes(frame(true, 0x0, b"llo")),
    ];
    let (mut ws, log) = capped(steps, &budget);
    assert_eq!(ws.recv_text(later()).unwrap().as_deref(), Some("hello"));
    assert_eq!(charged(&budget), (4 + 5 + 2 + 5, 1));
    assert_eq!(
        log.borrow().written,
        encode_client_frame(0xA, b"abc", mask_key(3))
    );
    let budget = raised(128);
    budget.0.borrow_mut().bytes = 4 + 5 + 2 + 5;
    budget.0.borrow_mut().messages = OLD_MESSAGES - 1;
    let (mut ws, _) = capped(
        vec![
            Step::Bytes(frame(true, 0x9, b"")),
            Step::Bytes(frame(true, 0xA, b"x")),
            Step::Bytes(text("last")),
        ],
        &budget,
    );
    assert_eq!(ws.recv_text(later()).unwrap().as_deref(), Some("last"));
    assert_eq!(budget.limited(), None);
    assert_eq!(charged(&budget), (16 + 2 + 3 + 6, OLD_MESSAGES));
}

#[test]
fn exactly_twelve_mebibytes_is_accepted_and_one_byte_more_is_refused() {
    let exact = RECEIVE_MESSAGE_LIMIT as usize;
    let budget = ReceiveBudget::default();
    let (mut ws, _) = capped(
        vec![
            Step::Bytes(header(true, 0x1, exact as u64)),
            Step::Fill(exact, b'x'),
        ],
        &budget,
    );
    assert_eq!(
        ws.recv_text(later()).unwrap().map(|text| text.len()),
        Some(exact)
    );
    assert_eq!(budget.limited(), None);
    let budget = ReceiveBudget::default();
    let (mut ws, log) = capped(
        vec![
            Step::Bytes(header(true, 0x1, exact as u64 + 1)),
            Step::Fill(exact + 1, b'x'),
        ],
        &budget,
    );
    assert_eq!(ws.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    assert_eq!(log.borrow().served, 10);
}

#[test]
fn the_150000th_message_is_accepted_and_the_150001st_is_refused_before_its_payload() {
    let budget = raised(128);
    let count = OLD_MESSAGES as usize;
    let mut bytes = Vec::with_capacity((count + 1) * 4);
    for _ in 0..=count {
        bytes.extend_from_slice(&text("{}"));
    }
    let (mut ws, log) = capped(vec![Step::Bytes(bytes)], &budget);
    for _ in 0..count {
        assert_eq!(ws.recv_text(later()).unwrap().as_deref(), Some("{}"));
    }
    assert_eq!(
        charged(&budget),
        (4 * OLD_MESSAGES, OLD_MESSAGES)
    );
    assert_eq!(budget.limited(), None);
    assert_eq!(ws.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    assert_eq!(log.borrow().served, count * 4 + 2);
    assert_eq!(
        budget.limited(),
        limited(
            Dimension::Messages,
            OLD_MESSAGES + 1,
            OLD_MESSAGES
        )
    );
}

#[test]
fn the_frame_that_would_cross_128_mebibytes_is_refused_before_its_payload_is_read() {
    let size = RECEIVE_MESSAGE_LIMIT as usize;
    let budget = raised(128);
    let mut steps = Vec::new();
    for _ in 0..11 {
        steps.push(Step::Bytes(header(true, 0x1, size as u64)));
        steps.push(Step::Fill(size, b'x'));
    }
    let (mut ws, log) = capped(steps, &budget);
    for _ in 0..10 {
        assert_eq!(
            ws.recv_text(later()).unwrap().map(|text| text.len()),
            Some(size)
        );
    }
    assert_eq!(ws.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    assert_eq!(log.borrow().served, 10 * (10 + size) + 10);
    assert_eq!(
        budget.limited(),
        limited(
            Dimension::Bytes,
            11 * (10 + size as u64),
            OLD_BYTES
        )
    );
    let budget = raised(128);
    budget.0.borrow_mut().bytes = OLD_BYTES - 10;
    let (mut ws, log) = capped(
        vec![Step::Bytes(text("12345678")), Step::Bytes(text("x"))],
        &budget,
    );
    assert_eq!(ws.recv_text(later()).unwrap().as_deref(), Some("12345678"));
    assert_eq!(charged(&budget).0, OLD_BYTES);
    assert_eq!(ws.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    assert_eq!(log.borrow().served, 10 + 2);
    assert_eq!(
        budget.limited(),
        limited(
            Dimension::Bytes,
            OLD_BYTES + 3,
            OLD_BYTES
        )
    );
}

#[test]
fn a_header_payload_and_reservation_split_across_polls_are_charged_once() {
    let budget = ReceiveBudget::default();
    let mut first = header(false, 0x1, 200);
    let payload = vec![b'p'; 200];
    let steps = vec![
        Step::Bytes(first.drain(..1).collect()),
        Step::Stall,
        Step::Bytes(first.drain(..1).collect()),
        Step::Stall,
        Step::Bytes(first.clone()),
        Step::Stall,
        Step::Bytes(payload[..120].to_vec()),
        Step::Stall,
        Step::Bytes(payload[120..].to_vec()),
        Step::Stall,
        Step::Bytes(vec![0x80]),
        Step::Stall,
        Step::Bytes(vec![1, b'!']),
    ];
    let (mut ws, _) = capped(steps, &budget);
    let mut polls = 0;
    let received = loop {
        polls += 1;
        assert!(polls <= 1000, "no progress after {polls} polls");
        if let Some(text) = ws.recv_text(soon()).unwrap() {
            break text;
        }
        assert!(charged(&budget).1 <= 1);
    };
    assert_eq!(received, format!("{}!", "p".repeat(200)));
    assert!(polls >= 7, "{polls}");
    assert_eq!(charged(&budget), (4 + 200 + 2 + 1, 1));
}

#[test]
fn the_latch_shuts_the_stream_down_once_and_no_later_call_touches_it() {
    let budget = ReceiveBudget::default();
    let (mut ws, log) = capped(
        vec![
            Step::Bytes(text("ok")),
            Step::Bytes(header(true, 0x1, RECEIVE_MESSAGE_LIMIT + 1)),
            Step::Fill(1024, b'x'),
        ],
        &budget,
    );
    assert_eq!(ws.recv_text(later()).unwrap().as_deref(), Some("ok"));
    assert_eq!(ws.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    let calls = log.borrow().calls;
    assert_eq!(log.borrow().shutdowns, 1);
    assert!(log.borrow().dropped);
    assert!(
        ws.stream.is_none()
            && ws.early.is_empty()
            && ws.message.capacity() == 0
            && ws.frame.is_none()
    );
    for _ in 0..3 {
        assert_eq!(ws.send_text("{}"), Err(RECEIVE_LIMITED.to_string()));
        assert_eq!(ws.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    }
    assert_eq!(log.borrow().calls, calls);
    assert_eq!(log.borrow().shutdowns, 1);
    assert!(log.borrow().written.is_empty());
    assert_eq!(ws.receive_limit(), budget.limited());
}

#[test]
fn an_expired_deadline_still_reads_bytes_already_available_and_then_reports_no_message() {
    let budget = ReceiveBudget::default();
    let (mut ws, log) = capped(vec![Step::Bytes(text("ok"))], &budget);
    let past = Instant::now();
    assert_eq!(ws.recv_text(past).unwrap().as_deref(), Some("ok"));
    let reads = log.borrow().reads;
    assert_eq!(ws.recv_text(past), Ok(None));
    assert_eq!(log.borrow().reads, reads + 1);
}

#[test]
fn a_latch_on_one_connection_closes_every_connection_of_the_recording_without_reading() {
    let budget = ReceiveBudget::default();
    let (mut first, first_log) = capped(
        vec![Step::Bytes(header(true, 0x1, RECEIVE_MESSAGE_LIMIT + 1))],
        &budget,
    );
    let (mut second, second_log) = capped(vec![Step::Bytes(text("unread"))], &budget);
    assert_eq!(first.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    assert_eq!(second.send_text("{}"), Err(RECEIVE_LIMITED.to_string()));
    assert_eq!(second.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    let second_log = second_log.borrow();
    assert_eq!(
        (second_log.reads, second_log.served, second_log.shutdowns),
        (0, 0, 1)
    );
    assert!(second_log.written.is_empty() && second_log.dropped);
    assert_eq!(first_log.borrow().shutdowns, 1);
}

#[test]
fn a_replacement_connection_continues_the_recording_budget() {
    let budget = raised(128);
    budget.0.borrow_mut().messages = OLD_MESSAGES - 2;
    let (mut first, _) = capped(vec![Step::Bytes(text("a"))], &budget);
    assert_eq!(first.recv_text(later()).unwrap().as_deref(), Some("a"));
    drop(first);
    let (mut second, log) = capped(
        vec![Step::Bytes(text("b")), Step::Bytes(text("c"))],
        &budget,
    );
    assert_eq!(second.recv_text(later()).unwrap().as_deref(), Some("b"));
    assert_eq!(charged(&budget).1, OLD_MESSAGES);
    assert_eq!(second.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    assert_eq!(log.borrow().served, 3 + 2);
    assert_eq!(
        budget.limited(),
        limited(
            Dimension::Messages,
            OLD_MESSAGES + 1,
            OLD_MESSAGES
        )
    );
}

#[test]
fn a_capped_send_writes_without_reading_ahead_and_a_peer_close_arrives_in_order() {
    let budget = ReceiveBudget::default();
    let mut close = vec![0x88, 4];
    close.extend_from_slice(&1011u16.to_be_bytes());
    close.extend_from_slice(b"go");
    let mut queued = text("before");
    queued.extend(close);
    let (mut ws, log) = capped(
        vec![Step::Bytes(queued), Step::Bytes(text("after"))],
        &budget,
    );
    ws.send_text("{}").unwrap();
    assert_eq!(log.borrow().reads, 0);
    assert_eq!(
        log.borrow().written,
        encode_client_frame(0x1, b"{}", mask_key(2))
    );
    assert_eq!(ws.recv_text(later()).unwrap().as_deref(), Some("before"));
    assert_eq!(
        ws.recv_text(later()),
        Err("websocket closed 1011 go\n".to_string())
    );
    assert_eq!(
        ws.send_text("{}"),
        Err("websocket closed 1011 go\n".to_string())
    );
    assert_eq!(
        ws.recv_text(later()),
        Err("websocket closed 1011 go\n".to_string())
    );
    assert_eq!(budget.limited(), None);
}

#[test]
fn frames_outside_the_protocol_close_the_connection_before_their_payload_is_read() {
    let mut cases = vec![
        frame(true, 0x2, b"bin"),
        frame(true, 0x0, b"orphan"),
        frame(true, 0x3, b"op"),
        frame(false, 0x9, b""),
    ];
    let mut long_ping = header(true, 0x9, 126);
    long_ping.extend(vec![0; 126]);
    cases.push(long_ping);
    let mut interleaved = frame(false, 0x1, b"a");
    interleaved.extend(frame(true, 0x1, b"b"));
    cases.push(interleaved);
    for case in cases {
        let budget = ReceiveBudget::default();
        let (mut ws, log) = capped(vec![Step::Bytes(case)], &budget);
        assert_eq!(ws.recv_text(later()), Err(REFUSED_FRAME.to_string()));
        let calls = log.borrow().calls;
        assert_eq!(log.borrow().shutdowns, 1);
        assert_eq!(ws.recv_text(later()), Err(REFUSED_FRAME.to_string()));
        assert_eq!(ws.send_text("{}"), Err(REFUSED_FRAME.to_string()));
        assert_eq!(log.borrow().calls, calls);
        assert_eq!(budget.limited(), None);
    }
}

fn upgrade(response: &[u8], budget: &ReceiveBudget) -> (Result<Capped, String>, Rc<RefCell<Log>>) {
    let (stream, log) = wire(vec![Step::Bytes(response.to_vec())]);
    let parts = parse_url("ws://127.0.0.1:9300/devtools/browser/fixture").unwrap();
    (capped_upgrade(&parts, stream, budget.clone(), later()), log)
}

const SWITCHING: &str = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: x\r\n";

#[test]
fn bytes_after_the_upgrade_response_go_through_the_same_admission() {
    let budget = ReceiveBudget::default();
    let mut response = format!("{SWITCHING}\r\n").into_bytes();
    response.extend(text("early"));
    response.extend(header(true, 0x1, RECEIVE_MESSAGE_LIMIT + 1));
    response.extend(vec![b'x'; 512]);
    let (ws, log) = upgrade(&response, &budget);
    let mut ws = ws.unwrap();
    assert!(String::from_utf8_lossy(&log.borrow().written)
        .starts_with("GET /devtools/browser/fixture HTTP/1.1\r\n"));
    let reads = log.borrow().reads;
    assert_eq!(ws.recv_text(later()).unwrap().as_deref(), Some("early"));
    assert_eq!(charged(&budget), (7, 1));
    assert_eq!(ws.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    assert_eq!(log.borrow().reads, reads);
    assert!(log.borrow().dropped);
}

#[test]
fn a_zero_length_pump_delivers_frames_buffered_before_teardown() {
    let budget = ReceiveBudget::default();
    let mut response = format!("{SWITCHING}\r\n").into_bytes();
    let event = serde_json::json!({"method":"Page.loadEventFired","params":{"timestamp":1}});
    response.extend(text(&event.to_string()));
    let (ws, log) = upgrade(&response, &budget);
    let reads = log.borrow().reads;
    let mut cdp = crate::cdp::Cdp::from_transport_with(Box::new(ws.unwrap()), budget);
    cdp.begin_teardown(Instant::now() + Duration::from_secs(30));
    assert_eq!(cdp.pump(Instant::now()), Ok(true));
    assert_eq!(cdp.events().last(), Some(&event));
    assert_eq!(log.borrow().reads, reads);
}

#[test]
fn an_upgrade_with_a_body_or_an_extension_is_refused_and_an_error_status_keeps_its_text() {
    let budget = ReceiveBudget::default();
    for extra in [
        "Content-Length: 5\r\n",
        "Transfer-Encoding: chunked\r\n",
        "Sec-WebSocket-Extensions: permessage-deflate\r\n",
    ] {
        let (refused, _) = upgrade(format!("{SWITCHING}{extra}\r\nhello").as_bytes(), &budget);
        assert_eq!(refused.err().as_deref(), Some("the WebSocket upgrade carried a body or an extension this connection does not accept\n"));
    }
    let (accepted, _) = upgrade(
        format!("{SWITCHING}Content-Length: 0\r\n\r\n").as_bytes(),
        &budget,
    );
    assert!(accepted.is_ok());
    let (missing, _) = upgrade(
        b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\n\r\nNo target",
        &budget,
    );
    assert_eq!(missing.err().as_deref(), Some("HTTP 404\nNo target\n"));
    assert_eq!(charged(&budget), (0, 0));
}

fn split_upgrade(response: &[u8], first: usize) -> Result<Capped, String> {
    let (stream, _) = wire(vec![
        Step::Bytes(response[..first].to_vec()),
        Step::Bytes(response[first..].to_vec()),
    ]);
    let parts = parse_url("ws://127.0.0.1:9300/devtools/browser/fixture").unwrap();
    capped_upgrade(&parts, stream, ReceiveBudget::default(), later())
}

fn head_of(total: usize) -> Vec<u8> {
    let fixed = SWITCHING.len() + "X-Pad: ".len() + 4;
    format!("{SWITCHING}X-Pad: {}\r\n\r\n", "p".repeat(total - fixed)).into_bytes()
}

#[test]
fn the_upgrade_head_bound_includes_its_delimiter_even_when_the_terminator_arrives_in_the_last_chunk(
) {
    let exact = head_of(UPGRADE_HEAD_LIMIT);
    assert_eq!(exact.len(), UPGRADE_HEAD_LIMIT);
    assert!(split_upgrade(&exact, 65_000).is_ok());
    for total in [
        UPGRADE_HEAD_LIMIT + 1,
        UPGRADE_HEAD_LIMIT + 2,
        UPGRADE_HEAD_LIMIT + 3,
        UPGRADE_HEAD_LIMIT + 100,
    ] {
        let over = head_of(total);
        assert_eq!(
            split_upgrade(&over, 65_000).err().as_deref(),
            Some("HTTP headers too large\n"),
            "{total}"
        );
    }
}

#[test]
fn an_upgrade_with_more_than_one_content_length_header_is_refused_even_when_every_one_is_zero() {
    let refused =
        "the WebSocket upgrade carried a body or an extension this connection does not accept\n";
    let budget = ReceiveBudget::default();
    for extra in [
        "Content-Length: 0\r\nContent-Length: 5\r\n",
        "Content-Length: 5\r\nContent-Length: 0\r\n",
        "content-length: 0\r\nCONTENT-LENGTH: 1\r\n",
        "Content-Length: 0\r\nContent-Length: 0\r\n",
        "content-length: 0\r\nCONTENT-LENGTH: 0\r\n",
        "Content-Length: 0\r\nTransfer-Encoding: chunked\r\n",
        "Content-Length: 0\r\nSec-WebSocket-Extensions: permessage-deflate\r\n",
    ] {
        let (result, _) = upgrade(format!("{SWITCHING}{extra}\r\n").as_bytes(), &budget);
        assert_eq!(result.err().as_deref(), Some(refused), "{extra}");
    }
    let (accepted, _) = upgrade(
        format!("{SWITCHING}Content-Length: 0\r\n\r\n").as_bytes(),
        &budget,
    );
    assert!(accepted.is_ok());
}

#[test]
fn the_upgrade_deadline_ends_a_read_loop_that_keeps_receiving_bytes_below_the_tls_layer() {
    let (sent, received) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let log = Rc::new(RefCell::new(Log::default()));
        let steps = (0..100_000)
            .map(|_| Step::Late(Duration::from_millis(1), vec![0x17]))
            .collect();
        let deadline = Instant::now() + Duration::from_millis(50);
        let armed = Rc::new(std::cell::Cell::new(Some(deadline)));
        let mut stream = Deadlined {
            budget: ReceiveBudget::default(),
            inner: Wire {
                steps,
                log: log.clone(),
            },
            deadline: Rc::clone(&armed),
        };
        let mut record = vec![0u8; 100_000];
        let error = stream.read_exact(&mut record).err().map(|err| err.kind());
        let ended = Instant::now();
        let reads = log.borrow().reads;
        let timeouts = log.borrow().timeouts.clone();
        armed.set(None);
        let after = stream.read(&mut record[..1]).map_err(|err| err.kind());
        let unchanged = log.borrow().timeouts.len() == timeouts.len();
        let _ = sent.send((error, ended >= deadline, reads, timeouts, after, unchanged));
    });
    let (error, late, reads, timeouts, after, unchanged) = received
        .recv_timeout(Duration::from_secs(30))
        .expect("the read loop kept running past the upgrade deadline");
    assert_eq!(error, Some(std::io::ErrorKind::TimedOut));
    assert!(late);
    assert!(reads < 100_000, "{reads}");
    assert_eq!(timeouts.len(), reads);
    assert!(
        timeouts.iter().all(|timeout| timeout
            .is_some_and(|timeout| !timeout.is_zero() && timeout <= Duration::from_millis(50))),
        "{timeouts:?}"
    );
    assert_eq!(after, Ok(1));
    assert!(unchanged);
}

#[test]
fn a_latched_budget_writes_no_upgrade_request_and_reads_nothing() {
    let budget = ReceiveBudget::default();
    let (mut ws, _) = capped(
        vec![Step::Bytes(header(true, 0x1, RECEIVE_MESSAGE_LIMIT + 1))],
        &budget,
    );
    assert_eq!(ws.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    assert!(budget.limited().is_some());
    let (refused, log) = upgrade(format!("{SWITCHING}\r\n").as_bytes(), &budget);
    assert_eq!(refused.err().as_deref(), Some(RECEIVE_LIMITED));
    assert!(log.borrow().written.is_empty());
    assert_eq!(log.borrow().reads, 0);
    assert_eq!(log.borrow().shutdowns, 1);
    let (stream, log) = wire(vec![Step::Bytes(text("late"))]);
    assert_eq!(
        capped_over(stream, budget.clone()).err().as_deref(),
        Some(RECEIVE_LIMITED)
    );
    assert_eq!(log.borrow().reads, 0);
    assert_eq!(log.borrow().shutdowns, 1);
}

#[test]
fn a_latched_budget_dials_no_connection() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    assert!(!(9222..=9229).contains(&port));
    listener.set_nonblocking(true).unwrap();
    let budget = ReceiveBudget::default();
    let (mut ws, _) = capped(
        vec![Step::Bytes(header(true, 0x1, RECEIVE_MESSAGE_LIMIT + 1))],
        &budget,
    );
    assert_eq!(ws.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    let url = format!("ws://127.0.0.1:{port}/devtools/browser/fixture");
    assert_eq!(
        ws_connect_with(&url, budget.clone()).err().as_deref(),
        Some(RECEIVE_LIMITED)
    );
    assert_eq!(
        crate::cdp::Cdp::connect_with(&url, budget.clone())
            .err()
            .as_deref(),
        Some(RECEIVE_LIMITED)
    );
    match listener.accept() {
        Err(err) => assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock),
        Ok((_, peer)) => panic!("a latched budget dialed {peer}"),
    }
}

fn transcripts() -> Vec<(usize, Vec<Step>)> {
    let mut close = vec![0x88, 4];
    close.extend_from_slice(&1000u16.to_be_bytes());
    close.extend_from_slice(b"ok");
    let mut masked = vec![0x81, 0x80 | 2, 9, 8, 7, 6];
    masked.extend([b'h' ^ 9, b'i' ^ 8]);
    vec![
        (
            5,
            vec![
                Step::Bytes(text("{\"id\":1,\"result\":{}}")),
                Step::Bytes(text(&"w".repeat(300))),
                Step::Bytes(text(&"z".repeat(70_000))),
                Step::End,
            ],
        ),
        (
            2,
            vec![
                Step::Bytes(frame(false, 0x1, b"par")),
                Step::Bytes(frame(true, 0x9, b"p")),
                Step::Bytes(frame(true, 0x0, b"ts")),
                Step::Bytes(text("late")),
            ],
        ),
        (
            3,
            vec![
                Step::Bytes(text("first")),
                Step::Bytes(close),
                Step::Bytes(text("late")),
            ],
        ),
        (
            3,
            vec![
                Step::Bytes(masked),
                Step::Bytes(frame(true, 0xA, b"")),
                Step::End,
                Step::Bytes(text("gone")),
            ],
        ),
        (
            5,
            vec![
                Step::Bytes(frame(true, 0x1, &[0xff, 0xfe])),
                Step::Bytes(text("next")),
                Step::Stall,
                Step::Bytes(text("after")),
                Step::End,
            ],
        ),
    ]
}

fn replay(
    want: usize,
    mut recv: impl FnMut() -> Result<Option<String>, String>,
) -> Vec<Result<Option<String>, String>> {
    let mut seen = Vec::new();
    let mut polls = 0;
    while seen.len() < want {
        polls += 1;
        assert!(polls <= 10_000, "no progress after {polls} polls");
        let next = recv();
        if next != Ok(None) {
            seen.push(next);
        }
    }
    seen
}

#[test]
fn identical_transcripts_read_the_same_through_the_default_and_the_capped_constructor() {
    for (index, ((want, plain), (_, capped_steps))) in
        transcripts().into_iter().zip(transcripts()).enumerate()
    {
        let (stream, plain_log) = wire(plain);
        let mut default = Ws {
            stream,
            buf: Vec::new(),
            fragments: Vec::new(),
            kind: 0,
            closed: None,
        };
        let budget = ReceiveBudget::default();
        let (mut ws, capped_log) = capped(capped_steps, &budget);
        let expected = replay(want, || default.recv_text(soon()));
        let found = replay(want, || ws.recv_text(soon()));
        assert_eq!(found, expected, "transcript {index}");
        assert_eq!(
            capped_log.borrow().written,
            plain_log.borrow().written,
            "transcript {index}"
        );
        assert_eq!(capped_log.borrow().shutdowns, 0);
        assert_eq!(budget.limited(), None);
    }
}

fn raised(mib: u64) -> ReceiveBudget {
    ReceiveBudget::new(ReceiveLimits::from_mib(mib).unwrap())
}

#[test]
fn the_message_count_scales_with_the_byte_limit_rounding_down() {
    assert_eq!(ReceiveBudget::default().limits(), None);
    assert_eq!(
        ReceiveLimits::from_mib(128),
        Some(ReceiveLimits {
            messages: OLD_MESSAGES,
            bytes: OLD_BYTES
        })
    );
    for (mib, messages) in [
        (1, 1_171),
        (2, 2_343),
        (3, 3_515),
        (127, 148_828),
        (129, 151_171),
        (256, 300_000),
        (1024, 1_200_000),
        (RECEIVE_LIMIT_MAX_MIB, 1_228_800_000),
    ] {
        assert_eq!(
            ReceiveLimits::from_mib(mib),
            Some(ReceiveLimits {
                messages,
                bytes: mib * MIB
            }),
            "{mib}"
        );
        assert_eq!(raised(mib).limits().map(|limits| limits.messages), Some(messages));
    }
    assert_eq!(RECEIVE_LIMIT_MAX_MIB, 1_048_576);
    assert_eq!(ReceiveLimits::from_mib(u64::MAX), None);
    assert_eq!(ReceiveLimits::from_mib(u64::MAX / 150_000 + 1), None);
    assert_eq!(ReceiveLimits::from_mib(u64::MAX / MIB + 1), None);
}

#[test]
fn the_default_budget_passes_150000_messages_and_128_mebibytes_without_a_limit() {
    let budget = ReceiveBudget::default();
    let count = OLD_MESSAGES as usize + 1_000;
    let mut bytes = Vec::with_capacity(count * 4);
    for _ in 0..count {
        bytes.extend_from_slice(&text("{}"));
    }
    let (mut ws, _) = capped(vec![Step::Bytes(bytes)], &budget);
    for index in 0..count {
        assert_eq!(
            ws.recv_text(later()).unwrap().as_deref(),
            Some("{}"),
            "{index}"
        );
    }
    assert_eq!(charged(&budget), (4 * count as u64, count as u64));
    assert_eq!(budget.limited(), None);
    let size = RECEIVE_MESSAGE_LIMIT as usize;
    let mut steps = Vec::new();
    for _ in 0..12 {
        steps.push(Step::Bytes(header(true, 0x1, size as u64)));
        steps.push(Step::Fill(size, b'x'));
    }
    steps.push(Step::Bytes(text("after")));
    let (mut ws, log) = capped(steps, &budget);
    for _ in 0..12 {
        assert_eq!(
            ws.recv_text(later()).unwrap().map(|text| text.len()),
            Some(size)
        );
    }
    assert_eq!(ws.recv_text(later()).unwrap().as_deref(), Some("after"));
    assert!(charged(&budget).0 > OLD_BYTES + 16 * MIB);
    assert_eq!(charged(&budget).1, count as u64 + 13);
    assert_eq!(budget.limited(), None);
    assert_eq!(log.borrow().shutdowns, 0);
    let budget = ReceiveBudget::default();
    budget.0.borrow_mut().bytes = u64::MAX - 4;
    budget.0.borrow_mut().messages = u64::MAX - 1;
    let (mut ws, _) = capped(vec![Step::Bytes(text("one")), Step::Bytes(text("two"))], &budget);
    assert_eq!(ws.recv_text(later()).unwrap().as_deref(), Some("one"));
    assert_eq!(ws.recv_text(later()).unwrap().as_deref(), Some("two"));
    assert_eq!(charged(&budget), (u64::MAX, u64::MAX));
    assert_eq!(budget.limited(), None);
}

#[test]
fn a_256_mebibyte_budget_passes_128_mebibytes_and_refuses_only_the_frame_that_crosses_256() {
    let size = RECEIVE_MESSAGE_LIMIT as usize;
    let budget = raised(256);
    let mut steps = Vec::new();
    for _ in 0..22 {
        steps.push(Step::Bytes(header(true, 0x1, size as u64)));
        steps.push(Step::Fill(size, b'x'));
    }
    let (mut ws, log) = capped(steps, &budget);
    for _ in 0..21 {
        assert_eq!(
            ws.recv_text(later()).unwrap().map(|text| text.len()),
            Some(size)
        );
    }
    assert!(charged(&budget).0 > OLD_BYTES);
    assert_eq!(budget.limited(), None);
    assert_eq!(ws.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    assert_eq!(log.borrow().served, 21 * (10 + size) + 10);
    assert_eq!(
        budget.limited(),
        limited(Dimension::Bytes, 22 * (10 + size as u64), 256 * MIB)
    );
    let budget = raised(256);
    budget.0.borrow_mut().bytes = 256 * MIB - 10;
    let (mut ws, log) = capped(
        vec![Step::Bytes(text("12345678")), Step::Bytes(text("x"))],
        &budget,
    );
    assert_eq!(ws.recv_text(later()).unwrap().as_deref(), Some("12345678"));
    assert_eq!(charged(&budget).0, 256 * MIB);
    assert_eq!(budget.limited(), None);
    assert_eq!(ws.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    assert_eq!(log.borrow().served, 10 + 2);
    assert_eq!(
        budget.limited(),
        limited(Dimension::Bytes, 256 * MIB + 3, 256 * MIB)
    );
}

#[test]
fn a_256_mebibyte_budget_accepts_the_300000th_message_and_refuses_the_300001st() {
    let budget = raised(256);
    let count = 300_000usize;
    let mut bytes = Vec::with_capacity((count + 1) * 4);
    for _ in 0..=count {
        bytes.extend_from_slice(&text("{}"));
    }
    let (mut ws, log) = capped(vec![Step::Bytes(bytes)], &budget);
    for index in 0..count {
        assert_eq!(
            ws.recv_text(later()).unwrap().as_deref(),
            Some("{}"),
            "{index}"
        );
    }
    assert_eq!(charged(&budget), (4 * 300_000, 300_000));
    assert_eq!(budget.limited(), None);
    assert_eq!(ws.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    assert_eq!(log.borrow().served, count * 4 + 2);
    assert_eq!(
        budget.limited(),
        limited(Dimension::Messages, 300_001, 300_000)
    );
    let budget = raised(1);
    budget.0.borrow_mut().messages = 1_170;
    let (mut ws, log) = capped(
        vec![Step::Bytes(text("a")), Step::Bytes(text("b"))],
        &budget,
    );
    assert_eq!(ws.recv_text(later()).unwrap().as_deref(), Some("a"));
    assert_eq!(charged(&budget).1, 1_171);
    assert_eq!(budget.limited(), None);
    assert_eq!(ws.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    assert_eq!(log.borrow().served, 3 + 2);
    assert_eq!(
        budget.limited(),
        limited(Dimension::Messages, 1_172, 1_171)
    );
}

#[test]
fn every_budget_keeps_the_twelve_mebibyte_message_ceiling() {
    let exact = RECEIVE_MESSAGE_LIMIT as usize;
    for mib in [None, Some(13), Some(256), Some(RECEIVE_LIMIT_MAX_MIB)] {
        let budget = mib.map_or_else(ReceiveBudget::default, raised);
        let (mut ws, _) = capped(
            vec![
                Step::Bytes(header(true, 0x1, exact as u64)),
                Step::Fill(exact, b'x'),
            ],
            &budget,
        );
        assert_eq!(
            ws.recv_text(later()).unwrap().map(|text| text.len()),
            Some(exact)
        );
        let (mut ws, log) = capped(
            vec![
                Step::Bytes(header(true, 0x1, exact as u64 + 1)),
                Step::Fill(exact + 1, b'x'),
            ],
            &budget,
        );
        assert_eq!(ws.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
        assert_eq!(log.borrow().served, 10);
        assert_eq!(
            budget.limited(),
            limited(
                Dimension::MessageSize,
                RECEIVE_MESSAGE_LIMIT + 1,
                RECEIVE_MESSAGE_LIMIT
            )
        );
    }
}

#[test]
fn an_old_and_a_fresh_socket_share_one_budget() {
    let budget = raised(256);
    budget.0.borrow_mut().bytes = 256 * MIB - 20;
    budget.0.borrow_mut().messages = 299_997;
    let (mut old, old_log) = capped(
        vec![Step::Bytes(text("12345678")), Step::Bytes(text("x"))],
        &budget,
    );
    let (mut fresh, fresh_log) = capped(
        vec![Step::Bytes(text("12345678")), Step::Bytes(text("unread"))],
        &budget,
    );
    assert_eq!(old.budget.limits(), fresh.budget.limits());
    assert_eq!(old.recv_text(later()).unwrap().as_deref(), Some("12345678"));
    assert_eq!(fresh.recv_text(later()).unwrap().as_deref(), Some("12345678"));
    assert_eq!(charged(&budget), (256 * MIB, 299_999));
    assert_eq!(budget.limited(), None);
    assert_eq!(old.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    assert_eq!(old_log.borrow().served, 10 + 2);
    assert_eq!(
        budget.limited(),
        limited(Dimension::Bytes, 256 * MIB + 3, 256 * MIB)
    );
    assert_eq!(fresh.recv_text(later()), Err(RECEIVE_LIMITED.to_string()));
    assert_eq!(fresh_log.borrow().served, 10);
    assert_eq!(fresh_log.borrow().shutdowns, 1);
    let budget = ReceiveBudget::default();
    let (mut old, _) = capped(vec![Step::Bytes(text("a"))], &budget);
    let (mut fresh, _) = capped(vec![Step::Bytes(text("bc"))], &budget);
    assert_eq!(old.recv_text(later()).unwrap().as_deref(), Some("a"));
    assert_eq!(fresh.recv_text(later()).unwrap().as_deref(), Some("bc"));
    assert_eq!(charged(&budget), (3 + 4, 2));
    assert_eq!((old.budget.limits(), fresh.budget.limits()), (None, None));
}
