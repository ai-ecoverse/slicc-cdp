use super::{Cdp, FetchReceipt, PendingAnswer, QueuedPause};
use crate::fetch::Paused;
use crate::net::base64_decode;
use crate::protected::Protected;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

const ARM: Duration = Duration::from_secs(10);
const FETCH_LIKE: [&str; 3] = ["XHR", "Fetch", "EventSource"];
const NAMED: [&str; 12] = ["Document", "Stylesheet", "Image", "Media", "Font", "Script", "XHR", "Fetch", "EventSource", "Prefetch", "Ping", "CSPViolationReport"];

pub(super) enum FetchConfig {
    Arm,
    Enable { filter: Value, keep_armed: bool },
    Disable { keep_armed: bool },
}

impl FetchConfig {
    fn catch_all(&self) -> bool {
        matches!(self, Self::Arm | Self::Enable { keep_armed: true, .. } | Self::Disable { keep_armed: true, .. })
    }
}

#[derive(Default)]
pub(super) struct Issued {
    pending: BTreeMap<i64, (String, FetchConfig)>,
    client: BTreeMap<String, Value>,
    armed: BTreeSet<String>,
    confirmed: BTreeMap<String, i64>,
    chains: BTreeSet<(String, String)>,
    urls: BTreeMap<(String, String), String>,
    auth: BTreeSet<(String, String)>,
    responses: BTreeMap<(String, String), (u64, Vec<String>)>,
    deferred: BTreeMap<String, Vec<QueuedPause>>,
}

impl Issued {
    pub(super) fn request_url(&self, session: Option<&str>, id: &str) -> String {
        session
            .and_then(|session| self.urls.get(&(session.to_string(), id.to_string())))
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn forget(&mut self, session: &str) {
        self.client.remove(session);
        self.armed.remove(session);
        self.confirmed.remove(session);
        self.pending.retain(|_, (owner, _)| owner != session);
        self.deferred.remove(session);
        self.chains.retain(|(owner, _)| owner != session);
        self.urls.retain(|(owner, _), _| owner != session);
        self.auth.retain(|(owner, _)| owner != session);
        self.responses.retain(|(owner, _), _| owner != session);
    }
}

enum Token {
    Any,
    One,
    Char(char),
}

fn wildcard(pattern: &str, text: &str) -> bool {
    let mut tokens = Vec::new();
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        tokens.push(match ch {
            '*' => Token::Any,
            '?' => Token::One,
            '\\' => Token::Char(chars.next().unwrap_or('\\')),
            ch => Token::Char(ch),
        });
    }
    let text: Vec<char> = text.chars().collect();
    let (mut at, mut from, mut star) = (0, 0, None);
    while from < text.len() {
        match tokens.get(at) {
            Some(Token::Any) => {
                star = Some((at, from));
                at += 1;
            }
            Some(Token::One) => {
                at += 1;
                from += 1;
            }
            Some(Token::Char(ch)) if *ch == text[from] => {
                at += 1;
                from += 1;
            }
            _ => {
                let Some((mark, seen)) = star else { return false };
                star = Some((mark, seen + 1));
                at = mark + 1;
                from = seen + 1;
            }
        }
    }
    tokens[at.min(tokens.len())..].iter().all(|token| matches!(token, Token::Any))
}

fn kind_matches(pattern: &str, kind: &str) -> bool {
    pattern == kind
        || FETCH_LIKE.contains(&pattern) && FETCH_LIKE.contains(&kind)
        || pattern == "Fetch" && kind == "Prefetch"
        || pattern == "Other" && !NAMED.contains(&kind)
}

fn refusal_text(guard: &Protected, source: &str, target: &str) -> String {
    let resolved = url::Url::parse(source).ok().and_then(|base| base.join(target.trim()).ok()).map(|url| url.to_string()).filter(|url| guard.url(url));
    format!("{}\n", guard.refusal_for_url(resolved.as_deref().unwrap_or(target)))
}

pub(crate) fn target_refusal(guard: &Protected, source: &str, target: &str) -> Result<String, String> {
    let targets = Cdp::carrier_targets(guard, target, source).ok_or_else(|| refusal_text(guard, source, target))?;
    let url = &targets[0].url;
    if target.trim().is_empty() || targets.iter().any(|target| target.protected)
        || !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
        return Err(refusal_text(guard, source, target));
    }
    Ok(url.to_string())
}

