use super::*;
use slicc_browsers::engine::{Command, DispatchFacts, Event, MeasuredPage, MeasuredReply, Observation, OriginRead, PageFrame, Projection, Reply};

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Kind {
    Script,
    Sheet,
}

#[derive(PartialEq)]
struct Owner {
    frame: String,
    loader: String,
    world: Option<String>,
    display_url: String,
    resource_url: String,
    response: Option<coverage_responses::Receipt>,
    inline: Option<coverage_inline::Inline>,
    metadata: Value,
    map: Option<String>,
    symbol_urls: Vec<String>,
}

#[derive(Default)]
pub(super) struct Sources {
    ids: BTreeMap<(Kind, String), Record>,
    contexts: BTreeMap<i64, Option<String>>,
    sequence: u64,
    pub(super) generation: u64,
}

struct Record {
    owner: Option<Owner>,
    ambiguous: bool,
    published: Option<u64>,
}

pub(super) fn command(method: &str) -> bool {
    matches!(
        method,
        "Debugger.getScriptSource"
            | "Debugger.setSkipAllPauses"
            | "Profiler.startPreciseCoverage"
            | "Profiler.takePreciseCoverage"
            | "Profiler.getBestEffortCoverage"
            | "CSS.startRuleUsageTracking"
            | "CSS.stopRuleUsageTracking"
            | "CSS.getStyleSheetText"
    )
}

pub(super) fn filters_reply(method: &str) -> bool {
    command(method) || method == "Profiler.stop"
}

pub(super) fn source(method: &str, params: &Value) -> Option<(Kind, String)> {
    let (kind, id) = match method {
        "Debugger.scriptParsed" | "Debugger.scriptFailedToParse" | "Debugger.getScriptSource" => {
            (Kind::Script, &params["scriptId"])
        }
        "CSS.styleSheetAdded" => (Kind::Sheet, &params["header"]["styleSheetId"]),
        "CSS.styleSheetRemoved" | "CSS.getStyleSheetText" => (Kind::Sheet, &params["styleSheetId"]),
        _ => return None,
    };
    Some((kind, id.as_str().filter(|id| !id.is_empty())?.into()))
}

fn flag(metadata: &Value, key: &str) -> Option<bool> {
    metadata.get(key).map_or(Some(false), Value::as_bool)
}

impl Cdp {
    fn coverage_owner(&self, kind: Kind, session: &str, params: &Value) -> Option<Owner> {
        let mut symbol_urls = Vec::new();
        let (frame, world, metadata, display_url, resource_url) = match kind {
            Kind::Script => {
                let unique = self.subscription_context(session, params)?;
                let proof = self.context_proofs.get(&(session.into(), unique.clone()))?;
                let display = params["url"].as_str()?;
                let resource = params["embedderName"].as_str()?;
                if let Some(symbols) = params.get("debugSymbols") {
                    for entry in symbols.as_array()? {
                        if let Some(url) = entry.as_object()?.get("externalURL") {
                            symbol_urls.push(url.as_str()?.to_owned());
                        }
                    }
                }
                (&proof.frame[..], Some(unique), params, display, resource)
            }
            Kind::Sheet => {
                let h = &params["header"];
                let display = h["sourceURL"].as_str()?;
                if matches!(h["origin"].as_str(), Some("inspector" | "injected")) { return None }
                let resource = match (h["isInline"].as_bool()?, flag(h, "hasSourceURL")?) {
                    (true, _) => "",
                    (false, false) => display,
                    (false, true) => return None,
                };
                (h["frameId"].as_str()?, None, h, display, resource)
            }
        };
        let target = self.session_target(session)?;
        let loader = self.document_versions.get(&(target, frame.into()))?.clone();
        if loader.is_empty() {
            return None;
        }
        let parsed = url::Url::parse(resource_url).ok();
        if kind == Kind::Sheet && parsed.as_ref().is_some_and(|url| url.scheme() == "data") && !metadata["ownerNode"].as_u64().is_some_and(|id| id > 0) { return None }
        let response = self.coverage_response(session, frame, &loader, kind, resource_url);
        let mut inline = None;
        if response.is_none() && !resource_url.is_empty() {
            if !self.realm_resource_current(session, frame, &loader, kind, resource_url) { return None }
            let url = parsed?;
            match url.scheme() {
                "data" => {},
                "blob" if url.origin().is_tuple() && !self.guard.url(&url.origin().ascii_serialization()) => {},
                "blob" => return None,
                _ if kind == Kind::Script => inline = Some(self.coverage_inline(session, frame, &loader, resource_url)?),
                _ => return None,
            }
        }
        let fields: &[&str] = match kind {
            Kind::Script => &["url", "embedderName", "executionContextId", "debugSymbols"],
            Kind::Sheet => &["sourceURL", "isInline", "hasSourceURL", "origin", "ownerNode"],
        };
        let facts = fields.iter().filter_map(|&k| metadata.get(k).map(|v| (k.to_string(), v.clone()))).collect();
        Some(Owner {
            response,
            inline,
            metadata: Value::Object(facts),
            frame: frame.into(),
            loader,
            world,
            symbol_urls,
            display_url: display_url.into(),
            resource_url: resource_url.into(),
            map: match metadata.get("sourceMapURL") {
                Some(m) => Some(m.as_str()?.into()),
                None => None,
            },
        })
    }

