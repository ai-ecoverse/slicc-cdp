use super::*;
use crate::cdp::{transport_error, Cdp, Transport};
use serde_json::json;
use std::collections::VecDeque;
use std::io::ErrorKind;

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    Clean,
    Write,
    SecondWrite,
    ReadTimeout,
    SetTimeout,
    Nonblocking,
    RestoreTimeout,
    RestoreNonblocking,
}

struct Wire {
    bytes: VecDeque<u8>,
    end: Option<ErrorKind>,
    fault: Fault,
    writes: usize,
}

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.bytes.is_empty() {
            return match self.end {
                None => Err(ErrorKind::WouldBlock.into()),
                Some(ErrorKind::UnexpectedEof) => Ok(0),
                Some(kind) => Err(kind.into()),
            };
        }
        let n = buf.len().min(self.bytes.len());
        for (slot, byte) in buf.iter_mut().zip(self.bytes.drain(..n)) {
            *slot = byte;
        }
        Ok(n)
    }
}

impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.writes += 1;
        if self.fault == Fault::Write || self.fault == Fault::SecondWrite && self.writes > 1 {
            return Err(ErrorKind::BrokenPipe.into());
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl ReadWrite for Wire {
    fn set_nonblocking(&mut self, on: bool) -> std::io::Result<()> {
        if self.fault == Fault::Nonblocking && on || self.fault == Fault::RestoreNonblocking && !on {
            return Err(ErrorKind::Unsupported.into());
        }
        Ok(())
    }

    fn read_timeout(&self) -> std::io::Result<Option<Duration>> {
        if self.fault == Fault::ReadTimeout {
            return Err(ErrorKind::Unsupported.into());
        }
        Ok(Some(READ_SLICE))
    }

    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> std::io::Result<()> {
        if self.fault == Fault::SetTimeout || self.fault == Fault::RestoreTimeout && timeout.is_some() {
            return Err(ErrorKind::Unsupported.into());
        }
        Ok(())
    }

    fn shutdown_both(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn wire(bytes: &[u8], end: Option<ErrorKind>, fault: Fault) -> Box<Wire> {
    Box::new(Wire { bytes: bytes.iter().copied().collect(), end, fault, writes: 0 })
}

fn plain(bytes: &[u8], end: Option<ErrorKind>, fault: Fault) -> Ws {
    Ws { stream: wire(bytes, end, fault), buf: Vec::new(), fragments: Vec::new(), kind: 0, closed: None }
}

fn capped(bytes: &[u8], end: Option<ErrorKind>, fault: Fault, budget: ReceiveBudget) -> Capped {
    Capped::new(wire(bytes, end, fault), Vec::new(), budget)
}

fn listing_error(transport: Box<dyn Transport>) -> String {
    Cdp::from_transport(transport).call("Target.getTargets", json!({}), None).unwrap_err()
}

const EOF: Option<ErrorKind> = Some(ErrorKind::UnexpectedEof);
const RESET: Option<ErrorKind> = Some(ErrorKind::ConnectionReset);
const BINARY: &[u8] = &[0x82, 0x01, 0x00];
const SPLIT_BINARY: &[u8] = &[0x02, 0x01, 0x00, 0x80, 0x01, 0x00];
const OPCODE: &[u8] = &[0x83, 0x00];
const CONTROL_OPCODE: &[u8] = &[0x8b, 0x00];
const BAD_TEXT: &[u8] = &[0x81, 0x01, 0xff];
const SPLIT_BAD_TEXT: &[u8] = &[0x01, 0x01, 0xff, 0x80, 0x00];
const HUGE: &[u8] = &[0x81, 0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
const BARE_CLOSE: &[u8] = &[0x88, 0x00];
const CODED_CLOSE: &[u8] = &[0x88, 0x02, 0x03, 0xe8];
const CLOSE: &[u8] = &[0x88, 0x05, 0x03, 0xe8, b'b', b'y', b'e'];
const PING: &[u8] = &[0x89, 0x00];
const ORPHAN: &[u8] = &[0x80, 0x00];
const TEXT: &[u8] = &[0x81, 0x02, b'{', b'}'];
const NOT_JSON: &[u8] = &[0x81, 0x04, b'n', b'o', b'p', b'e'];

#[test]
fn every_error_a_live_websocket_reports_to_a_call_is_a_transport_failure() {
    let plain_rows = [
        ("unexpected binary websocket frame\n", BINARY, None, Fault::Clean),
        ("unexpected binary websocket frame\n", SPLIT_BINARY, None, Fault::Clean),
        ("unsupported websocket opcode 3\n", OPCODE, None, Fault::Clean),
        ("unsupported websocket opcode 11\n", CONTROL_OPCODE, None, Fault::Clean),
        ("websocket text: ", BAD_TEXT, None, Fault::Clean),
        ("websocket text: ", SPLIT_BAD_TEXT, None, Fault::Clean),
        ("websocket frame too large", HUGE, None, Fault::Clean),
        ("websocket closed\n", BARE_CLOSE, None, Fault::Clean),
        ("websocket closed 1000\n", CODED_CLOSE, None, Fault::Clean),
        ("websocket closed 1000 bye\n", CLOSE, None, Fault::Clean),
        ("websocket connection closed\n", &[], EOF, Fault::Clean),
        ("websocket read failed: ", &[], RESET, Fault::Clean),
        ("websocket write failed: ", &[], None, Fault::Write),
        ("websocket pong failed: ", PING, None, Fault::SecondWrite),
        ("websocket timeout setup failed: ", &[], None, Fault::ReadTimeout),
        ("websocket timeout setup failed: ", &[], None, Fault::SetTimeout),
        ("websocket nonblocking setup failed: ", &[], None, Fault::Nonblocking),
        ("websocket timeout restore failed: ", &[], None, Fault::RestoreTimeout),
        ("websocket nonblocking restore failed: ", &[], None, Fault::RestoreNonblocking),
        ("CDP response was not JSON: ", NOT_JSON, None, Fault::Clean),
    ];
    let mut misses = Vec::new();
    for (expected, bytes, end, fault) in plain_rows {
        let message = listing_error(Box::new(plain(bytes, end, fault)));
        if !message.starts_with(expected) || !transport_error(&message) { misses.push(format!("Ws {expected:?}: {message:?}")); }
    }
    let limited = || ReceiveBudget::new(ReceiveLimits { messages: 1, bytes: 1 });
    let ended = || {
        let budget = ReceiveBudget::default();
        budget.begin(Instant::now());
        budget
    };
    let open = ReceiveBudget::default;
    let capped_rows: [(&str, &[u8], Option<ErrorKind>, Fault, ReceiveBudget); 13] = [
        (REFUSED_FRAME, BINARY, None, Fault::Clean, open()),
        (REFUSED_FRAME, OPCODE, None, Fault::Clean, open()),
        (REFUSED_FRAME, ORPHAN, None, Fault::Clean, open()),
        (RECEIVE_LIMITED, TEXT, None, Fault::Clean, limited()),
        (TEARDOWN_CLOSED, &[], None, Fault::Clean, ended()),
        ("websocket closed 1000 bye\n", CLOSE, None, Fault::Clean, open()),
        ("websocket text: ", BAD_TEXT, None, Fault::Clean, open()),
        ("websocket connection closed\n", &[], EOF, Fault::Clean, open()),
        ("websocket read failed: ", &[], RESET, Fault::Clean, open()),
        ("websocket write failed: ", &[], None, Fault::Write, open()),
        ("websocket pong failed: ", PING, None, Fault::SecondWrite, open()),
        ("websocket timeout setup failed: ", &[], None, Fault::SetTimeout, open()),
        ("CDP response was not JSON: ", NOT_JSON, None, Fault::Clean, open()),
    ];
    for (expected, bytes, end, fault, budget) in capped_rows {
        let message = listing_error(Box::new(capped(bytes, end, fault, budget)));
        if !message.starts_with(expected) || !transport_error(&message) { misses.push(format!("Capped {expected:?}: {message:?}")); }
    }
    let limited = plain(TEXT, None, Fault::Clean).recv_text_limited(Instant::now() + Duration::from_secs(1), 1).unwrap_err();
    assert_eq!(limited, "websocket reply exceeds limit");
    for message in [
        limited.as_str(),
        "websocket frame too large\n",
        "CDP event queue overflow; reconnect and rediscover targets\n",
        "CDP client message ID range exhausted\n",
    ] {
        if !transport_error(message) { misses.push(format!("{message:?}")); }
    }
    assert_eq!(misses, Vec::<String>::new());
}

#[test]
fn refusals_rpc_errors_and_timeouts_are_not_transport_failures() {
    let reply = json!({"id": 1, "error": {"code": -32000, "message": "listing unavailable"}}).to_string();
    let mut framed = vec![0x81, 0x7e];
    framed.extend_from_slice(&u16::try_from(reply.len()).unwrap().to_be_bytes());
    framed.extend_from_slice(reply.as_bytes());
    let rpc = listing_error(Box::new(plain(&framed, None, Fault::Clean)));
    for message in [
        rpc.as_str(),
        "Target.getTargets timed out\n",
        crate::cdp::UNGUARDED,
        crate::cdp::UNVERIFIED,
        crate::cdp::PAGE_CHANGED,
        crate::cdp::RENDERER_CRASHED,
        "WebSocket URL must be ws or wss: http://127.0.0.1:9300/\n",
    ] {
        assert!(!transport_error(message), "{message:?}");
    }
}