fn header_values(header: &str, fields: Option<&Value>, binary: Option<&Value>) -> Vec<String> {
    let mut found: Vec<String> = fields.and_then(Value::as_array).into_iter().flatten()
        .filter(|field| field.get("name").and_then(Value::as_str).is_some_and(|name| name.trim().eq_ignore_ascii_case(header)))
        .map(|field| field.get("value").and_then(Value::as_str).unwrap_or("").to_string()).collect();
    if let Some(text) = binary.and_then(Value::as_str) {
        let bytes = base64_decode(text).unwrap_or_else(|_| b"location:".to_vec());
        found.extend(raw_values(header, &String::from_utf8_lossy(&bytes), &['\0', '\n']));
    }
    found
}

fn raw_values(header: &str, text: &str, separators: &[char]) -> Vec<String> {
    text.split(separators).filter_map(|line| line.split_once(':')).filter(|(name, _)| name.trim().eq_ignore_ascii_case(header)).map(|(_, value)| value.trim().to_string()).collect()
}

fn redirect_answer(method: &str, params: &Value) -> (u64, Vec<String>) {
    if method == "Network.continueInterceptedRequest" {
        let Some(raw) = params.get("rawResponse").and_then(Value::as_str) else { return (0, Vec::new()) };
        let text = String::from_utf8_lossy(&base64_decode(raw).unwrap_or_default()).to_string();
        let head = text.split("\r\n\r\n").next().unwrap_or("").split("\n\n").next().unwrap_or("");
        let status = head.split_whitespace().nth(1).and_then(|code| code.parse().ok()).unwrap_or(300);
        return (status, raw_values("location", head, &['\n']));
    }
    let status = params.get("responseCode").and_then(Value::as_u64).unwrap_or(0);
    (status, header_values("location", params.get("responseHeaders"), params.get("binaryResponseHeaders")))
}

impl Cdp {
    pub(super) fn hop_refusal(&self, source: &str, target: &str) -> Option<String> {
        match target_refusal(&self.guard, source, target) {
            Ok(url) => self.redirector_protected(&url).then(|| format!("{}\n", self.guard.refusal_for_url(&url))),
            Err(reason) => Some(reason),
        }
    }

    pub(super) fn client_issued(&self, method: &str, params: &Value, session: Option<&str>) -> Result<bool, String> {
        let id = crate::shield::request_key(params).unwrap_or_default();
        let key = session.map(|session| (session.to_string(), id));
        let source = key.as_ref().and_then(|key| self.issued.urls.get(key)).cloned();
        if method == "Fetch.continueRequest" {
            for field in params["headers"].as_array().into_iter().flatten() {
                if field["name"].as_str().map(str::trim).is_some_and(|n| n.eq_ignore_ascii_case("host") || n == ":authority") {
                    let host = field["value"].as_str().ok_or_else(|| self.refusal())?.trim();
                    let base = params["url"].as_str().or(source.as_deref()).and_then(|s| url::Url::parse(s).ok()).ok_or_else(|| self.refusal())?;
                    let url = format!("{}://{host}/", base.scheme());
                    if self.guard.url(&url) { return Err(format!("{}\n", self.guard.refusal_for_url(&url))); }
                }
            }
        }
        if matches!(method, "Fetch.fulfillRequest" | "Fetch.continueResponse") {
            for value in header_values("refresh", params.get("responseHeaders"), params.get("binaryResponseHeaders")) {
                let target = crate::fetch::refresh_target(&value);
                if target.is_empty() { continue }
                if let Some(reason) = self.hop_refusal(source.as_deref().unwrap_or(""), target) { return Err(reason) }
            }
        }
        match method {
            "Fetch.continueRequest" | "Network.continueInterceptedRequest" if params.get("url").is_some_and(|url| !url.is_null()) => {
                let url = params["url"].as_str().ok_or_else(|| self.refusal())?;
                match self.hop_refusal(url, url) {
                    Some(reason) => Err(reason),
                    None => Ok(true),
                }
            }
            "Fetch.continueWithAuth" => Ok(true),
            "Fetch.fulfillRequest" | "Fetch.continueResponse" | "Network.continueInterceptedRequest" => {
                let (mut status, mut locations) = redirect_answer(method, params);
                if method == "Fetch.continueResponse" {
                    if !["responseCode", "responseHeaders", "binaryResponseHeaders"].iter().any(|name| params.get(name).is_some()) { return Ok(false) }
                    let original = key.as_ref().and_then(|key| self.issued.responses.get(key)).ok_or_else(|| self.refusal())?;
                    if params.get("responseCode").is_none() { status = original.0; }
                    if params.get("responseHeaders").is_none() && params.get("binaryResponseHeaders").is_none() { locations = original.1.clone(); }
                }
                if !(300..400).contains(&status) || locations.is_empty() { return Ok(false) }
                let source = source.ok_or_else(|| self.refusal())?;
                match locations.iter().find_map(|location| self.hop_refusal(&source, location)) {
                    Some(reason) => Err(reason),
                    None => Ok(true),
                }
            }
            _ => Ok(false),
        }
    }

