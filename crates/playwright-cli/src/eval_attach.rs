use crate::action::Report;
use crate::args::{Invocation, Output};
use crate::browser;
use crate::cdp::{self, Cdp};
use crate::eval_lease::AttachmentLease;
use crate::eval_scope::Scope;
use crate::session::Session;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub(crate) fn precheck(invocation: &Invocation) -> Result<(), String> {
    if invocation.positionals.len() != 1 { return Err("eval-attach requires <file> containing a JavaScript body with send(payload)\n".into()) }
    Scope::parse(invocation)?;
    crate::eval_frames::origins(invocation)?;
    if invocation.flags.get("world").is_some_and(|world| !matches!(world.as_str(), "main" | "isolated")) {
        return Err("eval-attach: --world must be main or isolated\n".into());
    }
    Ok(())
}

fn emit(event: Value) -> Result<(), String> {
    println!("{}", cdp_client::url_params::apply(&crate::sanitize::json_c1(&event.to_string())));
    io::stdout().flush().map_err(|_| "eval-attach: failed to write event\n".into())
}

pub(crate) fn hold(cdp: &mut Cdp, state: &mut Session, invocation: &Invocation) -> Output {
    let scope = match Scope::parse(invocation) { Ok(scope) => scope, Err(message) => return Output::err(message) };
    let path = invocation.cwd.clone().unwrap_or_default().join(&invocation.positionals[0]);
    let source = match fs::read_to_string(path) { Ok(source) => source, Err(error) => return Output::err(format!("eval-attach: cannot read script: {error}\n")) };
    let lease = match AttachmentLease::claim(invocation) { Ok(lease) => lease, Err(message) => return Output::err(message) };
    let world = invocation.flags.get("world").map(String::as_str).unwrap_or("main");
    let early = invocation.flags.contains_key("early");
    let (same_origin, origins) = crate::eval_frames::origins(invocation).unwrap();
    let cross_origin = (same_origin || !origins.is_empty()) && cdp.eval_attach_cross_origin_available();
    let mut holder = Holder { lease: &lease, scope, source, world, early, same_origin, origins, cross_origin, active: BTreeMap::new(), observed: BTreeSet::new(), tabs: BTreeMap::new(), withheld: BTreeMap::new(), refused: Refusals::default(), key: format!("__slicc_{}", lease.id.replace('-', "_")), invocation, state, id: &lease.id };
    let result = holder.run(cdp, &lease);
    for tab in holder.tabs.values() {
        if early { cdp.eval_attach_early_stop(&tab.session); }
        stop_children(cdp, tab);
        cdp::detach(cdp, &tab.session);
    }
    for tab in holder.withheld.values() { stop_children(cdp, tab); }
    let reason = result.as_deref().unwrap_or("error");
    let finished = lease.finish(reason).and_then(emit);
    match result.and(finished.map(|_| String::new())) { Ok(_) => Output::ok(""), Err(message) => Output::err(message) }
}

const RECOVERY_ATTEMPTS: u8 = 4;

#[derive(Default)]
struct Recovery {
    loader: String,
    replays: u8,
    rollbacks: u8,
    reported: bool,
}

struct Tab {
    target: String,
    children: BTreeMap<String, Tab>,
    session: String,
    seen: usize,
    root_loader: String,
    recovery: Recovery,
    finish_early: bool,
    contexts: BTreeMap<i64, Value>,
    attempted: BTreeMap<String, Option<Installed>>,
    retries: BTreeMap<String, u8>,
    reattempts: BTreeMap<String, u8>,
    snapshot: usize,
    moved: bool,
    ended: BTreeSet<String>,
    installed: Option<Installed>,
}

impl Tab {
    fn fresh(target: &str, session: String, seen: usize) -> Tab {
        Tab { target: target.to_string(), children: BTreeMap::new(), session, seen, root_loader: String::new(), recovery: Recovery::default(), finish_early: false, contexts: BTreeMap::new(), attempted: BTreeMap::new(), retries: BTreeMap::new(), reattempts: BTreeMap::new(), snapshot: seen, moved: false, ended: BTreeSet::new(), installed: None }
    }

    fn rollback(&mut self, previous: Option<&str>, unique: &str) -> bool {
        previous.is_some_and(|loader| !loader.is_empty()) && self.reattempt(previous, unique)
    }

    fn reattempt(&mut self, previous: Option<&str>, unique: &str) -> bool {
        let previous = previous.filter(|loader| !loader.is_empty());
        let spent = match previous { Some(_) => &mut self.recovery.rollbacks, None => self.reattempts.entry(unique.to_string()).or_default() };
        if *spent >= RECOVERY_ATTEMPTS - 1 { return false }
        *spent += 1;
        if let Some(previous) = previous { previous.clone_into(&mut self.root_loader); }
        self.attempted.remove(unique);
        self.finish_early = false;
        true
    }

    fn recover(&mut self, early: bool, previous: Option<&str>, unique: &str) -> bool {
        if early { self.rollback(previous, unique) } else { self.reattempt(previous, unique) }
    }
}

#[derive(Clone)]
struct Installed {
    context: String,
    default: String,
    frame: String,
    loader: String,
    record: Value,
}

struct Holder<'a> {
    lease: &'a AttachmentLease,
    scope: Scope,
    source: String,
    world: &'a str,
    early: bool,
    same_origin: bool,
    origins: Vec<String>,
    cross_origin: bool,
    active: BTreeMap<String, Value>,
    observed: BTreeSet<String>,
    tabs: BTreeMap<String, Tab>,
    withheld: BTreeMap<String, Tab>,
    refused: Refusals,
    key: String,
    invocation: &'a Invocation,
    state: &'a Session,
    id: &'a str,
}

