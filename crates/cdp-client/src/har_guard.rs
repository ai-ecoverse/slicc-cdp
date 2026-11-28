use super::{Cdp, Listing, OPTIONAL_STEP};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

const WORKER_NOTICE: &str = "har-start: dedicated worker traffic is not captured on this CDP route\n";
const WORKER_STEP: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct Har {
    active: BTreeSet<String>,
    policy: Option<crate::protected::Protected>,
    private: BTreeSet<(String, String)>,
    crashed: BTreeSet<String>,
    epoch: u64,
    extras: BTreeMap<(String,String), (u32,u32)>,
    armed: BTreeSet<String>,
    tried: BTreeSet<String>,
    pub(super) workers: BTreeMap<String, String>,
    urls: BTreeMap<String, String>,
}

impl Cdp {
    pub(super) fn har_receiving(&self) -> bool { !self.har.active.is_empty() }

    pub fn har_take_events(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.events)
    }

    pub fn har_guard(&self) -> &crate::protected::Protected {
        self.har.policy.as_ref().unwrap_or(&self.guard)
    }

    pub fn har_begin(&mut self, session: &str) {
        self.har.active.insert(session.to_string());
        if self.har.policy.is_none() {
            let mut policy = self.guard.clone();
            policy.protect_credential_traffic();
            self.har.policy = Some(policy);
        }
    }

    pub fn har_auto_attach(&mut self, session: &str) -> Result<(), String> {
        if session.is_empty() { return Err(self.refusal()) }
        self.har_begin(session);
        if self.har.armed.contains(session) {
            return Ok(());
        }
        let params = json!({
            "autoAttach": true,
            "waitForDebuggerOnStart": true,
            "flatten": true,
            "filter": [{"type": "worker", "exclude": false}]
        });
        self.har.armed.insert(session.to_string());
        self.har.tried.insert(session.to_string());
        let result = self.raw_call("Target.setAutoAttach", params, Some(session), OPTIONAL_STEP);
        match result {
            Ok(_) => Ok(()),
            Err(message) if super::transport_error(&message) => {
                self.har_disarm(session);
                Err(message)
            }
            Err(_) => {
                self.har_disarm(session);
                if !self.notices.iter().any(|notice| notice == WORKER_NOTICE) {
                    self.notices.push(WORKER_NOTICE.into());
                }
                Ok(())
            }
        }
    }

    pub fn har_stop(&mut self, session: &str) {
        self.har_inactive(session);
        if !self.har.tried.contains(session) && !self.har.armed.contains(session) {
            return;
        }
        let disable = self.raw_call(
            "Target.setAutoAttach",
            json!({
                "autoAttach": false,
                "waitForDebuggerOnStart": false,
                "flatten": true
            }),
            Some(session),
            OPTIONAL_STEP,
        );
        if disable.is_err() {
            let _ = self.raw_call(
                "Target.detachFromTarget",
                json!({ "sessionId": session }),
                None,
                OPTIONAL_STEP,
            );
        }
        self.har.tried.remove(session);
        self.har_disarm(session);
    }

    pub fn har_epoch(&self) -> u64 { self.har.epoch }

    pub fn har_extra_counts(&self, session: &str, id: &str) -> (u32,u32) {
        self.har.extras.get(&(session.to_owned(),id.to_owned())).copied().unwrap_or_default()
    }

    pub fn har_connected(&self) -> Result<(), String> { self.connected() }

    pub fn har_private_request(&self, session: &str, id: &str) -> bool {
        self.har.private.contains(&(session.to_owned(), id.to_owned()))
    }

    pub(super) fn har_observe(&mut self, value: &mut Value) {
        if self.har.active.is_empty() { return }
        let session = value["sessionId"].as_str().unwrap_or("");
        let method = value["method"].as_str().unwrap_or("");
        if method == "Target.targetCrashed" {
            if let Some(target) = value.pointer("/params/targetId").and_then(Value::as_str) {
                let sessions: Vec<_> = self.session_targets.iter().filter(|(_, t)| *t == target).map(|(s,_)| s.clone()).collect();
                for s in sessions { self.har_crash(&s); }
            }
        }
        let params = &value["params"];
        let target = self.session_target(session);
        let recording = self.har_recording_session(session);
        if !recording && !target.as_ref().is_some_and(|t| self.har.active.iter().any(|s| self.session_target(s).as_ref() == Some(t))) { return }
        let guard = self.har_guard();
        if method == "Page.frameNavigated" && params["frame"].get("parentId").is_none() && ["url", "securityOrigin", "unreachableUrl"].iter().any(|k| params["frame"][*k].as_str().is_some_and(|u| !u.is_empty() && guard.url(u))) {
            self.har.epoch = self.har.epoch.wrapping_add(1);
            return;
        }
        if !recording { return }
        if !(method.starts_with("Network.") || method == "Fetch.requestPaused") { return }
        let private = |name: &str, url: &str| (name.trim().eq_ignore_ascii_case("referer") || name.trim().eq_ignore_ascii_case("origin")) && url.trim() != "null" && guard.url(url.trim());
        let hidden = [Some(params), params.get("request"), params.get("response"), params.get("redirectResponse")].into_iter().flatten().any(|carrier| {
            ["headers", "responseHeaders", "requestHeaders"].iter().any(|key| match &carrier[*key] {
                Value::Object(fields) => fields.iter().any(|(name,v)| v.as_str().is_some_and(|s| private(name,s))),
                Value::Array(fields) => fields.iter().any(|h| private(h["name"].as_str().unwrap_or(""), h["value"].as_str().unwrap_or(""))),
                _ => false,
            }) || ["headersText", "requestHeadersText"].iter().any(|key| carrier[*key].as_str().is_some_and(|s| s.lines().any(|l| l.split_once(':').is_some_and(|(n,u)| private(n,u)))))
        });
        if !hidden && matches!(method,"Network.requestWillBeSentExtraInfo" | "Network.responseReceivedExtraInfo") {
            if let Some(id) = params["requestId"].as_str() {
                let count = self.har.extras.entry((session.to_owned(),id.to_owned())).or_default();
                if method == "Network.requestWillBeSentExtraInfo" { count.0 = count.0.saturating_add(1); } else { count.1 = count.1.saturating_add(1); }
            }
        }
        if hidden {
            for key in ["networkId", "requestId"] {
                if let Some(id) = params[key].as_str() { self.har.private.insert((session.to_owned(), id.to_owned())); }
            }
        }
        if method == "Network.requestWillBeSent" {
            if let Some(req) = value.pointer_mut("/params/request").and_then(Value::as_object_mut) {
                let limit = 8 * 1024 * 1024;
                if req.get("postData").and_then(Value::as_str).is_some_and(|s| s.len() > limit) || req.get("postDataEntries").and_then(Value::as_array).is_some_and(|a| a.iter().try_fold(0usize, |sum,e| sum.checked_add(e["bytes"].as_str()?.len())).is_none_or(|n| n > limit.div_ceil(3) * 4)) {
                    req.remove("postData"); req.remove("postDataEntries"); req.remove("hasPostData");
                }
            }
        }
    }

    pub fn har_recording_session(&self, session: &str) -> bool {
        self.har.active.contains(session) || self.har.workers.get(session).is_some_and(|owner| self.har.active.contains(owner))
    }

    pub fn har_owns(&self, session: &str) -> bool {
        self.har.workers.contains_key(session)
    }

    pub fn har_worker_url(&self, session: &str) -> Option<&str> {
        self.har.urls.get(session).map(String::as_str)
    }

    pub(super) fn har_creator_blocked(&self, session: &str) -> bool {
        self.har.workers.get(session).is_some_and(|owner| {
            self.content_blocked(owner)
                || self.session_target(owner).is_some_and(|target| {
                    self.is_protected_target(&target) || self.abandoned.contains(&target)
                })
        })
    }

    pub(super) fn har_event(&mut self, value: &Value) -> bool {
        let method = value.get("method").and_then(Value::as_str).unwrap_or("");
        if method == "Target.detachedFromTarget" {
            if let Some(child) = value.pointer("/params/sessionId").and_then(Value::as_str) {
                self.har.workers.remove(child);
                self.har.urls.remove(child);
            }
            return false;
        }
        if method != "Target.attachedToTarget" {
            return false;
        }
        let owner = value.get("sessionId").and_then(Value::as_str).unwrap_or("");
        let info = &value["params"]["targetInfo"];
        let Some(child) = value
            .pointer("/params/sessionId")
            .and_then(Value::as_str)
            .filter(|child| !child.is_empty())
            .map(str::to_string)
        else {
            return false;
        };
        let kind = info.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "worker" && self.har.crashed.contains(owner) {
            self.har_release_worker(&child);
            return true;
        }
        if kind != "worker" || owner.is_empty() || !self.har.armed.contains(owner) {
            return false;
        }
        if self.blocked.contains(owner)
            || self.guard_sessions.contains(&child)
            || self.blocked.contains(&child)
            || self.har_refused_info(owner, info)
        {
            self.har_release_worker(&child);
            return true;
        }
        let waiting =
            value.pointer("/params/waitingForDebugger").and_then(Value::as_bool) == Some(true);
        let deadline = Instant::now() + WORKER_STEP;
        let target = info.get("targetId").and_then(Value::as_str).unwrap_or("").to_string();
        let url = info.get("url").and_then(Value::as_str).unwrap_or("").to_string();
        if !target.is_empty() {
            self.targets.insert(target.clone(), info.clone());
            self.session_targets.insert(child.clone(), target);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero()
            || self
                .raw_call("Network.enable", json!({}), Some(&child), left)
                .is_err()
        {
            self.har_release_worker(&child);
            return true;
        }
        if waiting {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero()
                || self
                    .raw_call(
                        "Runtime.runIfWaitingForDebugger",
                        json!({}),
                        Some(&child),
                        left,
                    )
                    .is_err()
            {
                self.har_release_worker(&child);
                return true;
            }
        }
        if !self.har.active.contains(owner) || self.renderer_crashed(Some(owner), None) {
            self.har_release_worker(&child);
            return true;
        }
        self.har.workers.insert(child.clone(), owner.to_string());
        self.har.urls.insert(child, url);
        true
    }

    fn har_refused_info(&self, owner: &str, info: &Value) -> bool {
        let url = info.get("url").and_then(Value::as_str).unwrap_or("");
        if url.is_empty() {
            return true;
        }
        let creator_protected = self.content_blocked(owner)
            || self.session_subtree_protected(owner)
            || self.session_target(owner).is_some_and(|target| {
                self.is_protected_target(&target)
                    || self.abandoned.contains(&target)
                    || self.targets.get(&target).is_some_and(|creator| {
                        self.info_protected(creator, &[]) || self.iframe_ancestor_protected(creator, &Listing::NONE)
                    })
            })
            || info
                .get("openerId")
                .and_then(Value::as_str)
                .is_some_and(|opener| {
                    self.protected_targets.contains(opener)
                        || self.targets.get(opener).is_some_and(|creator| {
                            self.info_protected(creator, &[]) || self.iframe_ancestor_protected(creator, &Listing::NONE)
                        })
                });
        if let Ok(parsed) = url::Url::parse(url) {
            match parsed.scheme() {
                "data" => return creator_protected,
                "blob" => return creator_protected || self.guard.url(url),
                _ => {}
            }
        }
        if creator_protected {
            return true;
        }
        self.guard.url(url)
            || self.guard.extension_frame(url)
            || self.guard.error_page_url(url)
            || self.guard.target(url, false, crate::protected::Opener::Unknown)
            || self.worker_opener_protected(info, &Listing::NONE)
            || url::Url::parse(url).is_err()
    }

    pub(super) fn har_release_worker(&mut self, child: &str) {
        self.har.workers.remove(child);
        self.har.urls.remove(child);
        self.blocked.insert(child.to_string());
        if !self.detaching.values().any(|have| have == child) {
            let _ = self.send(
                "Target.detachFromTarget",
                json!({ "sessionId": child }),
                None,
            );
        }
    }

    fn har_disarm(&mut self, session: &str) {
        let workers: Vec<String> = self
            .har
            .workers
            .iter()
            .filter(|(_, owner)| *owner == session)
            .map(|(worker, _)| worker.clone())
            .collect();
        for worker in workers {
            self.har_release_worker(&worker);
        }
        self.har.armed.remove(session);
    }

    pub(super) fn har_crash(&mut self, session: &str) {
        let target = self.session_target(session);
        let owners: Vec<_> = self.har.active.iter().filter(|s| s.as_str() == session || target.is_some() && self.session_target(s) == target).cloned().collect();
        for owner in owners { self.har.crashed.insert(owner.clone()); self.har_forget(&owner); }
        self.har_forget(session);
    }

    pub(super) fn har_inactive(&mut self, session: &str) {
        self.har.active.remove(session);
        if self.har.active.is_empty() { self.har.policy = None; self.har.private.clear(); self.har.extras.clear(); }
    }

    pub(super) fn har_forget(&mut self, session: &str) {
        self.har_inactive(session);
        if self.har.workers.remove(session).is_some() {
            self.har.urls.remove(session);
            return;
        }
        if self.har.armed.contains(session) || self.har.tried.contains(session) {
            self.har_disarm(session);
            self.har.tried.remove(session);
        }
    }
}

#[cfg(test)]
mod tests {
    include!("har_guard_test.rs");
}