    fn armed_params(client: Option<&Value>) -> Value {
        let mut patterns = match client.and_then(|params| params.get("patterns")) {
            Some(Value::Array(list)) => list.clone(),
            None | Some(Value::Null) if client.is_some() => vec![json!({ "urlPattern": "*", "requestStage": "Request" })],
            _ => Vec::new(),
        };
        patterns.push(json!({ "urlPattern": "*", "requestStage": "Request" }));
        let auth = client.and_then(|params| params.get("handleAuthRequests")).and_then(Value::as_bool).unwrap_or(false);
        json!({ "patterns": patterns, "handleAuthRequests": auth })
    }

    fn arm_fetch(&mut self, session: &str) -> Result<(), String> {
        if self.issued.armed.contains(session) { return Ok(()) }
        if self.guarding_fetch(session) || self.issued.deferred.contains_key(session) { return Err(self.refusal()) }
        self.issued.deferred.insert(session.into(), Vec::new());
        let deadline = Instant::now() + ARM;
        let result = (|| {
            while self.pending_fetch(session).next().is_some() {
                if Instant::now() >= deadline || !self.pump_message(deadline)? { return Err(self.refusal()) }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || !self.issued.deferred.contains_key(session) || self.blocked.contains(session) { return Err(self.refusal()) }
            let params = Self::armed_params(self.issued.client.get(session));
            let receipt = FetchReceipt::Config(session.into(), FetchConfig::Arm);
            self.fetch_exchange("Fetch.enable", params, Some(session), left, receipt, &mut None)?;
            self.issued.armed.contains(session).then_some(()).ok_or_else(|| self.refusal())
        })().map_err(|_| self.refusal());
        for paused in self.issued.deferred.remove(session).unwrap_or_default() {
            if let Some(receipt) = paused.published {
                let key = (session.to_string(), paused.request_id.clone());
                if !self.handed.get(&key).is_some_and(|p| p.receipt == receipt) { continue }
                if self.pending_answer(&key).is_some() { self.paused.push_back(paused); continue }
            }
            if result.is_ok() { self.decide_inline(paused); }
            else if self.blocked.contains(session) { self.answer_protected(&paused); }
            else { self.continue_plain(session, &paused.request_id); }
        }
        result
    }

    pub(super) fn defer_issued(&mut self, paused: &QueuedPause) -> bool {
        let Some(deferred) = self.issued.deferred.get_mut(&paused.session_id) else { return false };
        deferred.push(paused.clone());
        true
    }

    pub(super) fn track_issued(&mut self, session: &str, id: &str) {
        let mut ids = self.request_aliases.get(id).cloned().unwrap_or_default();
        ids.insert(id.to_string());
        for id in ids { self.issued.chains.insert((session.to_string(), id)); }
    }

    pub(super) fn issue(&mut self, method: &str, params: &Value, session: &str) -> Result<(), String> {
        let id = crate::shield::request_key(params).unwrap_or_default();
        if !self.issued.armed.contains(session) {
            let handoff = self.answer_handoff(method, params, Some(session));
            self.arm_fetch(session)?;
            if self.blocked.contains(session) || self.requests.get(&id) == Some(&true) || self.answer_pending(session, &id) || self.answer_handoff(method, params, Some(session)) != handoff { return Err(super::UNSEEN.into()); }
            self.client_issued(method, params, Some(session))?;
        }
        self.track_issued(session, &id);
        Ok(())
    }

    fn pending_fetch<'a>(&'a self, session: &'a str) -> impl Iterator<Item = &'a FetchConfig> {
        let confirmed = self.issued.confirmed.get(session).copied().unwrap_or(0);
        self.issued.pending.range((confirmed + 1)..).filter_map(move |(_, (s, config))| (s == session).then_some(config))
    }

    fn guarding_fetch(&self, session: &str) -> bool {
        self.issued.armed.contains(session) || self.pending_fetch(session).any(FetchConfig::catch_all)
    }

    fn config_matches(config: &Value, url: &str, kind: &str, auth: bool) -> bool {
        if auth && config["handleAuthRequests"].as_bool() != Some(true) { return false }
        match config.get("patterns") {
            None | Some(Value::Null) => true,
            Some(Value::Array(list)) => list.iter().any(|pattern| {
                pattern.get("requestStage").and_then(Value::as_str).unwrap_or("Request") == "Request"
                    && pattern.get("resourceType").and_then(Value::as_str).filter(|wanted| !wanted.is_empty()).is_none_or(|wanted| kind_matches(wanted, kind))
                    && wildcard(pattern.get("urlPattern").and_then(Value::as_str).unwrap_or("*"), url)
            }),
            Some(_) => false,
        }
    }

    fn client_matches(&self, session: &str, url: &str, kind: &str, auth: bool) -> bool {
        self.issued.client.get(session).is_some_and(|c| Self::config_matches(c, url, kind, auth))
            && self.pending_fetch(session).all(|pending| match pending {
                FetchConfig::Disable { .. } => false,
                FetchConfig::Enable { filter, .. } => Self::config_matches(filter, url, kind, auth),
                FetchConfig::Arm => true,
            })
    }

    pub(super) fn replace_pause_stage(&mut self, session: &str, id: &str) {
        let key = (session.to_string(), id.to_string());
        if !self.issued.urls.contains_key(&key) { return }
        self.settle(session, id);
        self.paused.retain(|p| p.session_id != session || p.request_id != id);
        for (owner, fallback, _) in self.decided.values_mut() {
            if owner == session && fallback.as_deref() == Some(id) { *fallback = None; }
        }
        if let Some(deferred) = self.issued.deferred.get_mut(session) { deferred.retain(|p| p.request_id != id); }
        self.issued.responses.remove(&key);
        self.issued.auth.remove(&key);
    }

    pub(super) fn guard_only(&self, paused: &Paused) -> bool {
        let session = &paused.session_id;
        !paused.is_response() && self.guarding_fetch(session) && !self.client_matches(session, &paused.url, &paused.resource_type, false)
    }

    pub(super) fn guard_auth(&mut self, value: &Value) -> bool {
        let session = value.get("sessionId").and_then(Value::as_str).unwrap_or("").to_string();
        let params = &value["params"];
        let id = params.get("requestId").and_then(Value::as_str).unwrap_or("").to_string();
        if let Some(url) = params.pointer("/request/url").and_then(Value::as_str) {
            self.issued.urls.insert((session.clone(), id.clone()), url.to_string());
        }
        self.issued.auth.insert((session.clone(), id.clone()));
        if !self.guarding_fetch(&session) || self.client_matches(&session, params.pointer("/request/url").and_then(Value::as_str).unwrap_or(""), params.get("resourceType").and_then(Value::as_str).unwrap_or(""), true) { return false }
        let _ = self.send("Fetch.continueWithAuth", json!({ "requestId": id, "authChallengeResponse": { "response": "Default" } }), Some(&session));
        true
    }

    pub(super) fn issued_hop(&mut self, value: &Value, paused: &Paused) -> bool {
        let session = paused.session_id.clone();
        let key = |id: &str| (session.clone(), id.to_string());
        self.issued.urls.insert(key(&paused.request_id), paused.url.clone());
        self.issued.auth.remove(&key(&paused.request_id));
        if let Some(status) = paused.status {
            let locations = paused.response_headers.iter().flatten().filter(|(name, _)| name.trim().eq_ignore_ascii_case("location")).map(|(_, value)| value.clone()).collect();
            self.issued.responses.insert(key(&paused.request_id), (u64::from(status), locations));
        }
        let redirected = value.pointer("/params/redirectedRequestId").and_then(Value::as_str);
        let tracked = [Some(paused.request_id.as_str()), paused.network_id.as_deref(), redirected].into_iter().flatten().any(|id| self.issued.chains.contains(&key(id)));
        if !tracked { return false }
        let refusal = if paused.is_response() {
            let locations: Vec<String> = paused.response_headers.iter().flatten().filter(|(name, _)| name.trim().eq_ignore_ascii_case("location")).map(|(_, value)| value.clone()).collect();
            paused.status.filter(|status| (300..400).contains(status)).and_then(|_| locations.iter().find_map(|location| self.hop_refusal(&paused.url, location)))
        } else {
            self.hop_refusal(&paused.full_url(), &paused.full_url())
        };
        let ids: Vec<String> = [Some(paused.request_id.clone()), paused.network_id.clone()].into_iter().flatten().collect();
        if refusal.is_none() {
            for id in &ids { self.track_issued(&session, id); }
            return false;
        }
        for id in ids { self.requests.insert(id, true); }
        self.fail_seen_network(value);
        self.settle(&session, &paused.request_id);
        let _ = self.send("Fetch.failRequest", json!({ "requestId": paused.request_id, "errorReason": "BlockedByClient" }), Some(&session));
        true
    }

    pub(super) fn fetch_command<'a>(&self, method: &'a str, params: Value, session: Option<&str>) -> Result<(&'a str, Value, Option<FetchReceipt>), String> {
        let Some(session) = session else { return Ok((method, params, None)) };
        let receipt = match method {
            "Fetch.enable" => {
                let keep_armed = self.guarding_fetch(session);
                let sent = if keep_armed { Self::armed_params(Some(&params)) } else { params.clone() };
                let config = FetchConfig::Enable { filter: params, keep_armed };
                return Ok((method, sent, Some(FetchReceipt::Config(session.into(), config))))
            }
            "Fetch.disable" if self.guarding_fetch(session) && !self.blocked.contains(session) => {
                let config = FetchConfig::Disable { keep_armed: true };
                return Ok(("Fetch.enable", Self::armed_params(None), Some(FetchReceipt::Config(session.into(), config))))
            }
            _ if crate::shield::answers_interception(method) => {
                let (key, receipt) = self.answer_handoff(method, &params, Some(session)).ok_or(super::UNSEEN)?;
                if self.pending_answer(&key).is_some() { return Err(super::UNSEEN.into()) }
                Some(FetchReceipt::Answer(PendingAnswer { key, receipt, release_on_error: false }))
            }
            _ => None,
        };
        Ok((method, params, receipt))
    }

