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
    url: String,
    map: Option<String>,
    embedder: Option<String>,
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

impl Cdp {
    fn coverage_owner(&self, kind: Kind, session: &str, params: &Value) -> Option<Owner> {
        let metadata = match kind { Kind::Script => params, Kind::Sheet => &params["header"] };
        if metadata.get("hasSourceURL").is_some_and(|flag| flag.as_bool() != Some(false)) {
            return None;
        }
        let mut embedder = None;
        let mut symbol_urls = Vec::new();
        let (frame, world, url, map) = match kind {
            Kind::Script => {
                if let Some(name) = params.get("embedderName") {
                    embedder = Some(name.as_str()?.to_owned());
                }
                if let Some(symbols) = params.get("debugSymbols") {
                    for entry in symbols.as_array()? {
                        if let Some(url) = entry.as_object()?.get("externalURL") {
                            symbol_urls.push(url.as_str()?.to_owned());
                        }
                    }
                }
                let unique = self.subscription_context(session, params)?;
                let proof = self.context_proofs.get(&(session.into(), unique.clone()))?;
                (&proof.frame[..], Some(unique), &params["url"], params.get("sourceMapURL"))
            }
            Kind::Sheet => {
                let h = &params["header"];
                (h["frameId"].as_str()?, None, &h["sourceURL"], h.get("sourceMapURL"))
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
            embedder,
            symbol_urls,
            url: url.as_str()?.into(),
            map: match map {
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
        if std::iter::once(&owner.url).chain(&owner.embedder).chain(&owner.symbol_urls)
            .any(|url| !url.is_empty() && self.resource_protected(session, url))
        {
            return false;
        }
        let Some(map) = owner.map.as_deref().filter(|m| !m.is_empty()) else { return true };
        url::Url::parse(map)
            .or_else(|_| url::Url::parse(if owner.url.is_empty() { frame_url } else { &owner.url })?.join(map))
            .is_ok_and(|url| !self.resource_protected(session, url.as_str()))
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

    fn coverage_readable(&self, s: &str, key: &(Kind, String), state: &DocumentState, through: u64) -> bool {
        self.coverage_sources.get(s).and_then(|sources| sources.ids.get(key))
            .is_some_and(|r| r.published.is_some_and(|at| at <= through) && !r.ambiguous)
            && (key.0 != Kind::Script || self.subscriptions.get(s).is_some_and(|sub| sub.debugger && sub.has_script(&key.1)))
            && self.coverage_placed(s, key, state)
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

    pub(super) fn coverage_reply(
        &self,
        method: &str,
        params: &Value,
        s: &str,
        checks: &[(String, DocumentState)],
        through: u64,
        result: &mut Value,
    ) -> Result<(), String> {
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
                            .is_some_and(|owner| row["url"].as_str() == Some(&owner.url)))
            })
        });
        Ok(())
    }
}
