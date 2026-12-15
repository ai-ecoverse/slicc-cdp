use super::{Cdp, ReplySource};
use crate::shield;
use crate::fetch::Paused;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

type Key = (String, String);

pub(super) struct Wait {
    caller: String,
    target: String,
    url: String,
    network: Option<String>,
    pauses: BTreeMap<Key, bool>,
    answers: BTreeMap<i64, (Key, &'static str, ReplySource)>,
    accepted: BTreeSet<Key>,
    refusal: Option<String>,
}

fn same_document(left: &str, right: &str) -> bool {
    let bare = |text: &str| url::Url::parse(text).ok().map(|mut url| { url.set_fragment(None); url.to_string() });
    bare(left).is_some_and(|left| Some(left) == bare(right))
}

impl Cdp {
    pub(super) fn begin_navigation_wait(&mut self, session: Option<&str>) -> Option<Option<Wait>> {
        let session = session?;
        let target = self.session_target(session)?;
        let url = self.client_navigation_urls.get(session)?.clone();
        let wait = Wait { caller: session.to_string(), target, url, network: None, pauses: BTreeMap::new(), answers: BTreeMap::new(), accepted: BTreeSet::new(), refusal: None };
        Some(self.navigation_wait.replace(wait))
    }

    pub(super) fn navigation_refused(&mut self) -> Option<String> {
        self.navigation_wait.as_mut().and_then(|wait| wait.refusal.take())
    }

    pub(super) fn bind_navigation_pause(&mut self, paused: &Paused) {
        let Some(target) = self.session_target(&paused.session_id) else { return };
        let root = self.documents.get(&target).map(|doc| doc.frame_id.clone());
        let Some(wait) = self.navigation_wait.as_mut() else { return };
        if wait.target != target || paused.resource_type != "Document" || paused.is_response() { return }
        if paused.frame_id != target && root.as_deref() != Some(paused.frame_id.as_str()) { return }
        let network = paused.network_id.clone();
        let ours = match (&wait.network, &network) {
            (Some(known), Some(seen)) => known == seen,
            (Some(_), None) => false,
            (None, _) => same_document(&wait.url, &paused.url),
        };
        if !ours { return }
        if wait.network.is_none() { wait.network = network; }
        let key = (paused.session_id.clone(), paused.request_id.clone());
        for (earlier, released) in wait.pauses.iter_mut() {
            if *earlier != key { *released = true; }
        }
        wait.pauses.insert(key, false);
    }

    pub(super) fn note_navigation_answer(&mut self, id: i64, session: &str, request: &str, method: &'static str) {
        let Some(caller) = self.navigation_wait.as_ref().map(|wait| wait.caller.clone()) else { return };
        let document = self.reply_document(Some(&caller));
        let Some(wait) = self.navigation_wait.as_mut() else { return };
        let key = (session.to_string(), request.to_string());
        if wait.pauses.contains_key(&key) { wait.answers.insert(id, (key, method, document)); }
    }

    pub(super) fn navigation_answer_reply(&mut self, id: i64, value: &Value) {
        let Some((caller, ((session, request), method, document))) = self.navigation_wait.as_mut().and_then(|wait| wait.answers.remove(&id).map(|answer| (wait.caller.clone(), answer))) else { return };
        let current = self.reply_document(Some(&caller));
        let Some(error) = value.get("error") else {
            if let Some(wait) = self.navigation_wait.as_mut() { wait.accepted.insert((session, request)); }
            return;
        };
        let text = error.get("message").and_then(Value::as_str).unwrap_or("CDP error");
        let (text, _) = shield::redact_text(&self.guard, text);
        let text = if matches!(document, ReplySource::Document(_) | ReplySource::Unobserved(_)) && document == current { text } else { "CDP error".to_string() };
        let Some(wait) = self.navigation_wait.as_mut() else { return };
        let key = (session, request);
        let pending = wait.answers.values().any(|(other, _, _)| *other == key);
        if pending || wait.accepted.contains(&key) || wait.pauses.get(&key) != Some(&false) || wait.refusal.is_some() { return }
        wait.refusal = Some(format!("slicc: navigation held: slicc's {method} for the document request was refused: {text}\n"));
    }

    pub(super) fn navigation_evidence(&mut self, value: &Value) {
        if self.navigation_wait.is_none() { return }
        let method = value.get("method").and_then(Value::as_str).unwrap_or("");
        let params = &value["params"];
        let session = value.get("sessionId").and_then(Value::as_str);
        let target = session.and_then(|session| self.session_target(session));
        let wait = self.navigation_wait.as_mut().unwrap();
        let request = params.get("requestId").and_then(Value::as_str);
        let moved = match method {
            "Network.responseReceived" | "Network.loadingFinished" | "Network.loadingFailed" | "Network.dataReceived" => {
                wait.network.is_some() && request == wait.network.as_deref()
            }
            "Network.requestWillBeSent" => {
                wait.network.is_some() && request == wait.network.as_deref() && params.get("redirectResponse").is_some()
            }
            "Page.frameNavigated" => params.pointer("/frame/parentId").is_none() && target.as_deref() == Some(wait.target.as_str()),
            _ => false,
        };
        if moved {
            for released in wait.pauses.values_mut() { *released = true; }
        }
        if method == "Target.detachedFromTarget" {
            if let Some(gone) = params.get("sessionId").and_then(Value::as_str) {
                for ((owner, _), released) in wait.pauses.iter_mut() {
                    if owner == gone { *released = true; }
                }
            }
        }
    }
}