    pub(super) fn track_fetch(&mut self, id: i64, receipt: FetchReceipt) {
        match receipt {
            FetchReceipt::Answer(answer) => { self.answering.insert(id, answer); }
            FetchReceipt::Config(session, config) => { self.issued.pending.insert(id, (session, config)); }
        }
    }

    pub(super) fn take_fetch_receipt(&mut self, id: i64, value: &Value) -> Option<FetchReceipt> {
        let owner = self.answering.get(&id).map(|p| &p.key.0).or_else(|| self.issued.pending.get(&id).map(|(s, _)| s))?;
        if value.get("sessionId").is_some_and(|s| s.as_str() != Some(owner)) || value.get("error").is_none() && value.get("result").is_none() { return None }
        self.answering.remove(&id).map(FetchReceipt::Answer).or_else(|| self.issued.pending.remove(&id).map(|(s, c)| FetchReceipt::Config(s, c)))
    }

    pub(super) fn confirm_fetch_config(&mut self, id: i64, session: String, config: FetchConfig) {
        let last = self.issued.confirmed.entry(session.clone()).or_default();
        let current = id > *last;
        if current {
            *last = id;
            if config.catch_all() { self.issued.armed.insert(session.clone()); }
            else { self.issued.armed.remove(&session); }
        }
        match config {
            FetchConfig::Enable { filter, .. } if current => { self.issued.client.insert(session, filter); }
            FetchConfig::Disable { keep_armed } => {
                if current { self.issued.client.remove(&session); }
                self.release_pauses(&session, id, keep_armed);
            }
            _ => (),
        }
    }

