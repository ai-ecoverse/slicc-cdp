use super::{Cdp, QueuedPause};
use crate::fetch::Paused;
use crate::net::base64_decode;
use crate::protected::Protected;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

const ARM: Duration = Duration::from_secs(10);
const FETCH_LIKE: [&str; 3] = ["XHR", "Fetch", "EventSource"];
const NAMED: [&str; 12] = ["Document", "Stylesheet", "Image", "Media", "Font", "Script", "XHR", "Fetch", "EventSource", "Prefetch", "Ping", "CSPViolationReport"];

#[derive(Default)]
pub(super) struct Issued {
    client: BTreeMap<String, Value>,
    armed: BTreeSet<String>,
    chains: BTreeSet<(String, String)>,
    urls: BTreeMap<(String, String), String>,
    auth: BTreeSet<(String, String)>,
    responses: BTreeMap<(String, String), (u64, Vec<String>)>,
    arming: BTreeSet<String>,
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
        self.arming.remove(session);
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

    fn armed_params(&self, session: &str) -> Value {
        let client = self.issued.client.get(session);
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
        let params = self.armed_params(session);
        self.issued.arming.insert(session.to_string());
        let result = self.raw_call("Fetch.enable", params, Some(session), ARM).map_err(|_| self.refusal());
        self.issued.arming.remove(session);
        if result.is_ok() { self.issued.armed.insert(session.to_string()); }
        let deferred = self.issued.deferred.remove(session).unwrap_or_default();
        for paused in deferred {
            if result.is_ok() { self.decide_inline(paused); }
            else { self.continue_plain(&paused.session_id, &paused.request_id); }
        }
        result.map(|_| ())
    }

    pub(super) fn defer_issued(&mut self, paused: &QueuedPause) -> bool {
        if !self.issued.arming.contains(&paused.session_id) { return false }
        self.issued.deferred.entry(paused.session_id.clone()).or_default().push(paused.clone());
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
            if self.blocked.contains(session) || self.requests.get(&id) == Some(&true) || self.answer_handoff(method, params, Some(session)) != handoff { return Err(super::UNSEEN.into()); }
            self.client_issued(method, params, Some(session))?;
        }
        self.track_issued(session, &id);
        Ok(())
    }

    fn client_matches(&self, session: &str, url: &str, kind: &str) -> bool {
        match self.issued.client.get(session).and_then(|params| params.get("patterns")) {
            _ if !self.issued.client.contains_key(session) => false,
            None | Some(Value::Null) => true,
            Some(Value::Array(list)) => list.iter().any(|pattern| {
                pattern.get("requestStage").and_then(Value::as_str).unwrap_or("Request") == "Request"
                    && pattern.get("resourceType").and_then(Value::as_str).filter(|wanted| !wanted.is_empty()).is_none_or(|wanted| kind_matches(wanted, kind))
                    && wildcard(pattern.get("urlPattern").and_then(Value::as_str).unwrap_or("*"), url)
            }),
            Some(_) => false,
        }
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
        (self.issued.armed.contains(session) || self.issued.arming.contains(session)) && !paused.is_response() && !self.client_matches(session, &paused.url, &paused.resource_type)
    }

    pub(super) fn guard_auth(&mut self, value: &Value) -> bool {
        let session = value.get("sessionId").and_then(Value::as_str).unwrap_or("").to_string();
        let params = &value["params"];
        let id = params.get("requestId").and_then(Value::as_str).unwrap_or("").to_string();
        if let Some(url) = params.pointer("/request/url").and_then(Value::as_str) {
            self.issued.urls.insert((session.clone(), id.clone()), url.to_string());
        }
        self.issued.auth.insert((session.clone(), id.clone()));
        let wanted = self.issued.client.get(&session).and_then(|params| params.get("handleAuthRequests")).and_then(Value::as_bool) == Some(true)
            && self.client_matches(&session, params.pointer("/request/url").and_then(Value::as_str).unwrap_or(""), params.get("resourceType").and_then(Value::as_str).unwrap_or(""));
        if !self.issued.armed.contains(&session) || wanted { return false }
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

    pub(super) fn fetch_command(&mut self, method: &str, params: Value, session: Option<&str>) -> (String, Value) {
        let Some(session) = session else { return (method.to_string(), params) };
        let armed = self.issued.armed.contains(session);
        match method {
            "Fetch.enable" => {
                self.issued.client.insert(session.to_string(), params.clone());
                if armed { return (method.to_string(), self.armed_params(session)) }
            }
            "Fetch.disable" => {
                self.issued.client.remove(session);
                if armed && !self.blocked.contains(session) {
                    self.release_pauses(session, true);
                    return ("Fetch.enable".to_string(), self.armed_params(session));
                }
                self.issued.armed.remove(session);
            }
            _ => {}
        }
        (method.to_string(), params)
    }

    pub(super) fn release_pauses(&mut self, session: &str, keep_armed: bool) {
        let mut held: BTreeSet<String> = self.handed.keys().filter(|(peer, _)| peer == session).map(|(_, id)| id.clone()).collect();
        self.paused.retain(|paused| {
            if paused.session_id != session { return true }
            held.insert(paused.request_id.clone());
            false
        });
        for id in held {
            if !keep_armed { self.settle(session, &id); }
            else if self.issued.auth.contains(&(session.to_string(), id.clone())) {
                self.settle(session, &id);
                let _ = self.send("Fetch.continueWithAuth", json!({ "requestId": id, "authChallengeResponse": { "response": "Default" } }), Some(session));
            } else {
                self.continue_plain(session, &id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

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