enum LastRefusal {
    RootGuard(Option<String>),
    Document(String),
}

#[derive(Default)]
struct Refusals {
    by_key: BTreeMap<String, LastRefusal>,
}

impl Refusals {
    fn guard(&mut self, target: &str, loader: Option<&str>) -> bool {
        if let Some(loader) = loader { self.observe_root(target, loader, true); }
        if matches!(self.by_key.get(target), Some(LastRefusal::RootGuard(_))) { return false }
        self.by_key.insert(target.into(), LastRefusal::RootGuard(loader.map(str::to_owned)));
        true
    }

    fn document(&mut self, key: &str, marker: &str) -> bool {
        if matches!(self.by_key.get(key), Some(LastRefusal::Document(known)) if known == marker) { return false }
        self.by_key.insert(key.into(), LastRefusal::Document(marker.into()));
        true
    }

    fn observe_root(&mut self, target: &str, loader: &str, locked: bool) {
        let Some(LastRefusal::RootGuard(known)) = self.by_key.get_mut(target) else { return };
        if known.as_deref() == Some(loader) { return }
        if known.is_none() && locked { *known = Some(loader.into()); }
        else { self.by_key.remove(target); }
    }
}

#[derive(Default)]
struct Visit<'a> {
    infos: &'a [Value],
    locked: bool,
    named: bool,
}