    pub(super) fn observe_coverage_source(&mut self, event: &Value) {
        let Some(s) = event["sessionId"].as_str().filter(|s| self.client_sessions.contains(*s)) else { return };
        let method = event["method"].as_str().unwrap_or("");
        if method == "Runtime.executionContextCreated" {
            let c = &event["params"]["context"];
            if let Some(id) = c["id"].as_i64() {
                let contexts = &mut self.coverage_sources.entry(s.into()).or_default().contexts;
                let unique = c["uniqueId"].as_str().filter(|u| !u.is_empty());
                if let Some(first) = contexts.get_mut(&id) {
                    if first.as_deref() != unique {
                        *first = None;
                    }
                } else if contexts.len() < 65536 {
                    contexts.insert(id, unique.map(str::to_owned));
                }
            }
            return;
        }
        let Some(key) = source(method, &event["params"]) else { return };
        let replay_ok = key.0 != Kind::Script
            || !self.subscriptions.get(s).is_some_and(|sub| sub.enabling)
            || event["params"]["executionContextId"].as_i64()
                .and_then(|id| self.coverage_sources.get(s)?.contexts.get(&id))
                .is_some_and(Option::is_some);
        let owner =
            (replay_ok && method != "CSS.styleSheetRemoved" && self.subscription_page(s) && !self.hidden(event))
                .then(|| self.coverage_owner(key.0, s, &event["params"]))
                .flatten();
        let sources = self.coverage_sources.entry(s.into()).or_default();
        if let Some(prior) = sources.ids.get_mut(&key) {
            prior.ambiguous |= prior.owner != owner;
            prior.owner = owner;
            prior.published = None;
        } else if sources.ids.len() < 65536 {
            sources.ids.insert(key, Record { owner, ambiguous: false, published: None });
        }
    }

    fn ordinary_source_urls(&self, session: &str, owner: &Owner, frame_url: &str) -> bool {
        let resource = &owner.resource_url;
        if !resource.is_empty() && (url::Url::parse(resource).is_err() || self.guard.url(resource)
            || self.guard.url(&shield::web_socket_as_http(resource))
            || self.guard.resource_key(resource).is_some_and(|key| self.resource_marked(session, key)))
            || owner.symbol_urls.iter().any(|url| !url.is_empty() && self.resource_protected(session, url))
        {
            return false;
        }
        let Some(map) = owner.map.as_deref().filter(|m| !m.is_empty()) else { return true };
        url::Url::parse(map)
            .or_else(|_| url::Url::parse(if owner.resource_url.is_empty() { frame_url } else { &owner.resource_url })?.join(map))
            .is_ok_and(|url| !self.resource_protected(session, url.as_str()))
    }

    pub(super) fn script_display_label(&self, s: &str, id: &str, url: &str, require_published: bool) -> bool {
        let owner = self.coverage_sources.get(s).and_then(|sources| sources.ids.get(&(Kind::Script, id.into())))
            .filter(|record| !require_published || !record.ambiguous && record.published.is_some())
            .and_then(|record| record.owner.as_ref());
        owner.is_some_and(|o| o.display_url != o.resource_url && (url == o.display_url || url == shield::redact_text(&self.guard, &o.display_url).0))
    }

