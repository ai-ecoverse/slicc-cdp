use super::Cdp;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Space {
    Network,
    Fetch,
}

pub struct RequestLimit {
    cap: usize,
    seen: BTreeSet<(String, Space, String)>,
    latched: bool,
}

impl RequestLimit {
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            seen: BTreeSet::new(),
            latched: false,
        }
    }

    pub fn observe(&mut self, event: &Value) {
        if self.latched {
            return;
        }
        let Some(key) = key(event) else { return };
        self.seen.insert(key);
        self.latched = self.seen.len() >= self.cap;
    }

    pub fn admitted(&self, event: &Value) -> bool {
        key(event).is_none_or(|key| self.seen.contains(&key))
    }

    pub fn reached(&self) -> bool {
        self.latched
    }
}

fn key(event: &Value) -> Option<(String, Space, String)> {
    let params = event.get("params")?;
    let field = |name: &str| {
        params
            .get(name)
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
    };
    let method = event.get("method").and_then(Value::as_str).unwrap_or("");
    let (space, id) = match field("networkId") {
        Some(id) => (Space::Network, id),
        None if method.starts_with("Fetch.") => (Space::Fetch, field("requestId")?),
        None => (Space::Network, field("requestId")?),
    };
    let session = event.get("sessionId").and_then(Value::as_str).unwrap_or("");
    Some((session.to_string(), space, id.to_string()))
}

impl Cdp {
    pub fn limit_requests(&mut self, cap: usize) {
        if self.request_limit.is_none() {
            self.request_limit = Some(Rc::new(RefCell::new(RequestLimit::new(cap))));
        }
    }

    pub fn share_request_limit(&mut self, other: &Cdp) {
        if let Some(limit) = &other.request_limit {
            self.request_limit = Some(Rc::clone(limit));
        }
    }

    pub(super) fn observe_request_limit(&self, event: &Value) {
        let Some(limit) = &self.request_limit else {
            return;
        };
        let session = event.get("sessionId").and_then(Value::as_str).unwrap_or("");
        if self.guard_sessions.contains(session) {
            return;
        }
        limit.borrow_mut().observe(event);
    }

    pub fn request_limit_reached(&self) -> bool {
        self.request_limit
            .as_ref()
            .is_some_and(|limit| limit.borrow().reached())
    }

    pub fn request_admitted(&self, event: &Value) -> bool {
        self.request_limit
            .as_ref()
            .is_none_or(|limit| limit.borrow().admitted(event))
    }
}

#[cfg(test)]
mod tests {
    include!("request_limit_test.rs");
}