impl Holder<'_> {
    fn refuse_guard(&mut self, target: &str, loader: Option<&str>) -> Result<(), String> {
        if !self.refused.guard(target, loader) { return Ok(()) }
        emit(json!({"event":"refused","attachmentId":self.id,"tab":target,"frameId":target,"reason":"guard"}))
    }

    fn run(&mut self, cdp: &mut Cdp, lease: &AttachmentLease) -> Result<String, String> {
        let mut input = crate::holder_input::input()?;
        emit(json!({"event":"ready","attachmentId":self.id,"world":self.world,"early":self.early}))?;
        let mut discovery = Instant::now() - Duration::from_millis(250);
        loop {
            if let Err(mpsc::TryRecvError::Disconnected) = input() { return Ok("stdin".into()) }
            if lease.stopping() { return Ok("detach".into()) }
            if discovery.elapsed() >= Duration::from_millis(250) {
                self.discover(cdp)?;
                discovery = Instant::now();
            }
            self.observed.clear();
            let targets: Vec<_> = self.tabs.keys().cloned().collect();
            for target in targets {
                let mut tab = self.tabs.remove(&target).unwrap();
                let result = self.tick(cdp, &target, &mut tab);
                if self.early && tab.finish_early { cdp.eval_attach_early_finish(&tab.session); }
                tab.finish_early = false;
                self.tabs.insert(target, tab);
                result?;
            }
            let roots: Vec<_> = self.withheld.keys().cloned().collect();
            for target in roots {
                let mut tab = self.withheld.remove(&target).unwrap();
                match self.withheld_tick(cdp, &target, &mut tab) {
                    Ok(false) => stop_children(cdp, &tab),
                    kept => { self.withheld.insert(target, tab); kept?; }
                }
            }
            self.active.retain(|key, _| self.observed.contains(key));
            lease.publish(self.active.values().cloned().collect())?;
            cdp.pump(Instant::now() + Duration::from_millis(100))?;
            for notice in cdp.take_notices() { crate::sanitize::notice(&notice); }
        }
    }

    fn discover(&mut self, cdp: &mut Cdp) -> Result<(), String> {
        let pages = match browser::listed_pages(cdp) {
            Err(message) if cdp::transport_error(&message) => return Err(message),
            listed => listed.ok().flatten(),
        };
        let mut live: Option<BTreeSet<_>> = pages.as_ref().map(|pages| pages.iter().map(|page| page.target_id.clone()).collect());
        if let (Scope::Tab(target), Some(live)) = (&self.scope, &mut live) { live.insert(target.clone()); }
        let removed: Vec<_> = self.tabs.keys().filter(|target| live.as_ref().is_some_and(|live| !live.contains(*target)) || cdp.is_protected_target(target)).cloned().collect();
        for target in removed {
            let tab = self.tabs.remove(&target).unwrap();
            if cdp.is_protected_target(&target) { self.refuse_guard(&target, None)?; }
            if self.early { cdp.eval_attach_early_stop(&tab.session); }
            stop_children(cdp, &tab);
            cdp::detach(cdp, &tab.session);
        }
        let candidates: Vec<_> = if let Scope::Tab(target) = &self.scope { vec![target.clone()] }
            else { pages.iter().flatten().filter(|page| self.scope.matches(&page.target_id, &page.url)).map(|page| page.target_id.clone()).collect() };
        for target in candidates {
            if self.tabs.contains_key(&target) { continue }
            let info = cdp.call("Target.getTargetInfo", json!({"targetId":target}), None);
            if !info.is_ok_and(|info| info["targetInfo"]["type"] == "page" && info["targetInfo"].get("parentFrameId").is_none()) {
                self.release_withheld(cdp, &target);
                self.refuse_guard(&target, None)?;
                continue;
            }
            let seen = cdp.events().len();
            let attached = cdp::attach(cdp, &target).and_then(|session| {
                if self.state.owned.contains(&target) {
                    if let Some(proof) = self.state.created_blanks.get(&target) { cdp.restore_created_blank(&target, proof); }
                }
                if self.early {
                    if let Err(message) = cdp.eval_attach_early_arm(&session) { cdp::detach(cdp, &session); return Err(message) }
                }
                for method in ["Page.enable", "Runtime.enable", "Network.enable"] {
                    if let Err(message) = cdp.call(method, json!({}), Some(&session)) { cdp::detach(cdp, &session); return Err(message) }
                }
                Ok(session)
            });
            match attached {
                Ok(session) => {
                    self.release_withheld(cdp, &target);
                    self.tabs.insert(target.clone(), Tab::fresh(&target, session, seen));
                }
                Err(_) => {
                    self.refuse_guard(&target, None)?;
                    if matches!(&self.scope, Scope::Tab(_)) && !self.origins.is_empty() && cdp.is_protected_target(&target) {
                        self.withheld.entry(target.clone()).or_insert_with(|| Tab::fresh(&target, String::new(), cdp.events().len()));
                    } else { self.release_withheld(cdp, &target); }
                }
            }
        }
        Ok(())
    }

    fn release_withheld(&mut self, cdp: &mut Cdp, target: &str) {
        if let Some(tab) = self.withheld.remove(target) { stop_children(cdp, &tab); }
    }

    fn withheld_tick(&mut self, cdp: &mut Cdp, target: &str, tab: &mut Tab) -> Result<bool, String> {
        let listed = match cdp.call("Target.getTargets", json!({}), None) {
            Err(message) if cdp::transport_error(&message) => return Err(message),
            listed => listed.ok().and_then(|value| value["targetInfos"].as_array().cloned()),
        };
        let Some(infos) = listed else { return Ok(true) };
        if !infos.iter().any(|info| info["targetId"] == target && info["type"] == "page" && info.get("parentFrameId").is_none()) { return Ok(false) }
        prune_children(cdp, tab, &infos);
        let stray: Vec<_> = tab.children.keys().filter(|id| !infos.iter().any(|info| info["targetId"] == id.as_str() && crate::eval_frames::withheld_child(info, target))).cloned().collect();
        for id in stray {
            if let Some(child) = tab.children.remove(&id) { stop_children(cdp, &child); cdp::detach(cdp, &child.session); }
        }
        let parents: BTreeSet<_> = infos.iter().filter(|info| crate::eval_frames::withheld_child(info, target)).filter_map(|info| info["parentFrameId"].as_str()).map(str::to_owned).collect();
        for parent in parents {
            let chain = [crate::eval_frames::Document::withheld_root(target, &parent)];
            match crate::eval_frames::verify(cdp, &chain) {
                Err(message) if cdp::transport_error(&message) => return Err(message),
                Err(_) => return Ok(false),
                Ok(()) => {}
            }
            let scoped: Vec<_> = infos.iter().filter(|info| info["parentFrameId"] != parent.as_str() || crate::eval_frames::withheld_child(info, target)).cloned().collect();
            let root = chain[0].frame.clone();
            self.remote(cdp, target, tab, &root, &chain, &mut Visit { infos: &scoped, ..Default::default() })?;
        }
        Ok(true)
    }

    fn same_origin(&self, chain: &[crate::eval_frames::Document], origin: &str) -> bool {
        self.same_origin && !chain[0].is_withheld() && origin == chain[0].text("securityOrigin")
    }

    fn tick(&mut self, cdp: &mut Cdp, target: &str, tab: &mut Tab) -> Result<(), String> {
        absorb(cdp, tab);
        let tree = match cdp.eval_attach_tree(&tab.session, self.same_origin || !self.origins.is_empty()) {
            Ok(cdp::EvalAttachTree::Open(tree)) => tree,
            Ok(cdp::EvalAttachTree::Locked { tree, infos, scope_url }) => {
                tab.installed = None;
                let loader = tree["frameTree"]["frame"]["loaderId"].as_str().filter(|id| !id.is_empty());
                if self.scope.matches(target, &scope_url) {
                    let mut visit = Visit { infos: &infos, locked: true, named: false };
                    self.visit(cdp, target, tab, &tree["frameTree"], &[], &mut visit)?;
                    if !visit.named { return self.refuse_guard(target, loader) }
                }
                if let Some(loader) = loader { self.refused.observe_root(target, loader, true); }
                return Ok(());
            }
            Err(message) if cdp::transport_error(&message) => return Err(message),
            Err(_) => { tab.installed = None; return self.refuse_guard(target, None) }
        };
        snapshot(cdp, tab);
        let frame = &tree["frameTree"]["frame"];
        let frame_id = text(frame, "id");
        let loader = text(frame, "loaderId");
        let url = text(frame, "url");
        if cdp.guard().url(url) || cdp.guard().url(text(frame, "unreachableUrl")) {
            tab.installed = None;
            tab.finish_early = true;
            return self.refuse_guard(target, (!loader.is_empty()).then_some(loader));
        }
        let root = !frame_id.is_empty() && !loader.is_empty() && frame.get("parentId").is_none();
        if root { self.refused.observe_root(target, loader, false); }
        if !root || !self.scope.matches(target, url) {
            tab.installed = None;
            tab.finish_early = true;
            return Ok(());
        }
        let infos = if self.same_origin || !self.origins.is_empty() {
            let listed = match cdp.call("Target.getTargets", json!({}), None) {
                Err(message) if cdp::transport_error(&message) => return Err(message),
                listed => listed.ok().and_then(|value| value["targetInfos"].as_array().cloned()),
            };
            let Some(infos) = listed else { return self.visit(cdp, target, tab, &json!({"frame":frame}), &[], &mut Visit::default()) };
            infos
        } else { Vec::new() };
        prune_children(cdp, tab, &infos);
        self.visit(cdp, target, tab, &tree["frameTree"], &[], &mut Visit { infos: &infos, ..Default::default() })
    }

    fn visit(&mut self, cdp: &mut Cdp, target: &str, tab: &mut Tab, node: &Value, ancestors: &[crate::eval_frames::Document], visit: &mut Visit) -> Result<(), String> {
        let infos = visit.infos;
        if ancestors.len() >= 64 { return Ok(()) }
        absorb(cdp, tab);
        let frame = &node["frame"];
        let mut chain = ancestors.to_vec();
        chain.push(crate::eval_frames::Document { target: tab.target.clone(), session: tab.session.clone(), frame: frame.clone() });
        let child = !ancestors.is_empty();
        visit.named |= child;
        let origin = text(frame, "securityOrigin");
        let requested = !child || self.same_origin(&chain, origin) || self.origins.iter().any(|wanted| wanted == origin);
        let withheld_here = child && crate::eval_frames::positive_origin(cdp, &frame["securityOrigin"]);
        let reason = if child && (visit.locked || withheld_here || cdp.document_locked(&tab.session) || crate::eval_frames::verify(cdp, &chain).is_err()) { Some("guard") }
            else if !requested { Some("origin-not-requested") }
            else if child && origin != chain[0].text("securityOrigin") && !self.cross_origin { Some(crate::eval_frames::UNAVAILABLE) }
            else { None };
        if let Some(reason) = reason {
            self.refuse_document(target, frame, &chain, text(frame, "loaderId"), reason)?;
            if reason == "guard" {
                if !withheld_here || (!self.same_origin && self.origins.is_empty()) { return Ok(()) }
                let mut withheld = ancestors.to_vec();
                withheld.push(crate::eval_frames::Document::withheld_local(&tab.target, &tab.session, frame));
                if crate::eval_frames::verify(cdp, &withheld).is_err() { return Ok(()) }
                let placeholder = withheld.last().unwrap().frame.clone();
                for node in node["childFrames"].as_array().cloned().unwrap_or_default() {
                    if !infos.iter().any(|info| info["type"] == "iframe" && info["targetId"] == node["frame"]["id"] && info["parentFrameId"] == frame["id"]) {
                        self.visit(cdp, target, tab, &node, &withheld, visit)?;
                    }
                }
                return self.remote(cdp, target, tab, &placeholder, &withheld, visit);
            }
        } else if !visit.locked {
            self.document(cdp, target, tab, frame, &chain)?;
        }
        if !child && self.early && tab.finish_early {
            cdp.eval_attach_early_finish(&tab.session);
            tab.finish_early = false;
        }
        if !self.same_origin && self.origins.is_empty() { return Ok(()) }
        let locals = node["childFrames"].as_array().cloned().unwrap_or_default();
        for node in &locals {
            if !infos.iter().any(|info| info["type"] == "iframe" && info["targetId"] == node["frame"]["id"] && info["parentFrameId"] == frame["id"]) {
                self.visit(cdp, target, tab, node, &chain, visit)?;
            }
        }
        self.remote(cdp, target, tab, frame, &chain, visit)
    }

    fn remote(&mut self, cdp: &mut Cdp, target: &str, tab: &mut Tab, frame: &Value, chain: &[crate::eval_frames::Document], visit: &mut Visit) -> Result<(), String> {
        let remote: Vec<_> = visit.infos.iter().filter(|info| info["type"] == "iframe" && info["parentFrameId"] == frame["id"]).collect();
        for info in remote {
            let id = text(info, "targetId");
            if id.is_empty() || chain.iter().any(|document| document.text("id") == id) { continue }
            visit.named = true;
            let origin = url::Url::parse(text(info, "url")).ok().map(|url| url.origin().ascii_serialization()).unwrap_or_default();
            let seed = json!({"id":id,"parentId":frame["id"],"securityOrigin":origin});
            if cdp.is_protected_target(id) || !browser::ordinary_frame_url(cdp.guard(), text(info, "url")) {
                self.refuse_document(target, &seed, chain, "blocked", "guard")?;
                if cdp.is_protected_target(id) && crate::eval_frames::positive_origin(cdp, &info["url"]) && chain.len() < 64 {
                    let mut withheld = chain.to_vec();
                    withheld.push(crate::eval_frames::Document::withheld(id, &frame["id"]));
                    if crate::eval_frames::verify(cdp, &withheld).is_err() { continue }
                    let placeholder = withheld.last().unwrap().frame.clone();
                    self.remote(cdp, target, tab, &placeholder, &withheld, visit)?;
                }
                continue;
            }
            let requested = self.same_origin(chain, &origin) || self.origins.contains(&origin);
            if origin != chain[0].text("securityOrigin") && !self.cross_origin {
                self.refuse_document(target, &seed, chain, "blocked", if requested { crate::eval_frames::UNAVAILABLE } else { "origin-not-requested" })?;
                continue;
            }
            if visit.locked || tab.children.len() >= 256 && !tab.children.contains_key(id) { self.refuse_document(target, &seed, chain, "blocked", "guard")?; continue; }
            let opened = if let Some(child) = tab.children.remove(id) { Ok(child) } else {
                let seen = cdp.events().len();
                cdp::attach(cdp, id).and_then(|session| {
                    let enabled = ["Page.enable", "Runtime.enable", "Network.enable"].iter().try_for_each(|method| cdp.call(method, json!({}), Some(&session)).map(|_| ()));
                    if let Err(message) = enabled { cdp::detach(cdp, &session); return Err(message) }
                    Ok(Tab::fresh(id, session, seen))
                })
            };
            match opened {
                Ok(mut child) => {
                    if let Ok(tree) = cdp.call("Page.getFrameTree", json!({}), Some(&child.session)) {
                        snapshot(cdp, &mut child);
                        if tree["frameTree"]["frame"]["id"] == id && tree["frameTree"]["frame"]["parentId"] == frame["id"] {
                            self.visit(cdp, target, &mut child, &tree["frameTree"], chain, visit)?;
                        } else { self.refuse_document(target, &seed, chain, "blocked", "guard")?; }
                    } else { self.refuse_document(target, &seed, chain, "blocked", "guard")?; }
                    tab.children.insert(id.to_string(), child);
                }
                Err(_) => self.refuse_document(target, &seed, chain, "blocked", "guard")?,
            }
        }
        Ok(())
    }

    fn refuse_document(&mut self, target: &str, frame: &Value, chain: &[crate::eval_frames::Document], document: &str, reason: &str) -> Result<(), String> {
        self.refuse_site(target, frame, chain, document, reason, None, None, None)
    }

    fn unverified(&mut self, target: &str, frame: &Value, chain: &[crate::eval_frames::Document], document: &str, site: &str) -> Result<(), String> {
        self.refuse_site(target, frame, chain, document, "unverified-context", Some(site), None, None)
    }

    fn unverified_diag(&mut self, target: &str, frame: &Value, chain: &[crate::eval_frames::Document], document: &str, site: &str, cause: &str, relation: &str) -> Result<(), String> {
        self.refuse_site(target, frame, chain, document, "unverified-context", Some(site), Some(cause), Some(relation))
    }

    fn refuse_site(&mut self, target: &str, frame: &Value, chain: &[crate::eval_frames::Document], document: &str, reason: &str, site: Option<&str>, cause: Option<&str>, relation: Option<&str>) -> Result<(), String> {
        let frame_id = text(frame, "id");
        let key = if chain.len() == 1 && frame.get("parentId").is_none() { target.to_string() } else { format!("{target}:{frame_id}") };
        if !self.refused.document(&key, document) { return Ok(()) }
        let mut event = json!({"event":"refused","attachmentId":self.id,"tab":target,"frameId":frame_id,"reason":reason});
        if let Some(site) = site { event["site"] = json!(site); }
        if let Some(cause) = cause { event["cause"] = json!(cause); }
        if let Some(relation) = relation { event["frame"] = json!(relation); }
        if chain.len() > 1 || frame.get("parentId").is_some() {
            event["parentFrameId"] = frame["parentId"].clone();
            event["origin"] = if reason == "guard" { Value::Null } else { frame["securityOrigin"].clone() };
        }
        emit(event)
    }

    fn event_fields(&self, cdp: &mut Cdp, mut event: Value, chain: &[crate::eval_frames::Document]) -> Result<Value, String> {
        if chain.len() > 1 {
            let framed = chain[0].is_withheld_root();
            let evidence: Vec<_> = chain.iter().enumerate().map(|(index, document)| document.evidence(cdp, index.checked_sub(1).filter(|_| !framed).map(|index| &chain[index]))).collect();
            let child = evidence.last().unwrap();
            for key in ["origin", "permissionsPolicy", "toolsAllowed", "allow", "srcOrigin"] { event[key] = child[key].clone(); }
            event["parentFrameId"] = json!(chain[chain.len() - 2].text("id"));
            event["ancestors"] = json!(&evidence[..evidence.len() - 1]);
        }
        if chain.len() > 1 { crate::eval_frames::verify(cdp, chain)?; }
        Ok(event)
    }

    fn document(&mut self, cdp: &mut Cdp, target: &str, tab: &mut Tab, frame: &Value, chain: &[crate::eval_frames::Document]) -> Result<(), String> {
        let frame_id = text(frame, "id");
        let loader = text(frame, "loaderId");
        let url = text(frame, "url");
        let early = self.early && chain.len() == 1;
        let default = default_context(tab, frame_id).cloned();
        if chain.len() == 1 && root_moved(cdp, tab, frame_id) { return Ok(()) }
        if chain.len() == 1 && tab.recovery.loader != loader { tab.recovery = Recovery { loader:loader.into(), ..Default::default() }; }
        let changed = chain.len() == 1 && tab.root_loader != loader;
        let recovering = changed && !tab.root_loader.is_empty();
        if changed {
            if default.as_ref().is_none_or(|c| !tab.root_loader.is_empty() && tab.attempted.contains_key(text(c, "uniqueId"))) {
                if tab.recovery.replays >= RECOVERY_ATTEMPTS {
                    if !std::mem::replace(&mut tab.recovery.reported, true) {
                        return emit(json!({"event":"refused","attachmentId":self.id,"tab":target,"frameId":frame_id,"reason":"replay-exhausted"}));
                    }
                    return Ok(());
                }
                match cdp.eval_attach_replay_contexts(&tab.session, loader) {
                    Ok(None) => return Ok(()),
                    Ok(Some(from)) => { tab.contexts.clear(); tab.seen = from; }
                    Err(_) => {}
                }
                tab.recovery.replays += 1;
                return Ok(());
            }
            if recovering {
                if !cdp.eval_attach_recovered_root(&tab.session, loader) { return Ok(()) }
                absorb(cdp, tab);
                if root_moved(cdp, tab, frame_id) || default_context(tab, frame_id) != default.as_ref() { return Ok(()) }
            }
        }
        let Some(default) = default else { return Ok(()) };
        let unique = text(&default, "uniqueId");
        if unique.is_empty() { return self.unverified(target, frame, chain, loader, "default-no-uniqueId") }
        if tab.installed.as_ref().is_some_and(|installed| installed.default != unique || installed.loader != loader) { tab.installed = None; }
        if !tab.attempted.contains_key(unique) {
            if early && cdp.eval_attach_early_waiting(&tab.session, unique) { return Ok(()) }
            let previous = changed.then(|| std::mem::replace(&mut tab.root_loader, loader.into()));
            if early {
                tab.finish_early = cdp.eval_attach_early_paused(&tab.session, unique);
                if !cdp.eval_attach_early_paused(&tab.session, unique) {
                    tab.attempted.insert(unique.to_string(), None);
                    return self.refuse_document(target, frame, chain, unique, "late");
                }
            }
            let context = if self.world == "isolated" {
                let mark = cdp.events().len();
                let prior = tab.contexts.clone();
                let created = cdp.call("Page.createIsolatedWorld", json!({"frameId":frame_id,"worldName":self.key}), Some(&tab.session));
                absorb(cdp, tab);
                match created {
                    Err(message) if message.starts_with("slicc: refused:") && tab.rollback(previous.as_deref(), unique) => return Ok(()),
                    Err(message) if !recovering && !early && retry(tab, frame_id, unique, &message) && tab.reattempt(previous.as_deref(), unique) => return Ok(()),
                    Err(err) => {
                        tab.attempted.insert(unique.to_string(), None);
                        return self.unverified_diag(target, frame, chain, unique, "create-world-failed", classify_cause(&err), frame_relation(cdp, target, &tab.session, frame_id, mark, &prior));
                    }
                    Ok(created) => created["executionContextId"].as_i64().and_then(|id| tab.contexts.get(&id).cloned()).ok_or("context-not-absorbed"),
                }
            } else { Ok(default.clone()) };
            tab.attempted.insert(unique.to_string(), None);
            let context = match context {
                Ok(context) => context,
                Err(_) if tab.rollback(previous.as_deref(), unique) => return Ok(()),
                Err(site) => return self.unverified(target, frame, chain, unique, site),
            };
            let context = text(&context, "uniqueId");
            if context.is_empty() { return self.unverified(target, frame, chain, unique, "isolated-no-uniqueId") }
            if self.world == "isolated" {
                let mark = cdp.events().len();
                let prior = tab.contexts.clone();
                let site = match cdp.call("Page.getFrameTree", json!({}), Some(&tab.session)) {
                    Err(err) if err.starts_with("slicc: refused:") && tab.recover(early, previous.as_deref(), unique) => return Ok(()),
                    Err(err) => {
                        return self.unverified_diag(target, frame, chain, unique, "tree-read-failed", classify_cause(&err), frame_relation(cdp, target, &tab.session, frame_id, mark, &prior));
                    }
                    Ok(tree) if !find_frame(&tree["frameTree"], frame_id).is_some_and(|current| ["id", "loaderId", "url"].iter().all(|key| current[*key] == frame[*key])) => Some("tree-mismatch"),
                    Ok(_) if chain.len() > 1 && crate::eval_frames::verify(cdp, chain).is_err() => Some("chain-check-failed"),
                    Ok(_) => None,
                };
                if let Some(site) = site { return self.unverified(target, frame, chain, unique, site) }
            }
            if early && !cdp.eval_attach_early_paused(&tab.session, unique) { return self.refuse_document(target, frame, chain, unique, "late") }
            if chain.len() > 1 && crate::eval_frames::verify(cdp, chain).is_err() { return self.refuse_document(target, frame, chain, unique, "guard") }
            let mut report = Report::for_command("eval").with_intent("eval", self.invocation.intent.as_deref());
            report.tab(target);
            report.begin(cdp);
            let (installed, dispatched) = cdp.eval_attach_attempt(|cdp| if early {
                cdp.eval_attach_early_evaluate(&tab.session, unique, json!({"expression":self.install_source(url),"uniqueContextId":context,"returnByValue":true})).and_then(evaluated)
            } else { evaluate(cdp, &tab.session, context, &self.install_source(url)) });
            let outcome = match &installed { Ok(Value::Bool(true)) => Output::ok(""), _ => Output::err("eval-attach: installation refused or script threw\n") };
            report.finish(cdp, &outcome);
            if !dispatched && installed.as_ref().is_err_and(|error| error.starts_with("slicc: refused:")) && tab.recover(early, previous.as_deref(), unique) {
                return Ok(());
            }
            if !matches!(installed, Ok(Value::Bool(true))) {
                let reason = if installed.as_ref().err().is_some_and(|message| message == "eval-attach: late\n") { "late" } else { "installation" };
                return self.refuse_document(target, frame, chain, unique, reason);
            }
            if chain.len() > 1 && crate::eval_frames::verify(cdp, chain).is_err() { return self.refuse_document(target, frame, chain, unique, "guard") }
            let record = json!({"tab":target,"frameId":frame_id,"loaderId":loader,"context":context,"chain":chain.iter().map(|document| json!({"frame":document.frame,"target":document.target})).collect::<Vec<_>>()});
            tab.installed = Some(Installed { record, context: context.to_string(), default: unique.to_string(), frame: frame_id.to_string(), loader: loader.to_string() });
            tab.attempted.insert(unique.to_string(), tab.installed.clone());
            let refusal_key = if chain.len() == 1 { target.to_string() } else { format!("{target}:{frame_id}") };
            self.refused.by_key.remove(&refusal_key);
            self.observed.insert(format!("{target}:{frame_id}"));
            self.active.insert(format!("{target}:{frame_id}"), tab.installed.as_ref().unwrap().record.clone());
            self.lease.publish(self.active.values().cloned().collect())?;
            let event = json!({"event":"document-ready","attachmentId":self.id,"tab":target,"frameId":frame_id,"loaderId":loader,"url":url,"world":self.world,"early":early});
            match self.event_fields(cdp, event, chain) {
                Ok(event) => emit(event)?,
                Err(_) => return self.refuse_document(target, frame, chain, unique, "guard"),
            }
        }
        tab.installed = tab.attempted.get(unique).cloned().flatten().filter(|installed| installed.loader == loader);
        let Some(installed) = &tab.installed else { return Ok(()) };
        let source = format!("globalThis[{}]({})", json!(self.key), json!(url.split('#').next().unwrap_or(url)));
        if chain.len() > 1 && crate::eval_frames::verify(cdp, chain).is_err() { return self.refuse_document(target, frame, chain, unique, "guard") }
        let drained = evaluate(cdp, &tab.session, &installed.context, &source);
        let values = match drained {
            Ok(value) => value,
            Err(_) => { return self.refuse_document(target, frame, chain, unique, "relay") }
        };
        if chain.len() > 1 && crate::eval_frames::verify(cdp, chain).is_err() { return self.refuse_document(target, frame, chain, unique, "guard") }
        self.observed.insert(format!("{target}:{frame_id}"));
        self.active.insert(format!("{target}:{frame_id}"), installed.record.clone());
        if let Some(messages) = values.as_array() {
            for message in messages.iter().take(256).filter_map(Value::as_str).filter(|message| message.len() <= 65536) {
                if let Ok(payload) = serde_json::from_str::<Value>(message) {
                    let event = json!({"event":"message","attachmentId":self.id,"tab":target,"frameId":installed.frame,"loaderId":installed.loader,"payload":payload});
                    match self.event_fields(cdp, event, chain) {
                Ok(event) => emit(event)?,
                Err(_) => return self.refuse_document(target, frame, chain, unique, "guard"),
            }
                }
            }
        }
        Ok(())
    }

    fn install_source(&self, url: &str) -> String {
        format!("(() => {{ const queue = []; if (location.href.split('#')[0] !== {}) return false; const stringify = JSON.stringify; const push = Array.prototype.push.call.bind(Array.prototype.push); const splice = Array.prototype.splice.call.bind(Array.prototype.splice); globalThis[{}] = expected => location.href.split('#')[0] === expected ? splice(queue, 0, 256) : []; const send = payload => {{ const value = stringify(payload); if (typeof value === 'string' && value.length <= 65536 && queue.length < 256) push(queue, value); }}; (send => {{\n{}\n}})(send); return true; }})()", json!(url.split('#').next().unwrap_or(url)), json!(self.key), self.source)
    }
}