    fn coverage_placed(&self, session: &str, key: &(Kind, String), state: &DocumentState) -> bool {
        let Some(owner) =
            self.coverage_sources.get(session).and_then(|s| s.ids.get(key)).and_then(|r| r.owner.as_ref())
        else {
            return false;
        };
        let Some(frame) = state.frames.get(&owner.frame) else { return false };
        owner.loader == frame[0]
            && owner.inline.as_ref().is_none_or(|p| self.coverage_commit_url(session, &owner.frame, &owner.loader, &owner.resource_url, p).is_some())
            && (owner.response.is_some() || owner.resource_url.is_empty() || self.realm_resource_current(session, &owner.frame, &owner.loader, key.0, &owner.resource_url))
            && owner.response.as_ref().is_none_or(|receipt| {
                let url = &receipt.final_url;
                self.coverage_response_current(session, receipt)
                    && !self.guard.url(url) && !self.guard.url(&shield::web_socket_as_http(url))
                    && !self.guard.resource_key(url).is_some_and(|key| self.resource_marked(session, key))
            })
            && !self.frame_protected(&owner.frame)
            && !self.guard.extension_frame(&frame[1])
            && owner.world.as_ref().is_none_or(|u| self.subscription_world(session, u, state).is_some())
            && self.ordinary_source_urls(session, owner, &frame[1])
    }

    pub(super) fn coverage_event_placed(
        &self,
        session: &str,
        method: &str,
        params: &Value,
        state: &DocumentState,
    ) -> bool {
        let Some(key) = source(method, params) else { return false };
        if !self.coverage_placed(session, &key, state) { return false }
        let record = &self.coverage_sources[session].ids[&key];
        let Some(owner) = record.owner.as_ref() else { return false };
        if record.ambiguous && owner.response.is_some() || record.owner != self.coverage_owner(key.0, session, params) { return false }
        let Some(mut facts) = self.coverage_facts(session, state, method, params) else { return false };
        self.add_owner(&mut facts, &key, owner);
        facts.context = facts.addressed.take();
        matches!(self.guard.engine().and_then(|e| e.event(&facts).ok()), Some(Event::Pass))
    }

    pub(super) fn coverage_published(&mut self, session: &str, method: &str, params: &Value) {
        if let Some(key) = source(method, params) {
            if let Some(sources) = self.coverage_sources.get_mut(session) {
                if let Some(r) = sources.ids.get_mut(&key) {
                    sources.sequence += 1;
                    r.published = Some(sources.sequence);
                }
            }
        }
    }

    pub(super) fn clear_sheet_publications(&mut self, session: &str) {
        if let Some(sources) = self.coverage_sources.get_mut(session) {
            for ((kind, _), r) in &mut sources.ids {
                if *kind == Kind::Sheet {
                    r.published = None;
                }
            }
        }
    }

    pub(super) fn coverage_sequence(&self, session: &str) -> u64 {
        self.coverage_sources.get(session).map_or(0, |sources| sources.sequence)
    }

    fn published_owner(&self, s: &str, key: &(Kind, String), state: &DocumentState, through: u64) -> Option<&Owner> {
        let record = self.coverage_sources.get(s)?.ids.get(key)?;
        record.owner.as_ref().filter(|_| !record.ambiguous && record.published.is_some_and(|at| at <= through)
            && self.coverage_placed(s, key, state))
    }

    fn readable_owner(&self, s: &str, key: &(Kind, String), state: &DocumentState, through: u64) -> Option<&Owner> {
        if key.0 == Kind::Script && !self.subscriptions.get(s).is_some_and(|sub| sub.debugger && sub.has_script(&key.1)) { return None }
        self.published_owner(s, key, state, through)
    }

    pub(super) fn coverage_readable(&self, s: &str, key: &(Kind, String), state: &DocumentState, through: u64) -> bool {
        self.readable_owner(s, key, state, through).is_some()
    }

