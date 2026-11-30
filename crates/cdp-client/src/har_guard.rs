use super::{Cdp, Listing, OPTIONAL_STEP};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

const WORKER_NOTICE: &str = "har-start: dedicated worker traffic is not captured on this CDP route\n";
const WORKER_STEP: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct Har {
    armed: BTreeSet<String>,
    tried: BTreeSet<String>,
    pub(super) workers: BTreeMap<String, String>,
    urls: BTreeMap<String, String>,
    pub(super) released: BTreeSet<String>,
}

impl Cdp {
    pub fn har_auto_attach(&mut self, session: &str) -> Result<(), String> {
        if session.is_empty() {
            return Err(self.refusal());
        }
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

    pub fn har_stop_until(&mut self, session: &str, deadline: Instant) {
        self.begin_teardown(deadline);
        self.har_stop(session);
    }

    pub fn har_stop(&mut self, session: &str) {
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
        if kind != "worker" || owner.is_empty() || !self.har.armed.contains(owner) {
            return false;
        }
        if self.blocked.contains(owner)
            || self.guard_sessions.contains(&child)
            || self.blocked.contains(&child)
            || self.har_refused_info(owner, info)
        {
            if self.har_worker_own_protected(info) {
                self.har_release_worker(&child);
            } else {
                self.har_release_ordinary_worker(&child);
            }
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
            || !self.own_origin_info(info)
                && info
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

    fn har_worker_own_protected(&self, info: &Value) -> bool {
        let url = info.get("url").and_then(Value::as_str).unwrap_or("");
        url.is_empty()
            || self.info_protected(info, &[])
            || self.guard.url(url)
            || self.guard.extension_frame(url)
            || self.guard.error_page_url(url)
            || self.guard.target(url, false, crate::protected::Opener::Unknown)
            || url::Url::parse(url).is_err()
    }

    pub(super) fn har_release_ordinary_worker(&mut self, child: &str) {
        self.har.released.insert(child.to_string());
        self.har_release_worker(child);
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
            self.har_release_ordinary_worker(&worker);
        }
        self.har.armed.remove(session);
    }

    pub(super) fn har_forget(&mut self, session: &str) {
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