fn evaluate(cdp: &mut Cdp, session: &str, context: &str, source: &str) -> Result<Value, String> {
    let value = cdp.call("Runtime.evaluate", json!({"expression":source,"uniqueContextId":context,"returnByValue":true}), Some(session))?;
    evaluated(value)
}

fn evaluated(value: Value) -> Result<Value, String> {
    if value.get("exceptionDetails").is_some() { return Err("eval-attach: script threw\n".into()) }
    Ok(value["result"]["value"].clone())
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}

fn retry(tab: &mut Tab, frame_id: &str, unique: &str, message: &str) -> bool {
    let failed = tab.retries.remove(unique).unwrap_or(0) + 1;
    let live = tab.contexts.values().any(|context| context["uniqueId"] == unique);
    let moving = tab.moved || tab.ended.contains(frame_id);
    if !message.starts_with("slicc: refused:") || !moving || !live || failed >= 3 { return false }
    tab.retries.insert(unique.to_string(), failed);
    true
}

fn default_context<'a>(tab: &'a Tab, frame_id: &str) -> Option<&'a Value> {
    tab.contexts.values().find(|context| context["auxData"]["isDefault"] == true && context["auxData"]["frameId"] == frame_id)
}

fn snapshot(cdp: &Cdp, tab: &mut Tab) {
    absorb(cdp, tab);
    tab.snapshot = tab.seen;
    tab.moved = false;
    tab.ended.clear();
}