    fn coverage_facts(&self, session: &str, state: &DocumentState, method: &str, params: &Value) -> Option<DispatchFacts> {
        let scope = state.page_scope.as_ref()?;
        let revision = serde_json::to_string(&(scope, state.epoch)).ok()?;
        let mut page = MeasuredPage { revision: Some(revision.clone()), ..Default::default() };
        let mut root = None;
        for (id, evidence) in &state.frames {
            let mut f = PageFrame::new(id, &evidence[1]);
            f.loader_id = Some(evidence[0].clone());
            f.security_origin = Some(evidence[2].clone());
            f.unreachable_url = (!evidence[3].is_empty()).then(|| evidence[3].clone());
            if evidence[4].is_empty() {
                if root.replace((id, &evidence[0])).is_some() { return None }
            } else { f.parent_id = Some(evidence[4].clone()); }
            let target = if f.parent_id.is_none() { &scope.0 } else { self.iframe_own_frames.get(id).unwrap_or(id) };
            let mut measured = slicc_browsers::engine::MeasuredFrame::from(f);
            if self.failed_origin_reads.contains(target) { measured.origin_read = OriginRead::Failed; }
            page.frames.push(measured);
        }
        let (frame, loader) = root?;
        let addressed = json!({"sessionId":session,"revision":revision,"visibility":"public","level":"page",
            "documentLocked":self.document_locked(session),"boundFrames":state.frames.keys().collect::<Vec<_>>(),
            "frame":{"sessionId":session,"revision":revision,"frameId":frame,"loaderId":loader}});
        Some(DispatchFacts {method:method.into(), params:params.clone(), page, addressed, context:Value::Null})
    }

    fn add_owner(&self, facts: &mut DispatchFacts, key: &(Kind, String), owner: &Owner) {
        let mut r = owner.metadata.clone();
        r["sessionId"] = facts.addressed["sessionId"].clone();
        r["revision"] = facts.addressed["revision"].clone();
        r["frameId"] = json!(owner.frame);
        r["loaderId"] = json!(owner.loader);
        r["visibility"] = json!("public");
        if let Some(receipt) = &owner.response { r["finalURL"] = json!(receipt.final_url); }
        if let Some(url) = owner.inline.as_ref().and_then(|p| self.coverage_commit_url(
            facts.addressed["sessionId"].as_str()?, &owner.frame, &owner.loader, &owner.resource_url, p)) {
            facts.addressed["documentCommits"][&owner.frame] = json!({"sessionId":r["sessionId"],"loaderId":owner.loader,"url":url});
            r["inlineProof"] = json!({"sessionId":r["sessionId"],"revision":r["revision"],"frameId":owner.frame,"loaderId":owner.loader,
                "documentURL":owner.resource_url,"networkFromBeforeCommit":true,"scriptRequestObserved":false});
        }
        let group = match key.0 { Kind::Script => "scripts", Kind::Sheet => "styleSheets" };
        facts.addressed[group][&key.1] = r;
    }

    pub(super) fn coverage_admit(
        &self,
        method: &str,
        params: &Value,
        s: &str,
        checks: &[(String, DocumentState)],
        through: u64,
    ) -> Result<(), String> {
        let state = self.coverage_state(s, checks)?;
        if let Some(key) = source(method, params) {
            if !self.coverage_readable(s, &key, state, through) { return Err(self.refusal()) }
        }
        Ok(())
    }

    pub(super) fn coverage_observation(&self, method: &str, params: &Value, s: &str, checks: &[(String, DocumentState)]) -> Result<Option<Observation>, String> {
        let filter = match method {
            "Debugger.getScriptSource" => "publicScriptSource",
            "Profiler.takePreciseCoverage" => "scripts",
            "CSS.stopRuleUsageTracking" => "styleSheets",
            _ => return Ok(None),
        };
        let state = self.coverage_state(s, checks)?;
        let mut facts = self.coverage_facts(s, state, method, params).ok_or_else(|| self.refusal())?;
        if let Some(key) = source(method, params) {
            let owner = self.readable_owner(s, &key, state, self.coverage_sequence(s)).ok_or_else(|| self.refusal())?;
            self.add_owner(&mut facts, &key, owner);
        }
        let engine = self.guard.engine().ok_or_else(|| self.refusal())?;
        if !matches!(engine.command(&facts), Ok(Command::Allow { reply_filter:Some(f) }) if f == filter) { return Err(self.refusal()) }
        let mixed = engine.measured_page(&facts.page).map_err(|_| self.refusal())?.mixed;
        Ok(Some(Observation { revision:facts.page.revision.ok_or_else(|| self.refusal())?, mixed }))
    }

