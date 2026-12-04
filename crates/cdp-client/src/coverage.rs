use super::*;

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
                let resource = match params.get("embedderName") {
                    Some(name) => name.as_str()?,
                    None if !flag(params, "hasSourceURL")? => display,
                    None => return None,
                };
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
                let resource = match (flag(h, "isInline")?, flag(h, "hasSourceURL")?) {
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
        Some(Owner {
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
        self.coverage_placed(session, &key, state)
            && self.coverage_sources[session].ids[&key].owner == self.coverage_owner(key.0, session, params)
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

    pub(super) fn coverage_readable(&self, s: &str, key: &(Kind, String), state: &DocumentState, through: u64) -> bool {
        (key.0 != Kind::Script || self.subscriptions.get(s).is_some_and(|sub| sub.debugger && sub.has_script(&key.1)))
            && self.published_owner(s, key, state, through).is_some()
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
            if !self.coverage_readable(s, &key, state, through) {
                return Err(self.refusal());
            }
        }
        Ok(())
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
        result: &mut Value,
    ) -> Result<(), String> {
        if method == "Profiler.stop" {
            let profile = result.get_mut("profile").ok_or_else(|| self.refusal())?;
            return self.project_cpu_profile(s, self.coverage_state(s, checks)?, through, profile, false);
        }
        self.coverage_admit(method, params, s, checks, through)?;
        let (kind, field, id) = match method {
            "Profiler.takePreciseCoverage" | "Profiler.getBestEffortCoverage" => (Kind::Script, "result", "scriptId"),
            "CSS.stopRuleUsageTracking" => (Kind::Sheet, "ruleUsage", "styleSheetId"),
            _ => return Ok(()),
        };
        let state = self.coverage_state(s, checks)?;
        let rows = result.get_mut(field).and_then(Value::as_array_mut).ok_or_else(|| self.refusal())?;
        rows.retain(|row| {
            row[id].as_str().is_some_and(|id| {
                let key = (kind, id.to_string());
                self.coverage_readable(s, &key, state, through)
                    && (kind == Kind::Sheet
                        || self.coverage_sources[s].ids[&key]
                            .owner
                            .as_ref()
                            .is_some_and(|owner| row["url"].as_str() == Some(&owner.display_url)))
            })
        });
        Ok(())
    }
}