fn root_moved(cdp: &Cdp, tab: &Tab, root: &str) -> bool {
    let root_or_unknown = |id: &Value| id.as_str().is_none_or(|id| id.is_empty() || id == root);
    tab.moved && cdp.events()[tab.snapshot..].iter().any(|e| e["sessionId"] == tab.session && match text(e, "method") {
        "Runtime.executionContextsCleared" => true,
        "Page.frameNavigated" => e["params"]["frame"]["parentId"].as_str().is_none_or(str::is_empty) || root_or_unknown(&e["params"]["frame"]["id"]),
        "Page.frameAttached" | "Page.frameDetached" | "Page.navigatedWithinDocument" => root_or_unknown(&e["params"]["frameId"]),
        _ => false,
    })
}

fn absorb(cdp: &Cdp, tab: &mut Tab) {
    for event in &cdp.events()[tab.seen..] {
        if event["sessionId"] != tab.session { continue }
        match text(event, "method") {
            "Page.frameNavigated" | "Page.frameAttached" | "Page.frameDetached" | "Page.navigatedWithinDocument" => tab.moved = true,
            "Runtime.executionContextCreated" => {
                let context = &event["params"]["context"];
                if let Some(id) = context["id"].as_i64() { tab.contexts.insert(id, context.clone()); }
            }
            "Runtime.executionContextsCleared" => { tab.contexts.clear(); tab.installed = None; tab.moved = true; }
            "Runtime.executionContextDestroyed" => {
                if let Some(context) = event["params"]["executionContextId"].as_i64().and_then(|id| tab.contexts.remove(&id)) {
                    tab.ended.insert(text(&context["auxData"], "frameId").to_string());
                }
            }
            _ => {}
        }
    }
    let live: BTreeSet<_> = tab.contexts.values().filter_map(|context| context["uniqueId"].as_str()).collect();
    tab.attempted.retain(|unique, _| live.contains(unique.as_str()));
    tab.retries.retain(|unique, _| live.contains(unique.as_str()));
    tab.reattempts.retain(|unique, _| live.contains(unique.as_str()));
    tab.seen = cdp.events().len();
}

