use super::*;

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum World {
    All,
    Named(String),
    Unique(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Resume {
    Available,
    Sent,
    Acknowledged,
}

struct ShownPause {
    document: EventDocument,
    resume: Resume,
}

#[derive(Default)]
pub(super) struct Subscriptions {
    pub(super) debugger: bool,
    pub(super) enabling: bool,
    bindings: BTreeMap<String, BTreeSet<World>>,
    scripts: BTreeMap<String, String>,
    paused: Option<ShownPause>,
}

impl Subscriptions {
    pub(super) fn has_script(&self, id: &str) -> bool {
        self.scripts.contains_key(id)
    }
}

pub(super) fn command(method: &str) -> bool {
    coverage::command(method)
        || matches!(
            method,
            "Debugger.enable" | "Debugger.disable" | "Debugger.resume" | "Runtime.addBinding" | "Runtime.removeBinding"
        )
}

pub(super) fn event(method: &str) -> bool {
    method.starts_with("Debugger.") || matches!(method, "Runtime.bindingCalled" | "CSS.styleSheetAdded")
}

impl Cdp {
    pub(super) fn subscription_dialog_open(&self, session: &str) -> bool {
        !self.dialogs.is_empty() && self.session_target(session).is_some_and(|target| {
            self.dialogs.keys().any(|peer| self.session_target(peer).as_ref() == Some(&target))
        })
    }

    fn subscription_client(&self, session: &str) -> bool {
        self.client_sessions.contains(session)
            && !self.renderer_crashed(Some(session), None)
            && !self.dialog_sessions.contains(session)
            && !self.subscription_dialog_open(session)
    }

    pub(super) fn subscription_page(&self, session: &str) -> bool {
        self.subscription_client(session)
            && !self.content_blocked(session)
            && !self.document_locked(session)
            && self.session_target(session).is_some_and(|t| {
                !self.abandoned.contains(&t)
                    && !self.is_protected_target(&t)
                    && self.guards.contains_key(&t)
                    && self.targets.get(&t).is_some_and(|i| matches!(i["type"].as_str(), Some("page" | "iframe")))
            })
    }

    pub(super) fn subscription_context(&self, session: &str, params: &Value) -> Option<String> {
        let id = params["executionContextId"].as_i64()?;
        let mut found = self.context_proofs.iter().filter(|((peer, _), proof)| peer == session && proof.id == id);
        let ((_, unique), _) = found.next()?;
        (!unique.is_empty() && found.next().is_none()).then(|| unique.clone())
    }

    pub(super) fn queued_subscription_world(&self, event: &Value) -> Option<(u64, Option<String>)> {
        let s = event["sessionId"].as_str()?;
        let sub = self.subscriptions.get(s);
        let subscribed = match event["method"].as_str()? {
            "CSS.styleSheetAdded" => true,
            "Runtime.bindingCalled" => event["params"]["name"].as_str()
                .is_some_and(|name| sub.is_some_and(|sub| sub.bindings.contains_key(name))),
            "Debugger.scriptParsed" | "Debugger.scriptFailedToParse" | "Debugger.paused" | "Debugger.resumed" => {
                sub.is_some_and(|sub| sub.debugger)
            }
            _ => false,
        };
        subscribed.then(|| {
            let generation = self.coverage_sources.get(s).map_or(0, |sources| sources.generation);
            (generation, self.subscription_context(s, &event["params"]))
        })
    }

    pub(super) fn retire_subscription_worlds(&mut self, session: &str) {
        if let Some(sources) = self.coverage_sources.get_mut(session) {
            sources.generation += 1;
        }
        if let Some(sub) = self.subscriptions.get_mut(session) {
            sub.scripts.retain(|_, u| self.context_proofs.contains_key(&(session.into(), u.clone())));
        }
    }

    pub(super) fn admit_subscription(&self, method: &str, params: &Value, session: &str) -> Result<(), String> {
        let fields = params.as_object().ok_or_else(|| self.refusal())?;
        let valid_name = params["name"].as_str().is_some_and(|name| !name.is_empty());
        let valid = match method {
            "Debugger.enable" => {
                fields.is_empty()
                    || fields.len() == 1 && params["maxScriptsCacheSize"].as_f64().is_some_and(|n| n >= 0.0)
            }
            "Debugger.disable"
            | "Profiler.takePreciseCoverage"
            | "Profiler.getBestEffortCoverage"
            | "CSS.startRuleUsageTracking"
            | "CSS.stopRuleUsageTracking" => fields.is_empty(),
            "Debugger.getScriptSource" | "CSS.getStyleSheetText" => {
                fields.len() == 1 && coverage::source(method, params).is_some()
            }
            "Debugger.setSkipAllPauses" => {
                fields.len() == 1
                    && params["skip"].is_boolean()
                    && self.subscriptions.get(session).is_some_and(|sub| sub.debugger)
            }
            "Profiler.startPreciseCoverage" => fields.iter().all(|(key, value)| match key.as_str() {
                "callCount" | "detailed" => value.is_boolean(),
                "allowTriggeredUpdates" => value == false,
                _ => false,
            }),
            "Debugger.resume" => {
                fields.is_empty()
                    && self.subscriptions.get(session).and_then(|sub| sub.paused.as_ref()).is_some_and(|pause| {
                        pause.resume == Resume::Available && pause.document == self.event_document(session)
                    })
            }
            "Runtime.addBinding" => {
                valid_name
                    && (fields.len() == 1
                        || fields.len() == 2
                            && (params["executionContextName"].as_str().is_some_and(|name| !name.is_empty())
                                || params["executionContextId"].is_i64()))
            }
            "Runtime.removeBinding" => valid_name && fields.len() == 1,
            _ => false,
        };
        if method == "Runtime.addBinding"
            && self.context_proofs.iter().any(|((peer, _), p)| {
                peer == session
                    && !p.origin.is_empty()
                    && self.guard.url(&p.origin)
                    && ((fields.len() == 1)
                        || params["executionContextName"].as_str() == Some(p.name.as_str())
                        || params["executionContextId"].as_i64() == Some(p.id))
            })
        {
            return Err(crate::worlds::REFUSAL.into());
        }
        let locked_disable = method == "Debugger.disable" && self.subscription_client(session)
            && self.locked_setup(method, Some(session));
        if !valid
            || !(locked_disable || self.subscription_page(session))
            || debugger_domain(method) && self.eval_early.arms.contains_key(session)
        {
            return Err(self.refusal());
        }
        Ok(())
    }

    pub(super) fn start_subscription(
        &mut self,
        method: &str,
        params: &Value,
        session: &str,
        checks: &[(String, DocumentState)],
    ) -> Result<Option<World>, String> {
        self.admit_subscription(method, params, session)?;
        if let Some(reason) = self.worlds.reason(session, method, params) {
            return Err(reason.into());
        }
        if coverage::command(method) {
            self.coverage_admit(method, params, session, checks, self.coverage_sequence(session))?;
            return Ok(None);
        }
        let world = if method == "Runtime.addBinding" && params.get("executionContextId").is_some() {
            let unique = self.subscription_context(session, params).ok_or_else(|| self.refusal())?;
            let target = self.session_target(session).ok_or_else(|| self.refusal())?;
            if !checks
                .iter()
                .any(|(page, state)| page == &target && self.subscription_world(session, &unique, state).is_some())
            {
                return Err(self.refusal());
            }
            World::Unique(unique)
        } else if let Some(name) = params["executionContextName"].as_str() {
            World::Named(name.into())
        } else {
            World::All
        };
        let added = match method {
            "Debugger.enable" => {
                let sub = self.subscriptions.entry(session.into()).or_default();
                sub.enabling = true;
                !std::mem::replace(&mut sub.debugger, true)
            }
            "Debugger.resume" => {
                self.subscriptions.get_mut(session).unwrap().paused.as_mut().unwrap().resume = Resume::Sent;
                false
            }
            "Runtime.addBinding" => {
                let sub = self.subscriptions.entry(session.into()).or_default();
                sub.bindings.entry(params["name"].as_str().unwrap().into()).or_default().insert(world.clone())
            }
            _ => false,
        };
        Ok(added.then_some(world))
    }

    pub(super) fn finish_subscription(
        &mut self,
        method: &str,
        params: &Value,
        session: &str,
        added: Option<World>,
        ok: bool,
    ) {
        let Some(sub) = self.subscriptions.get_mut(session) else { return };
        if method == "Debugger.enable" {
            sub.enabling = false;
        }
        if method == "Debugger.resume" {
            if let Some(pause) = sub.paused.as_mut().filter(|pause| pause.resume == Resume::Sent) {
                pause.resume = if ok { Resume::Acknowledged } else { Resume::Available };
            }
            self.release_stale_subscription_pauses();
            return;
        }
        if method == "Debugger.disable" && ok || method == "Debugger.enable" && !ok && added.is_some() {
            sub.debugger = false;
            sub.scripts.clear();
            sub.paused = None;
        }
        if let Some(name) = params["name"].as_str() {
            if method == "Runtime.removeBinding" && ok {
                sub.bindings.remove(name);
            }
            if method == "Runtime.addBinding" && !ok {
                if let (Some(scopes), Some(world)) = (sub.bindings.get_mut(name), added) {
                    scopes.remove(&world);
                    if scopes.is_empty() { sub.bindings.remove(name); }
                }
            }
        }
        if !sub.debugger && sub.bindings.is_empty() { self.subscriptions.remove(session); }
    }

    pub(super) fn release_stale_subscription_pauses(&mut self) {
        let stale: Vec<_> = self
            .subscriptions
            .iter()
            .filter_map(|(s, sub)| {
                let pause = sub.paused.as_ref()?;
                (pause.resume != Resume::Sent && (!self.subscription_page(s) || pause.document != self.event_document(s)))
                    .then(|| (s.clone(), pause.resume == Resume::Available))
            })
            .collect();
        for (session, needs_resume) in stale {
            self.subscriptions.get_mut(&session).unwrap().paused = None;
            if needs_resume {
                let _ = self.send("Debugger.resume", json!({}), Some(&session));
            }
        }
    }

    pub(super) fn rescue_subscription_pause(&mut self, event: &Value) {
        if !matches!(event["method"].as_str(), Some("Debugger.paused" | "Debugger.resumed")) { return }
        let Some(session) = event["sessionId"].as_str().filter(|s| !s.is_empty()) else { return };
        if let Some(sub) = self.subscriptions.get_mut(session) {
            sub.paused = None;
        }
        if event["method"] == "Debugger.paused" {
            let _ = self.send("Debugger.resume", json!({}), Some(session));
        }
    }

    pub(super) fn subscription_world(
        &self,
        session: &str,
        unique: &str,
        state: &DocumentState,
    ) -> Option<&ContextProof> {
        let proof = self.context_proofs.get(&(session.into(), unique.into()))?;
        let frame = state.frames.get(&proof.frame)?;
        if frame[0].is_empty() || proof.loader.as_ref() != Some(&frame[0]) {
            return None;
        }
        self.execution_origin_verified(session, &self.session_target(session)?, state, proof).then_some(proof)
    }

    fn subscription_payload(&self, event: &Value, unique: Option<&str>, state: &DocumentState) -> bool {
        let session = event["sessionId"].as_str().unwrap_or("");
        let p = &event["params"];
        if event["method"] == "CSS.styleSheetAdded" {
            return self.coverage_event_placed(session, "CSS.styleSheetAdded", p, state);
        }
        let Some(sub) = self.subscriptions.get(session) else { return false };
        let context = unique.and_then(|u| self.subscription_world(session, u, state));
        let script =
            |id: &str| sub.scripts.get(id).is_some_and(|u| self.subscription_world(session, u, state).is_some());
        match event["method"].as_str() {
            Some("Runtime.bindingCalled") => context.is_some_and(|proof| {
                p["name"].as_str().and_then(|n| sub.bindings.get(n)).is_some_and(|scopes| {
                    scopes.iter().any(|scope| match scope {
                        World::All => true,
                        World::Named(name) => name == &proof.name,
                        World::Unique(id) => Some(id.as_str()) == unique,
                    })
                })
            }),
            Some("Debugger.scriptParsed" | "Debugger.scriptFailedToParse") => {
                sub.debugger
                    && p["scriptId"].as_str().is_some_and(|s| !s.is_empty())
                    && context.is_some_and(|c| {
                        p.pointer("/executionContextAuxData/frameId").is_none_or(|id| id.as_str() == Some(&c.frame))
                            && self.coverage_event_placed(session, "Debugger.scriptParsed", p, state)
                    })
                    && p.get("stackTrace").is_none_or(|stack| known_scripts(stack, &script))
            }
            Some("Debugger.paused") => {
                sub.debugger
                    && p["callFrames"].as_array().is_some_and(|frames| {
                        !frames.is_empty()
                            && frames
                                .iter()
                                .all(|f| f.pointer("/location/scriptId").and_then(Value::as_str).is_some_and(script))
                    })
                    && known_scripts(p, &script)
            }
            Some("Debugger.resumed") => sub.debugger && sub.paused.as_ref().is_some_and(|p| p.document == self.event_document(session)),
            _ => false,
        }
    }

    pub(super) fn deliver_subscription(&mut self, mut value: Value) {
        let method = value["method"].as_str().unwrap_or("").to_string();
        let s = value["sessionId"].as_str().unwrap_or("").to_string();
        let parsed = matches!(method.as_str(), "Debugger.scriptParsed" | "Debugger.scriptFailedToParse");
        if parsed {
            if let (Some(sub), Some(id)) = (self.subscriptions.get_mut(&s), value["params"]["scriptId"].as_str()) {
                sub.scripts.remove(id);
            }
        }
        let world = self.queued_subscription_world(&value);
        if world.is_some() && self.subscription_page(&s) && !self.hidden(&value) {
            if self.checking_page_events {
                self.queue_event(value, None, None);
                return;
            }
            let document = self.event_document(&s);
            let unique = world.as_ref().and_then(|(_, u)| u.as_deref());
            self.checking_page_events = true;
            let proof = self.verify_page_scope_state(Some(&s));
            self.checking_page_events = false;
            if self.subscription_page(&s)
                && document == self.event_document(&s)
                && world == self.queued_subscription_world(&value)
                && proof.is_ok_and(|(_, state)| self.subscription_payload(&value, unique, &state))
            {
                let id = value["params"]["scriptId"].as_str().map(str::to_string);
                self.watch(&mut value);
                let mut published = false;
                self.publish_checked_event(value.clone(), Some(&mut published));
                if published {
                    self.coverage_published(&s, &method, &value["params"]);
                    let Some(sub) = self.subscriptions.get_mut(&s) else { return };
                    if parsed {
                        sub.scripts.insert(id.unwrap(), unique.unwrap().into());
                    }
                    if method == "Debugger.paused" {
                        sub.paused = Some(ShownPause { document, resume: Resume::Available });
                    }
                    if method == "Debugger.resumed" {
                        sub.paused = None;
                    }
                    return;
                }
            }
        }
        if parsed {
            if let Some(id) = value["params"]["scriptId"].as_str() {
                self.worlds.hide_script(&s, id);
            }
        }
        self.rescue_subscription_pause(&value);
    }
}

fn known_scripts(value: &Value, known: &impl Fn(&str) -> bool) -> bool {
    match value {
        Value::Array(items) => items.iter().all(|v| known_scripts(v, known)),
        Value::Object(fields) => {
            fields
                .iter()
                .all(|(key, v)| if key == "scriptId" { v.as_str().is_some_and(known) } else { known_scripts(v, known) })
        }
        _ => true,
    }
}
