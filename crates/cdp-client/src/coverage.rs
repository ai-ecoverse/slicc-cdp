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
    embedder: Option<String>,
    metadata: Value,
    map: Option<String>,
    symbol_urls: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Provenance {
    Unattributed,
    Corroborated(String),
    Contrary(&'static str),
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

const SHEET_REQUESTS: usize = 65536;

#[derive(Clone, Copy, Default)]
struct Hops {
    redirected: bool,
    protected: bool,
    withheld: bool,
}

#[derive(Default)]
struct SheetRequest {
    hops: Hops,
    chain: BTreeSet<String>,
    last: Option<String>,
}

#[derive(Default)]
pub(super) struct SheetRequests {
    requests: BTreeMap<(String, String), SheetRequest>,
    order: VecDeque<(String, String)>,
    urls: BTreeMap<(String, String), BTreeSet<String>>,
    evicted: BTreeSet<String>,
}

impl SheetRequests {
    fn unindex(&mut self, key: &(String, String), request: &SheetRequest) {
        for url in &request.chain {
            let index = (key.0.clone(), url.clone());
            if let Some(ids) = self.urls.get_mut(&index) {
                ids.remove(&key.1);
                if ids.is_empty() { self.urls.remove(&index); }
            }
        }
    }

    fn evict_oldest(&mut self) {
        while let Some(key) = self.order.pop_front() {
            if let Some(request) = self.requests.remove(&key) {
                self.unindex(&key, &request);
                self.evicted.insert(key.0);
                return;
            }
        }
    }

    pub(super) fn forget_target(&mut self, target: &str) {
        let keys: Vec<_> = self.requests.keys().filter(|key| key.0 == target).cloned().collect();
        for key in keys {
            if let Some(request) = self.requests.remove(&key) { self.unindex(&key, &request); }
        }
        self.order.retain(|key| key.0 != target);
        self.evicted.remove(target);
    }
}

fn hop_url(url: &str) -> Option<String> {
    let mut url = url::Url::parse(url).ok()?;
    url.set_fragment(None);
    Some(url.into())
}

fn location(headers: &Value) -> Option<&str> {
    headers.as_object()?.iter().find(|(name, _)| name.eq_ignore_ascii_case("location")).and_then(|(_, value)| value.as_str())
}

pub(super) struct Captured {
    subject: Value,
    watch: Option<Value>,
}

pub(super) struct Observed {
    observation: Observation,
    captured: Option<Captured>,
}

#[derive(Clone, Copy)]
enum Stage<'a> {
    Announcement,
    Use(u64, Option<&'a Captured>),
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
        let (frame, world, metadata, display_url, resource_url, embedder) = match kind {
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
                let embedder = params.get("embedderName").and_then(Value::as_str).map(str::to_owned);
                (&proof.frame[..], Some(unique), params, display, resource, embedder)
            }
            Kind::Sheet => {
                let h = &params["header"];
                let display = h["sourceURL"].as_str()?;
                let resource = match (flag(h, "isInline")?, flag(h, "hasSourceURL")?) {
                    (true, _) | (false, true) => "",
                    (false, false) => display,
                };
                (h["frameId"].as_str()?, None, h, display, resource, None)
            }
        };
        let target = self.session_target(session)?;
        let loader = self.document_versions.get(&(target, frame.into()))?.clone();
        if loader.is_empty() {
            return None;
        }
        let fields: &[&str] = match kind {
            Kind::Script => &["url", "embedderName", "hasSourceURL", "executionContextId", "debugSymbols", "sourceMapURL"],
            Kind::Sheet => &["sourceURL", "isInline", "hasSourceURL", "origin", "ownerNode", "sourceMapURL"],
        };
        let facts = fields.iter().filter_map(|&k| metadata.get(k).map(|v| (k.to_string(), v.clone()))).collect();
        Some(Owner {
            metadata: Value::Object(facts),
            frame: frame.into(),
            loader,
            world,
            symbol_urls,
            display_url: display_url.into(),
            resource_url: resource_url.into(),
            embedder,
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

    fn contrary_source(&self, session: &str, kind: Kind, owner: &Owner, frame_url: &str) -> Option<&'static str> {
        let resource = &owner.resource_url;
        let sheet = kind == Kind::Sheet;
        let withheld = |url: &str| if sheet { self.guard.sheet_withheld(url) } else { self.guard.url(url) };
        if !resource.is_empty() && (url::Url::parse(resource).is_err() || withheld(resource)
            || withheld(&shield::web_socket_as_http(resource))
            || !sheet && self.guard.resource_key(resource).is_some_and(|key| self.resource_marked(session, key)))
        {
            return Some("resource");
        }
        if sheet && !resource.is_empty() && self.sheet_hops(session, resource).is_some_and(|hops| hops.withheld) {
            return Some("resource");
        }
        if owner.symbol_urls.iter().any(|url| !url.is_empty() && self.resource_protected(session, url)) {
            return Some("debugSymbols");
        }
        let map = owner.map.as_deref().filter(|m| !m.is_empty())?;
        let resolved = url::Url::parse(map)
            .or_else(|_| url::Url::parse(if owner.resource_url.is_empty() { frame_url } else { &owner.resource_url })?.join(map));
        let shown = |url: &str| if sheet { !withheld(url) && !withheld(&shield::web_socket_as_http(url)) } else { !self.resource_protected(session, url) };
        (!resolved.is_ok_and(|url| shown(url.as_str()))).then_some("sourceMap")
    }

    fn sheet_url_marked(&self, session: &str, url: &str) -> bool {
        self.guard.resource_key(url).is_some_and(|key| self.resource_marked(session, key))
    }

    pub(super) fn observe_sheet_request(&mut self, session: Option<&str>, method: &str, params: &Value) {
        let Some(id) = params["requestId"].as_str().filter(|id| !id.is_empty()) else { return };
        let redirect_status = |status: &Value| status.as_u64().is_some_and(|status| matches!(status, 301 | 302 | 303 | 307 | 308));
        let (requested, from, headers) = match method {
            "Network.requestWillBeSent" => (
                params.pointer("/request/url").and_then(Value::as_str),
                params.pointer("/redirectResponse/url").and_then(Value::as_str),
                params.pointer("/redirectResponse/headers").filter(|_| params.get("redirectResponse").is_some()),
            ),
            "Network.responseReceived" if redirect_status(&params["response"]["status"]) => (None, None, params.pointer("/response/headers")),
            "Network.responseReceivedExtraInfo" if redirect_status(&params["statusCode"]) => (None, None, params.get("headers")),
            _ => return,
        };
        let Some(owner) = session.and_then(|session| self.session_target(session)) else { return };
        let key = (owner, id.to_owned());
        let known = self.sheet_requests.requests.contains_key(&key);
        if !known && !(method == "Network.requestWillBeSent" && params["type"] == "Stylesheet") { return }
        if !known {
            if self.sheet_requests.requests.len() >= SHEET_REQUESTS { self.sheet_requests.evict_oldest(); }
            self.sheet_requests.order.push_back(key.clone());
        }
        let mut request = self.sheet_requests.requests.remove(&key).unwrap_or_default();
        let base = from.map(str::to_owned).or_else(|| request.last.clone());
        let target = headers.and_then(location).zip(base.as_deref())
            .and_then(|(next, base)| url::Url::parse(base).ok()?.join(next).ok()).map(String::from);
        let urls: Vec<String> = [requested.map(str::to_owned), from.map(str::to_owned), target].into_iter().flatten().collect();
        request.hops.redirected |= from.is_some() || headers.is_some();
        for url in &urls {
            request.hops.protected |= self.guard.url(url);
            request.hops.withheld |= self.guard.sheet_withheld(url);
        }
        if let Some(url) = requested { request.last = Some(url.to_owned()); }
        for url in urls.iter().filter_map(|url| hop_url(url)) {
            if request.chain.len() < 64 && request.chain.insert(url.clone()) {
                self.sheet_requests.urls.entry((key.0.clone(), url)).or_default().insert(key.1.clone());
            }
        }
        self.sheet_requests.requests.insert(key, request);
    }

    #[cfg(test)]
    pub(super) fn tracked_sheet_requests(&self) -> usize {
        self.sheet_requests.requests.len()
    }

    fn sheet_hops(&self, session: &str, url: &str) -> Option<Hops> {
        let (Some(target), Some(url)) = (self.session_target(session), hop_url(url)) else { return None };
        let ids = self.sheet_requests.urls.get(&(target.clone(), url))?;
        Some(ids.iter()
            .filter_map(|id| self.sheet_requests.requests.get(&(target.clone(), id.clone())))
            .fold(Hops::default(), |all, request| Hops {
                redirected: all.redirected || request.hops.redirected,
                protected: all.protected || request.hops.protected,
                withheld: all.withheld || request.hops.withheld,
            }))
    }

    fn sheet_redirect_measured(&self, session: &str, receipt: &Value) -> bool {
        let evicted = self.session_target(session).is_some_and(|target| self.sheet_requests.evicted.contains(&target));
        receipt["isInline"] != true && receipt["hasSourceURL"] != true
            && receipt["sourceURL"].as_str().filter(|url| !url.is_empty())
                .is_some_and(|url| self.sheet_hops(session, url).map_or(evicted, |hops| hops.redirected && hops.protected))
    }

    fn sheet_redirect_marked(&self, session: &str, receipt: &Value) -> bool {
        receipt["isInline"] != true && receipt["hasSourceURL"] != true
            && receipt["sourceURL"].as_str().is_some_and(|url| !url.is_empty() && self.sheet_url_marked(session, url))
    }

    fn sheet_cut(&self, session: &str, receipt: &Value) -> bool {
        ["sourceURL", "sourceMapURL"].iter().filter_map(|key| receipt[*key].as_str()).any(|url| shield::sheet_reference(&self.guard, url).0)
            || self.sheet_redirect_marked(session, receipt)
            || self.sheet_redirect_measured(session, receipt)
    }

    pub(super) fn cut_marked_sheet_header(&self, session: &str, original: &Value, header: &mut Value) {
        let all = self.sheet_redirect_marked(session, original);
        let marked = |url: &str| self.sheet_url_marked(session, url);
        if let Some(map) = header.as_object_mut() { shield::cut_sheet_fields(&self.guard, map, all, &marked); }
    }

    pub(super) fn redact_sheet_urls(&self, session: &str, params: &Value, result: &mut Value) {
        let receipt = |id: &str| self.coverage_sources.get(session)
            .and_then(|sources| sources.ids.get(&(Kind::Sheet, id.into())))
            .and_then(|record| record.owner.as_ref())
            .map(|owner| &owner.metadata);
        let marked = |url: &str| self.sheet_url_marked(session, url);
        let mut todo = vec![(result, params["styleSheetId"].as_str().map(str::to_owned))];
        while let Some((node, inherited)) = todo.pop() {
            match node {
                Value::Array(items) => todo.extend(items.iter_mut().map(|item| (item, inherited.clone()))),
                Value::Object(map) => {
                    let id = map.get("styleSheetId").and_then(Value::as_str).map(str::to_owned).or(inherited);
                    let all = id.as_deref().and_then(receipt).is_some_and(|r| self.sheet_cut(session, r));
                    shield::cut_sheet_fields(&self.guard, map, all, &marked);
                    todo.extend(map.values_mut().map(|item| (item, id.clone())));
                }
                _ => {}
            }
        }
    }

    #[cfg(test)]
    pub(super) fn source_provenance(&self, session: &str, key: &(Kind, String), frame_url: &str) -> Option<Provenance> {
        let owner = self.coverage_sources.get(session)?.ids.get(key)?.owner.as_ref()?;
        Some(self.coverage_provenance(session, key.0, owner, frame_url))
    }

    fn coverage_provenance(&self, session: &str, kind: Kind, owner: &Owner, frame_url: &str) -> Provenance {
        if let Some(reason) = self.contrary_source(session, kind, owner, frame_url) {
            return Provenance::Contrary(reason);
        }
        if let Some(embedder) = owner.embedder.as_deref().filter(|name| kind == Kind::Script && !name.is_empty()) {
            if let Some(url) = self.coverage_inline(session, &owner.frame, &owner.loader, embedder)
                .and_then(|proof| self.coverage_commit_url(session, &owner.frame, &owner.loader, embedder, &proof))
            {
                return Provenance::Corroborated(url.to_owned());
            }
        }
        Provenance::Unattributed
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
            && !matches!(self.coverage_provenance(session, key.0, owner, &frame[1]), Provenance::Contrary(_))
    }

    pub(super) fn coverage_event_verdict(
        &self,
        session: &str,
        method: &str,
        params: &Value,
        state: &DocumentState,
    ) -> Option<Event> {
        let key = source(method, params)?;
        if !self.coverage_placed(session, &key, state) { return None }
        let record = &self.coverage_sources[session].ids[&key];
        let owner = record.owner.as_ref()?;
        if record.owner != self.coverage_owner(key.0, session, params) { return None }
        let mut facts = self.coverage_facts(session, state, method, params)?;
        self.add_owner(&mut facts, state, &key, owner, Stage::Announcement);
        facts.context = facts.addressed.take();
        #[cfg(test)]
        self.source_facts.borrow_mut().push(json!({"method":method,"page":facts.page,"proof":facts.context}));
        self.guard.engine().and_then(|e| e.event(&facts).ok())
    }

    pub(super) fn coverage_event_placed(&self, session: &str, method: &str, params: &Value, state: &DocumentState) -> bool {
        matches!(self.coverage_event_verdict(session, method, params, state), Some(Event::Pass))
    }

    pub(super) fn coverage_sheet_placed(&self, session: &str, event: &mut Value, state: &DocumentState) -> bool {
        let original = event["params"]["header"].clone();
        match self.coverage_event_verdict(session, "CSS.styleSheetAdded", &event["params"], state) {
            Some(Event::Pass) => {}
            Some(Event::Rewrite { params }) => event["params"] = params,
            _ => return false,
        }
        self.cut_marked_sheet_header(session, &original, &mut event["params"]["header"]);
        true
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

    pub(super) fn coverage_receipts(&self, session: &str, target: &str, state: &DocumentState, revision: &str) -> Vec<(&'static str, Value)> {
        let receipt = |frame: &str, loader: &str| json!({"sessionId":session,"revision":revision,"frameId":frame,"loaderId":loader});
        let root_receipt = |frame: &str, loader: &str| {
            let mut worlds = self.context_proofs.iter().filter(|((owner, _), proof)| owner == session && proof.frame == frame && proof.default
                && proof.loader.as_deref() == Some(loader) && matches!(proof.origin.as_str(), "null" | "://"));
            let mut out = receipt(frame, loader);
            if let (Some(((_, unique), _)), None) = (worlds.next(), worlds.next()) { out["uniqueId"] = json!(unique); }
            out
        };
        let srcdoc_target = self.targets.get(target).is_some_and(|info| info["type"] == "iframe")
            && state.page_scope.as_ref().is_some_and(|scope| scope.0 == target);
        let mut receipts = Vec::new();
        let mut opaque = serde_json::Map::new();
        for (id, evidence) in &state.frames {
            let (loader, url, parent) = (&evidence[0], evidence[1].as_str(), &evidence[4]);
            if loader.is_empty() || evidence[2] != "://" || self.frame_protected(id) { continue }
            if !parent.is_empty() {
                if matches!(url, "about:blank" | "about:srcdoc") || url::Url::parse(url).is_ok_and(|u| u.scheme() == "data") {
                    opaque.insert(id.clone(), receipt(id, loader));
                }
            } else if url == "about:blank" && self.owns_blank(target, id, loader) {
                receipts.push(("ownedBlank", root_receipt(id, loader)));
            } else if url == "about:srcdoc" && srcdoc_target {
                opaque.insert(id.clone(), root_receipt(id, loader));
            }
        }
        if !opaque.is_empty() { receipts.push(("opaqueDocuments", Value::Object(opaque))); }
        receipts
    }

    pub(super) fn coverage_facts(&self, session: &str, state: &DocumentState, method: &str, params: &Value) -> Option<DispatchFacts> {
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
        let target = self.session_target(session)?;
        let mut addressed = json!({"sessionId":session,"targetId":target,"revision":revision,"visibility":"public","level":"page",
            "documentLocked":self.document_locked(session),"boundFrames":state.frames.keys().collect::<Vec<_>>(),
            "frame":{"sessionId":session,"revision":revision,"frameId":frame,"loaderId":loader}});
        for (key, receipt) in self.coverage_receipts(session, &target, state, &revision) { addressed[key] = receipt; }
        Some(DispatchFacts {method:method.into(), params:params.clone(), page, addressed, context:Value::Null})
    }

    fn source_document(&self, session: &str, owner: &Owner, revision: &Value) -> Option<Value> {
        Some(json!({"sessionId":session,"targetId":self.session_target(session)?,"frameId":owner.frame,"loaderId":owner.loader,"revision":revision}))
    }

    fn source_subject(&self, session: &str, key: &(Kind, String), owner: &Owner, revision: &Value) -> Option<Value> {
        let document = self.source_document(session, owner, revision)?;
        Some(match key.0 {
            Kind::Script => {
                let unique = owner.world.as_ref()?;
                let proof = self.context_proofs.get(&(session.into(), unique.clone()))?;
                json!({"kind":"script","id":key.1,"document":document,"executionContextId":owner.metadata["executionContextId"],
                    "uniqueId":unique,"generation":proof.generation.to_string()})
            }
            Kind::Sheet => json!({"kind":"styleSheet","id":key.1,"document":document}),
        })
    }

    fn source_watch(&self, session: &str, key: &(Kind, String), owner: &Owner, revision: &Value) -> Option<Value> {
        if key.0 != Kind::Script { return None }
        let (observer, sequence, url, matching) = self.coverage_watch(session, &owner.frame, &owner.loader)?;
        Some(json!({"document":self.source_document(session, owner, revision)?,"observer":observer,"sequence":sequence.to_string(),
            "originalURL":url,"navigationSeenBeforeCommit":true,"matchingScriptRequestSeen":matching}))
    }

    fn source_capture(&self, session: &str, key: &(Kind, String), owner: &Owner, revision: &Value) -> Option<Captured> {
        Some(Captured { subject: self.source_subject(session, key, owner, revision)?, watch: self.source_watch(session, key, owner, revision) })
    }

    fn source_world(&self, session: &str, unique: &str, revision: &Value) -> Option<Value> {
        let proof = self.context_proofs.get(&(session.into(), unique.into()))?;
        let generation = proof.generation.to_string();
        let mut world = json!({"sessionId":session,"revision":revision,"frameId":proof.frame,"loaderId":proof.loader.as_ref()?,
            "visibility":"public","id":proof.id,"uniqueId":unique,"generation":generation,"origin":proof.origin,"isDefault":proof.default});
        if self.created_contexts.contains(&(session.to_string(), proof.id)) {
            world["createdWorld"] = json!({"id":proof.id,"sessionId":session,"revision":revision,"frameId":proof.frame,
                "loaderId":proof.loader,"uniqueId":unique,"generation":generation});
        }
        Some(world)
    }

    #[allow(clippy::too_many_arguments)]
    fn source_item(&self, session: &str, key: &(Kind, String), record: &Record, owner: &Owner, revision: &Value, frame_url: &str, stage: Stage<'_>) -> Option<Value> {
        let subject = self.source_subject(session, key, owner, revision)?;
        let watch = self.source_watch(session, key, owner, revision);
        let (captured, captured_watch) = match stage {
            Stage::Use(_, Some(c)) => (c.subject.clone(), c.watch.clone()),
            _ => (subject.clone(), watch.clone()),
        };
        let mut item = json!({"stage":"announcement","captured":captured,
            "current":{"subject":subject,"ambiguous":record.ambiguous,"published":record.published.map(|n| n.to_string())}});
        if let Stage::Use(through, _) = stage {
            item["stage"] = json!("use");
            item["through"] = json!(through.to_string());
        }
        if let (Some(captured), Some(current)) = (captured_watch, watch) {
            item["watch"] = json!({"guardianSession":current["observer"],"captured":captured,"current":current});
        }
        if let Provenance::Contrary(reason) = self.coverage_provenance(session, key.0, owner, frame_url) {
            item["adverse"] = json!({"subject":item["current"]["subject"],"reason":reason});
        }
        Some(item)
    }

    fn add_owner(&self, facts: &mut DispatchFacts, state: &DocumentState, key: &(Kind, String), owner: &Owner, stage: Stage<'_>) {
        let mut r = owner.metadata.clone();
        r["sessionId"] = facts.addressed["sessionId"].clone();
        r["revision"] = facts.addressed["revision"].clone();
        r["frameId"] = json!(owner.frame);
        r["loaderId"] = json!(owner.loader);
        r["visibility"] = json!("public");
        let frame_url = state.frames.get(&owner.frame).map_or("", |frame| frame[1].as_str());
        let session = facts.addressed["sessionId"].as_str().unwrap_or("").to_owned();
        if let Provenance::Corroborated(url) = self.coverage_provenance(&session, key.0, owner, frame_url) {
            facts.addressed["documentCommits"][&owner.frame] = json!({"sessionId":r["sessionId"],"loaderId":owner.loader,"url":url});
            r["inlineProof"] = json!({"sessionId":r["sessionId"],"revision":r["revision"],"frameId":owner.frame,"loaderId":owner.loader,
                "documentURL":owner.resource_url,"networkFromBeforeCommit":true,"scriptRequestObserved":false});
        }
        let group = match key.0 { Kind::Script => "scripts", Kind::Sheet => "styleSheets" };
        let ambiguous = self.coverage_sources.get(&session).and_then(|sources| sources.ids.get(key)).is_none_or(|record| record.ambiguous);
        if key.0 == Kind::Sheet && !ambiguous && self.sheet_redirect_measured(&session, &owner.metadata) {
            r["redirected"] = json!(true);
        }
        let fresh = facts.addressed[group].get(&key.1).is_none();
        let revision = r["revision"].clone();
        facts.addressed[group][&key.1] = r;
        let Some(record) = self.coverage_sources.get(&session).and_then(|sources| sources.ids.get(key)).filter(|_| fresh) else { return };
        if let Some(unique) = owner.world.as_deref() {
            if let Some(world) = self.source_world(&session, unique, &revision) { facts.addressed["sourceWorlds"][unique] = world; }
        }
        if let Some(item) = self.source_item(&session, key, record, owner, &revision, frame_url, stage) {
            match facts.addressed["sourceEvidence"].as_array_mut() {
                Some(items) => items.push(item),
                None => facts.addressed["sourceEvidence"] = json!([item]),
            }
        }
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

    pub(super) fn coverage_observation(&self, method: &str, params: &Value, s: &str, checks: &[(String, DocumentState)]) -> Result<Option<Observed>, String> {
        let filter = match method {
            "Debugger.getScriptSource" => "publicScriptSource",
            "Profiler.takePreciseCoverage" => "scripts",
            "CSS.stopRuleUsageTracking" => "styleSheets",
            _ => return Ok(None),
        };
        let state = self.coverage_state(s, checks)?;
        let mut facts = self.coverage_facts(s, state, method, params).ok_or_else(|| self.refusal())?;
        let mut captured = None;
        if let Some(key) = source(method, params) {
            let through = self.coverage_sequence(s);
            let owner = self.readable_owner(s, &key, state, through).ok_or_else(|| self.refusal())?;
            self.add_owner(&mut facts, state, &key, owner, Stage::Use(through, None));
            captured = self.source_capture(s, &key, owner, &facts.addressed["revision"]);
        }
        let engine = self.guard.engine().ok_or_else(|| self.refusal())?;
        #[cfg(test)]
        self.source_facts.borrow_mut().push(json!({"method":method,"page":facts.page,"proof":facts.addressed}));
        if !matches!(engine.command(&facts), Ok(Command::Allow { reply_filter:Some(f) }) if f == filter) { return Err(self.refusal()) }
        let mixed = engine.measured_page(&facts.page).map_err(|_| self.refusal())?.mixed;
        Ok(Some(Observed { observation: Observation { revision:facts.page.revision.ok_or_else(|| self.refusal())?, mixed }, captured }))
    }

    pub(super) fn coverage_exchange(&mut self, method: &str, params: Value, session: Option<&str>, timeout: Duration, backend: &mut Option<Value>) -> Result<Value, String> {
        let document = self.reply_document(session);
        let wire = self.exchange_envelope(method, params, session, timeout, false)?;
        *backend = wire.get("error").cloned();
        self.unpack_reply(method, wire, session, &document, &mut None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn coverage_error(&self, method: &str, params: &Value, s: &str, checks: &[(String, DocumentState)], through: u64, observed: Option<&Observed>, error: &Value) -> bool {
        let Some(observed) = observed else { return false };
        let Ok(state) = self.coverage_state(s, checks) else { return false };
        let Some(mut facts) = self.coverage_facts(s, state, method, params) else { return false };
        if let Some(key) = source(method, params) {
            let Some(owner) = self.readable_owner(s, &key, state, through) else { return false };
            self.add_owner(&mut facts, state, &key, owner, Stage::Use(through, observed.captured.as_ref()));
        }
        #[cfg(test)]
        self.source_facts.borrow_mut().push(json!({"method":method,"reply":true,"backendError":true,"page":facts.page,"proof":facts.addressed}));
        let reply = MeasuredReply { method:facts.method, params:facts.params, page:facts.page, addressed:facts.addressed,
            backend_error:Some(error.clone()), observed:Some(observed.observation.clone()), ..Default::default() };
        matches!(self.guard.engine().and_then(|engine| engine.project_reply(reply).ok()), Some(Projection::BackendError { .. }))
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
        observed: Option<Observed>,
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
            let captured = observed.as_ref().and_then(|o| o.captured.as_ref());
            if let Some(f) = &mut facts { self.add_owner(f, state, &key, owner, Stage::Use(through, captured)); }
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
                if let Some(f) = &mut facts { self.add_owner(f, state, &key, owner, Stage::Use(through, None)); }
                true
            });
        }
        if let Some(f) = facts {
            #[cfg(test)]
            self.source_facts.borrow_mut().push(json!({"method":method,"reply":true,"page":f.page,"proof":f.addressed}));
            let reply = MeasuredReply { method:f.method, params:f.params, page:f.page, addressed:f.addressed,
                result:result.take(), observed:observed.map(|o| o.observation), ..Default::default() };
            match self.guard.engine().and_then(|engine| engine.project_reply(reply).ok()) {
                Some(Projection::Reply(Reply::Result { result: projected })) => *result = projected,
                _ => return Err(self.refusal()),
            }
        }
        Ok(())
    }
}