fn stop_children(cdp: &mut Cdp, tab: &Tab) {
    for child in tab.children.values() {
        stop_children(cdp, child);
        cdp::detach(cdp, &child.session);
    }
}

fn prune_children(cdp: &mut Cdp, tab: &mut Tab, infos: &[Value]) {
    let removed: Vec<_> = tab.children.keys().filter(|id| !infos.iter().any(|info| info["targetId"] == id.as_str()) || cdp.is_protected_target(id)).cloned().collect();
    for id in removed {
        if let Some(child) = tab.children.remove(&id) {
            stop_children(cdp, &child);
            cdp::detach(cdp, &child.session);
        }
    }
    for child in tab.children.values_mut() { prune_children(cdp, child, infos); }
}

fn find_frame<'a>(node: &'a Value, id: &str) -> Option<&'a Value> {
    if node["frame"]["id"] == id { return node.get("frame"); }
    node["childFrames"].as_array()?.iter().find_map(|node| find_frame(node, id))
}

fn classify_cause(message: &str) -> &'static str {
    if cdp::transport_error(message) { "transport" }
    else if message.contains(" timed out") { "nested-read-timeout" }
    else if message.contains("slicc: refused:") { "guard-refused" }
    else { "other" }
}

fn frame_relation(cdp: &Cdp, target: &str, session: &str, frame_id: &str, mark: usize, contexts: &BTreeMap<i64, Value>) -> &'static str {
    let mut ours = false;
    let mut sibling = false;
    let mut gone = false;
    for event in &cdp.events()[mark..] {
        let method = text(event, "method");
        if method == "Target.targetDestroyed" && event["params"]["targetId"] == target {
            gone = true;
            continue;
        }
        if method == "Target.detachedFromTarget" && event["params"]["sessionId"].as_str() == Some(session) {
            gone = true;
            continue;
        }
        if event.get("sessionId").and_then(Value::as_str).is_some_and(|id| id != session) {
            continue;
        }
        match method {
            "Runtime.executionContextsCleared" => { ours = true; }
            "Runtime.executionContextDestroyed" => {
                let named = event["params"]["executionContextId"].as_i64()
                    .and_then(|id| contexts.get(&id))
                    .and_then(|context| context["auxData"]["frameId"].as_str());
                match named {
                    Some(id) if id == frame_id => ours = true,
                    Some(_) => sibling = true,
                    None => {}
                }
            }
            "Page.frameNavigated" => match event["params"]["frame"]["id"].as_str() {
                Some(id) if id == frame_id => ours = true,
                Some(_) => sibling = true,
                None => {}
            }
            "Page.frameAttached" | "Page.frameDetached" | "Page.navigatedWithinDocument" => match event["params"]["frameId"].as_str() {
                Some(id) if id == frame_id => ours = true,
                Some(_) => sibling = true,
                None => {}
            }
            _ => {}
        }
    }
    if gone { "absent" } else if ours { "changed" } else if sibling { "sibling" } else { "equal" }
}

