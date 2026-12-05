use super::coverage::Kind;
use super::*;

const LIMIT: usize = 65_536;

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
struct Resource {
    frame: String,
    loader: String,
    kind: Kind,
    url: String,
}

impl Resource {
    fn new(frame: &str, loader: &str, kind: Kind, url: &str) -> Self {
        Self {
            frame: frame.into(),
            loader: loader.into(),
            kind,
            url: url.into(),
        }
    }
}

#[derive(PartialEq)]
pub(super) struct Receipt {
    observer: String,
    id: String,
    sequence: u64,
    pub(super) final_url: String,
}

struct Request {
    sequence: u64,
    resource: Resource,
    final_url: Option<String>,
    redirected: bool,
    invalid: bool,
}

#[derive(Default)]
pub(super) struct Responses {
    pub(super) inline: coverage_inline::Watch,
    requests: BTreeMap<String, Request>,
    resources: BTreeMap<Resource, Option<String>>,
    sequence: u64,
    full: bool,
}

fn resource(params: &Value, url: &str) -> Option<Resource> {
    let kind = match params["type"].as_str()? {
        "Script" => Kind::Script,
        "Stylesheet" => Kind::Sheet,
        _ => return None,
    };
    let text = |key: &str| params[key].as_str().filter(|s| frame_text_known(s));
    Some(Resource::new(
        text("frameId")?,
        text("loaderId")?,
        kind,
        url,
    ))
}

impl Responses {
    fn observe(&mut self, method: &str, p: &Value) {
        self.inline.network(method, p);
        if self.full {
            return;
        }
        let Some(id) = p["requestId"].as_str().filter(|s| !s.is_empty()) else {
            return;
        };
        if method == "Network.loadingFailed" {
            if let Some(request) = self.requests.get_mut(id) {
                request.invalid = true;
            }
            return;
        }
        let received = method == "Network.responseReceived";
        let url = if received {
            &p["response"]["url"]
        } else {
            &p["request"]["url"]
        };
        let Some(key) = url.as_str().and_then(|u| resource(p, u)) else {
            if let Some(request) = self.requests.get_mut(id) {
                request.invalid = true;
            }
            return;
        };
        if (self.resources.len() >= LIMIT && !self.resources.contains_key(&key))
            || (!received && self.requests.len() >= LIMIT && !self.requests.contains_key(id))
        {
            self.full = true;
            return;
        }
        if received {
            if !self.requests.get(id).is_some_and(|r| r.resource == key) {
                self.resources.insert(key.clone(), None);
            }
            if let Some(request) = self.requests.get_mut(id) {
                request.invalid |= request.resource != key
                    || request.final_url.is_some()
                    || !p["response"]["status"]
                        .as_f64()
                        .is_some_and(|n| (200.0..300.0).contains(&n));
                request.final_url = Some(key.url);
            }
            return;
        }
        self.resources
            .entry(key.clone())
            .and_modify(|previous| {
                if previous.as_deref() != Some(id) {
                    *previous = None;
                }
            })
            .or_insert_with(|| Some(id.to_owned()));
        match self.requests.entry(id.to_owned()) {
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                let request = entry.get_mut();
                let previous = &request.resource;
                request.invalid |= previous.frame != key.frame
                    || previous.loader != key.loader
                    || previous.kind != key.kind
                    || p["redirectResponse"]["url"].as_str() != Some(&previous.url)
                    || request.final_url.is_some();
                request.resource = key;
                request.final_url = None;
                request.redirected = true;
            }
            std::collections::btree_map::Entry::Vacant(entry) => {
                let Some(sequence) = self.sequence.checked_add(1) else {
                    self.full = true;
                    return;
                };
                self.sequence = sequence;
                entry.insert(Request {
                    sequence,
                    resource: key,
                    invalid: p.get("redirectResponse").is_some(),
                    redirected: p.get("redirectResponse").is_some(),
                    final_url: None,
                });
            }
        }
    }

    fn retire(&mut self, frame: &str, keep: Option<&str>) {
        self.inline.retire(frame, keep);
        let retired = |r: &Resource| r.frame == frame && Some(r.loader.as_str()) != keep;
        self.resources.retain(|r, _| !retired(r));
        self.requests
            .retain(|_, request| !retired(&request.resource));
    }
}