    fn coverage_state<'a>(&self, s: &str, checks: &'a [(String, DocumentState)]) -> Result<&'a DocumentState, String> {
        let target = self.session_target(s).ok_or_else(|| self.refusal())?;
        checks
            .iter()
            .find(|(t, state)| self.subscription_page(s) && t == &target && state.page_scope.is_some())
            .map(|(_, state)| state)
            .ok_or_else(|| self.refusal())
    }

    pub(super) fn project_cpu_profile(&self, s: &str, state: &DocumentState, through: u64, profile: &mut Value, console_event: bool) -> Result<(), String> {
        let nodes = profile.get_mut("nodes").and_then(Value::as_array_mut).ok_or_else(|| self.refusal())?;
        for node in nodes {
            let node = node.as_object_mut().ok_or_else(|| self.refusal())?;
            let frame = node.get_mut("callFrame").filter(|f| f.is_object()).ok_or_else(|| self.refusal())?;
            let owner = frame["scriptId"].as_str().filter(|id| *id != "0")
                .and_then(|id| self.published_owner(s, &(Kind::Script, id.into()), state, through));
            if owner.is_some_and(|o| frame["url"].as_str() == Some(&o.display_url)) { continue }
            if console_event && shield::loaded_urls_protected(&self.guard, frame) { return Err(self.refusal()) }
            let name = match frame["functionName"].as_str() {
                Some(name @ ("(root)" | "(program)" | "(idle)" | "(garbage collector)")) if frame["scriptId"] == "0" && frame["url"] == "" => name,
                _ => "",
            };
            *frame = json!({"functionName":name,"scriptId":"0","url":"","lineNumber":-1,"columnNumber":-1});
            node.remove("positionTicks");
            node.remove("deoptReason");
        }
        Ok(())
    }

    pub(super) fn coverage_reply(
        &self,
        method: &str,
        params: &Value,
        s: &str,
        checks: &[(String, DocumentState)],
        through: u64,
        observed: Option<Observation>,
        result: &mut Value,
    ) -> Result<(), String> {
        if method == "Profiler.stop" {
            let profile = result.get_mut("profile").ok_or_else(|| self.refusal())?;
            return self.project_cpu_profile(s, self.coverage_state(s, checks)?, through, profile, false);
        }
        let state = self.coverage_state(s, checks)?;
        let mut facts = if observed.is_some() { Some(self.coverage_facts(s, state, method, params).ok_or_else(|| self.refusal())?) } else { None };
        if let Some(key) = source(method, params) {
            let owner = self.readable_owner(s, &key, state, through).ok_or_else(|| self.refusal())?;
            if let Some(f) = &mut facts { self.add_owner(f, &key, owner); }
        } else {
            let (kind, field, id) = match method {
                "Profiler.takePreciseCoverage" | "Profiler.getBestEffortCoverage" => (Kind::Script, "result", "scriptId"),
                "CSS.stopRuleUsageTracking" => (Kind::Sheet, "ruleUsage", "styleSheetId"),
                _ => return Ok(()),
            };
            let rows = result.get_mut(field).and_then(Value::as_array_mut).ok_or_else(|| self.refusal())?;
            rows.retain(|row| {
                let Some(id) = row[id].as_str() else { return false };
                let key = (kind, id.into());
                let Some(owner) = self.readable_owner(s, &key, state, through) else { return false };
                if kind == Kind::Script && row["url"].as_str() != Some(&owner.display_url) { return false }
                if let Some(f) = &mut facts { self.add_owner(f, &key, owner); }
                true
            });
        }
        if let Some(f) = facts {
            let reply = MeasuredReply { method:f.method, params:f.params, page:f.page, addressed:f.addressed,
                result:result.take(), observed, ..Default::default() };
            match self.guard.engine().and_then(|engine| engine.project_reply(reply).ok()) {
                Some(Projection::Reply(Reply::Result { result: projected })) => *result = projected,
                _ => return Err(self.refusal()),
            }
        }
        Ok(())
    }
}