#[cfg(test)]
mod refusal_tests {
    use super::Refusals;

    #[test]
    fn loader_then_blocked_keeps_the_loader() {
        let mut refused = Refusals::default();
        assert!(refused.guard("tab", Some("first")));
        assert!(!refused.guard("tab", None));
        assert!(!refused.guard("tab", Some("first")));
        assert!(refused.guard("tab", Some("second")));
    }

    #[test]
    fn blocked_then_loader_learns_the_loader() {
        let mut refused = Refusals::default();
        assert!(refused.guard("tab", None));
        assert!(!refused.guard("tab", Some("first")));
        assert!(!refused.guard("tab", None));
        assert!(refused.guard("tab", Some("blocked")));
    }

    #[test]
    fn an_intervening_open_document_separates_opaque_blocks_without_an_install() {
        let mut refused = Refusals::default();
        assert!(refused.guard("tab", None));
        refused.observe_root("tab", "ordinary", false);
        assert!(refused.guard("tab", None));
        assert!(!refused.guard("tab", Some("first")));
        refused.observe_root("tab", "first", false);
        assert!(!refused.guard("tab", Some("first")));
        refused.observe_root("tab", "other", true);
        assert!(refused.guard("tab", None));
    }

    #[test]
    fn guard_after_late_is_not_a_repeat_even_if_the_markers_match() {
        let mut refused = Refusals::default();
        assert!(refused.document("tab", "blocked"));
        assert!(refused.guard("tab", None));
        assert!(!refused.guard("tab", None));
    }
}