impl Cdp {
    pub(super) fn observe_coverage_response(&mut self, event: &Value) {
        let Some(session) = event["sessionId"].as_str() else {
            return;
        };
        let p = &event["params"];
        if !self.guard_sessions.contains(session) {
            if event["method"] == "Network.requestWillBeSent"
                && p["type"] == "Script"
                && self.client_sessions.contains(session)
            {
                if let Some(watch) = self
                    .session_target(session)
                    .and_then(|t| self.guards.get(&t))
                    .and_then(|g| self.coverage_responses.get_mut(g))
                {
                    watch.inline.network("Network.requestWillBeSent", p);
                }
            }
            return;
        }
        match event["method"].as_str() {
            Some(
                method @ ("Network.requestWillBeSent"
                | "Network.responseReceived"
                | "Network.loadingFailed"),
            ) => {
                self.coverage_responses
                    .entry(session.into())
                    .or_default()
                    .observe(method, p);
            }
            Some("Page.frameNavigated" | "Page.documentOpened") => {
                if let Some(page) = self.coverage_responses.get_mut(session) {
                    let Some(frame) = p["frame"]["id"].as_str().filter(|f| frame_text_known(f))
                    else {
                        page.inline.stop();
                        return;
                    };
                    let keep = p["frame"]["loaderId"].as_str().filter(|_| {
                        event["method"] == "Page.frameNavigated"
                            && p["type"] != "BackForwardCacheRestore"
                    });
                    page.retire(frame, keep);
                    page.inline.commit(&p["frame"]);
                }
            }
            Some("Page.frameDetached") => {
                if let Some(page) = self.coverage_responses.get_mut(session) {
                    let Some(frame) = p["frameId"].as_str().filter(|f| frame_text_known(f)) else {
                        page.inline.stop();
                        return;
                    };
                    page.retire(frame, None);
                }
            }
            Some("Inspector.targetCrashed") => {
                if let Some(page) = self.coverage_responses.get_mut(session) {
                    page.inline.stop();
                    page.resources.clear();
                    page.requests.clear();
                }
            }
            _ => {}
        }
    }

    pub(super) fn realm_resource_current(
        &self,
        session: &str,
        frame: &str,
        loader: &str,
        kind: Kind,
        url: &str,
    ) -> bool {
        let Some(guard) = self
            .session_target(session)
            .and_then(|t| self.guards.get(&t))
        else {
            return false;
        };
        let Some(responses) = self.coverage_responses.get(guard) else {
            return true;
        };
        if responses.full {
            return false;
        }
        let key = Resource::new(frame, loader, kind, url);
        match responses.resources.get(&key) {
            None => true,
            Some(id) => id
                .as_deref()
                .and_then(|id| self.current_resource_request(guard, id))
                .is_some_and(|r| !r.redirected && r.resource == key),
        }
    }

    pub(super) fn coverage_response(
        &self,
        session: &str,
        frame: &str,
        loader: &str,
        kind: Kind,
        url: &str,
    ) -> Option<Receipt> {
        let guard = self.guards.get(&self.session_target(session)?)?;
        let responses = self.coverage_responses.get(guard).filter(|r| !r.full)?;
        let id = responses
            .resources
            .get(&Resource::new(frame, loader, kind, url))?
            .as_deref()?;
        let request = self.current_resource_request(guard, id)?;
        Some(Receipt {
            observer: guard.clone(),
            id: id.into(),
            sequence: request.sequence,
            final_url: request.final_url.clone()?,
        })
    }

    fn current_resource_request(&self, guard: &str, id: &str) -> Option<&Request> {
        let request = self
            .coverage_responses
            .get(guard)
            .filter(|r| !r.full)?
            .requests
            .get(id)?;
        (!request.invalid
            && !self.protected_body_requests.contains(id)
            && self.request_state(id) == Some(false))
        .then_some(request)
    }

    pub(super) fn coverage_response_current(&self, session: &str, receipt: &Receipt) -> bool {
        self.session_target(session)
            .and_then(|target| self.guards.get(&target))
            == Some(&receipt.observer)
            && self
                .current_resource_request(&receipt.observer, &receipt.id)
                .is_some_and(|r| {
                    r.sequence == receipt.sequence
                        && r.final_url.as_ref() == Some(&receipt.final_url)
                })
    }
}