    fn release_pauses(&mut self, session: &str, command: i64, keep_armed: bool) {
        let mut held: BTreeSet<String> = self.handed.iter().filter(|((peer, _), p)| peer == session && p.received_after < command).map(|((_, id), _)| id.clone()).collect();
        let mut keep = |p: &QueuedPause| {
            if p.session_id != session || p.received_after >= command { return true }
            if p.published.is_none() { held.insert(p.request_id.clone()); }
            false
        };
        self.paused.retain(&mut keep);
        if let Some(deferred) = self.issued.deferred.get_mut(session) { deferred.retain(keep); }
        for id in held {
            if !keep_armed { self.settle(session, &id); }
            else if let Some(pending) = self.pending_answer(&(session.into(), id.clone())) {
                self.answering.get_mut(&pending).unwrap().release_on_error = true;
            } else { self.release_pause(session, &id); }
        }
    }

    pub(super) fn release_pause(&mut self, session: &str, id: &str) {
        if self.issued.auth.contains(&(session.into(), id.into())) {
            self.settle(session, id);
            let _ = self.send("Fetch.continueWithAuth", json!({ "requestId": id, "authChallengeResponse": { "response": "Default" } }), Some(session));
        } else if self.blocked.contains(session) && self.paused_documents.contains(&(session.into(), id.into())) {
            self.settle(session, id);
            let _ = self.send("Fetch.failRequest", json!({ "requestId": id, "errorReason": "BlockedByClient" }), Some(session));
        } else { self.continue_plain(session, id); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    include!("client_issued_test.rs");

    #[test]
    fn wildcards_follow_chrome_match_pattern() {
        assert!(wildcard("*", ""));
        assert!(wildcard("http://a.test/*", "http://a.test/x?y"));
        assert!(wildcard("http://a.test/?", "http://a.test/x"));
        assert!(!wildcard("http://a.test/?", "http://a.test/"));
        assert!(wildcard("*b*", "abc"));
        assert!(!wildcard("*b", "abc"));
        assert!(wildcard("a\\*c", "a*c"));
        assert!(!wildcard("a\\*c", "abc"));
        assert!(wildcard("a\\", "a\\"));
        assert!(!wildcard("abc", "ab"));
        assert!(!wildcard("ab", "abc"));
    }

    #[test]
    fn resource_kinds_group_like_chrome() {
        assert!(kind_matches("Document", "Document"));
        assert!(kind_matches("XHR", "Fetch"));
        assert!(kind_matches("Fetch", "Prefetch"));
        assert!(kind_matches("Other", "WebSocket"));
        assert!(!kind_matches("Other", "Script"));
        assert!(!kind_matches("Image", "Script"));
    }

    #[test]
    fn redirect_answers_read_every_header_form() {
        let fields = json!([{ "name": "Location", "value": "/a" }, { "name": "x", "value": "y" }]);
        let binary = crate::net::base64_encode(b"Location: /b\0X: y");
        assert_eq!(redirect_answer("Fetch.fulfillRequest", &json!({ "responseCode": 302, "responseHeaders": fields, "binaryResponseHeaders": binary })), (302, vec!["/a".to_string(), "/b".to_string()]));
        assert_eq!(redirect_answer("Fetch.fulfillRequest", &json!({ "binaryResponseHeaders": "!" })).1, vec![String::new()]);
        let raw = crate::net::base64_encode(b"HTTP/1.1 307 Temporary\r\nLocation: /c\r\n\r\nbody: x");
        assert_eq!(redirect_answer("Network.continueInterceptedRequest", &json!({ "rawResponse": raw })), (307, vec!["/c".to_string()]));
        assert_eq!(redirect_answer("Network.continueInterceptedRequest", &json!({})), (0, Vec::new()));
        assert_eq!(redirect_answer("Network.continueInterceptedRequest", &json!({ "rawResponse": crate::net::base64_encode(b"junk") })).0, 300);
    }
}
