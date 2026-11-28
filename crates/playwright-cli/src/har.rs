use crate::args::{Invocation, Output};
use crate::browser;
use crate::cdp::{self, Cdp};
use crate::commands::resolve_target;
use crate::har_lease::{inspect, Lease};
use crate::route::Glob;
use crate::session::{self, Session};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const NONE: &str = "har-stop: no HAR recording in progress\n";
const ALREADY: &str = "har-start: a HAR recording is already in progress\n";
const RECHECKS: usize = 4;
const MAX_BODY: usize = 8 * 1024 * 1024;
const ARCHIVE_BODY_BUDGET: usize = 64 * 1024 * 1024;

pub fn precheck(invocation: &Invocation) -> Option<String> {
    let command = invocation.command.as_deref()?;
    if !matches!(command, "har-start" | "record") { return None }
    if command == "har-start" && invocation.positionals.is_empty() { return Some("har-start requires <file>\n".into()) }
    for (name, choices) in [("content", ["omit", "embed"]), ("mode", ["full", "minimal"])] {
        if invocation.flags.get(name).is_some_and(|value| !choices.contains(&value.as_str())) {
            return Some(format!("har-start: --{name} must be {} or {}\n", choices[0], choices[1]));
        }
    }
    if let Some(pattern) = invocation.flags.get("filter").or_else(|| invocation.flags.get("url-filter")) {
        if pattern.is_empty() || pattern.contains("=>") || pattern.contains("function") || pattern.contains(';') || Glob::parse(pattern).is_err() {
            return Some("HAR filters accept only a URL glob, not arbitrary JavaScript; use --url-filter '**/api/**' (record: --filter)\n".into());
        }
    }
    if invocation.flags.get("include-credentials").is_some_and(|value| !matches!(value.as_str(), "true" | "false")) { return Some("har-start: --include-credentials must be true or false\n".into()) }
    if command == "record" {
        if let Some(url) = invocation.positionals.first() {
            if !ordinary(&cdp_client::protected::Protected::default(), url) {
                return Some("record: URL must be a verified ordinary http(s) URL\n".into());
            }
        }
    }
    None
}

struct Files {
    record: PathBuf,
    stop: PathBuf,
}

fn files(invocation: &Invocation) -> Result<Files, String> {
    let base = session::path_named(invocation.session.as_deref().filter(|name| !name.is_empty()), invocation.cwd.as_deref())
        .ok_or_else(|| "session: user config dir is not absolute\n".to_string())?;
    Ok(Files { record: base.with_extension("har.json"), stop: base.with_extension("har.stop") })
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|time| time.as_millis() as u64).unwrap_or(0)
}

fn read(path: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

#[cfg(test)]
fn atomic(path: &Path, value: &Value) -> Result<(), String> {
    session::write_private_file(path, &value.to_string())
}

fn atomic_session(path: &Path, value: &Value) -> Result<(), String> {
    session::write_private(path, &value.to_string())
}

fn live(value: &Value) -> bool {
    value["state"] == "recording" && value["beat"].as_u64().is_some_and(|beat| now_ms().saturating_sub(beat) <= 5000)
}

fn completion(files: &Files, id: &str) -> PathBuf {
    files.record.with_extension(format!("{}.done", cdp_client::hash::sha256_hex(id.as_bytes())))
}

fn completed(files: &Files, id: &str) -> Option<Value> {
    read(&completion(files, id)).filter(|value| value["recordingId"] == id && value["state"] == "stopped")
}

fn recent(files: &Files, value: &Value) -> bool {
    live(value) && completed(files, value["recordingId"].as_str().unwrap_or("")).is_none()
}

fn clear(files: &Files, id: &str) {
    let _ = fs::remove_file(completion(files, id));
    if read(&files.record).is_none_or(|value| value["recordingId"] == id) { let _ = fs::remove_file(&files.record); }
    if fs::read_to_string(&files.stop).is_ok_and(|owner| owner == id) { let _ = fs::remove_file(&files.stop); }
}

fn ended(files: &Files, owner: &str) -> Output {
    if let Some(value) = completed(files, owner) {
        clear(files, owner);
        return Output::ok(format!("{value}\n"));
    }
    clear(files, owner);
    let _ = fs::remove_dir_all(files.record.with_extension("lock"));
    Output::err(NONE)
}

pub fn stop(invocation: &Invocation) -> Output {
    let files = match files(invocation) { Ok(files) => files, Err(message) => return Output::err(message) };
    let Some(found) = read(&files.record) else { return Output::err(NONE) };
    if invocation.positionals.first().is_some_and(|id| found["recordingId"].as_str() != Some(id)) {
        return Output::err("stop-recording: recordingId does not belong to this session\n");
    }
    let owner = found["recordingId"].as_str().unwrap_or("");
    if let Some(stopped) = completed(&files, owner).or_else(|| (found["state"] == "stopped").then(|| found.clone())) {
        clear(&files, owner);
        return Output::ok(format!("{stopped}\n"));
    }
    if !live(&found) {
        let checked = inspect(&files.record);
        if !checked.alive {
            #[cfg(windows)]
            drop(checked);
            clear(&files, owner);
            let _ = fs::remove_dir_all(files.record.with_extension("lock"));
            return Output::err(NONE);
        }
    }
    if let Err(message) = session::write_private(&files.stop, owner) { return Output::err(message) }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        std::thread::sleep(Duration::from_millis(50));
        if let Some(value) = completed(&files, owner).or_else(|| read(&files.record).filter(|value| value["recordingId"] == owner && value["state"] == "stopped")) {
            clear(&files, owner);
            return Output::ok(format!("{value}\n"));
        }
        let checked = inspect(&files.record);
        if !checked.alive {
            #[cfg(windows)]
            drop(checked);
            return ended(&files, owner);
        }
        if Instant::now() >= deadline { return Output::err("har-stop: the HAR holder did not answer\n") }
    }
}

pub fn hold(cdp: &mut Cdp, state: &mut Session, invocation: &Invocation, endpoint: &str) -> Output {
    let files = match files(invocation) { Ok(files) => files, Err(message) => return Output::err(message) };
    if read(&files.record).is_some_and(|value| recent(&files, &value)) { return Output::err(ALREADY) }
    let alias = invocation.command.as_deref() == Some("record");
    let target = if alias {
        browser::create_target(cdp, state, "about:blank", true).map(|opened| opened.id)
    } else {
        browser::list_pages(cdp).and_then(|pages| resolve_target(cdp, invocation, state, &pages, false))
    };
    let target = match target { Ok(target) => target, Err(message) => return Output::err(message) };
    let session = match attach(cdp, state, &target) { Ok(session) => session, Err(message) => return Output::err(message) };
    let id = format!("rec-{}-{}", now_ms(), &cdp_client::hash::sha256_hex(format!("{target}:{session}:{:?}", SystemTime::now()).as_bytes())[..12]);
    let path = if alias {
        match session::recording_har(&id) {
            Some(path) => path,
            None => {
                cdp.set_decider(&session, None);
                cdp::detach(cdp, &session);
                let _ = browser::close_target(cdp, &target);
                state.owned.retain(|owned| owned != &target);
                state.created_blanks.remove(&target);
                return Output::err("session: user config dir is not absolute\n");
            }
        }
    } else {
        let path = PathBuf::from(&invocation.positionals[0]);
        if path.is_absolute() { path } else { invocation.cwd.clone().or_else(|| std::env::current_dir().ok()).unwrap_or_default().join(path) }
    };
    drop(cdp.har_take_events());
    let mut holder = Holder {
        files, id, target: target.clone(), session: Some(session), path, main_frame: String::new(), paused: true, generation: 0,
        body_budget: Rc::new(Cell::new(ARCHIVE_BODY_BUDGET)), entries: Vec::new(), walls: Vec::new(), pending: BTreeMap::new(), prior_extra:BTreeMap::new(), redirects: BTreeMap::new(), failed: BTreeMap::new(), held: Vec::new(), denied: BTreeSet::new(),
        embed: invocation.flags.get("content").is_some_and(|value| value == "embed"),
        minimal: invocation.flags.get("mode").is_some_and(|value| value == "minimal"),
        credentials: invocation.flags.get("include-credentials").is_some_and(|value| value == "true"),
        filter: invocation.flags.get("filter").or_else(|| invocation.flags.get("url-filter")).and_then(|pattern| Glob::parse(pattern).ok()),
    };
    holder.paused = holder.verify(cdp).is_none();
    let _lease = match Lease::claim(&holder.files.record, read(&holder.files.record).is_some_and(|value| recent(&holder.files, &value))) {
        Ok(lease) => lease,
        Err(message) => {
            cdp.set_decider(holder.session.as_deref().unwrap(), None);
            cdp::detach(cdp, holder.session.as_deref().unwrap());
            if alias {
                let _ = browser::close_target(cdp, &target);
                state.owned.retain(|owned| owned != &target);
                state.created_blanks.remove(&target);
            }
            return Output::err(message);
        }
    };
    let result = holder.run(cdp, state, endpoint, if alias { invocation.positionals.first().map(String::as_str) } else { None });
    if let Some(session) = &holder.session {
        cdp.har_stop(session);
        cdp.set_decider(session, None);
        cdp::detach(cdp, session);
    }
    let mut latest = session::load_in(state.session_name.as_deref(), state.cwd.as_deref());
    latest.endpoint = state.endpoint.clone();
    latest.provenance = state.provenance.clone();
    latest.current = Some(target.clone());
    if alias {
        session::note_owned(&mut latest, &target);
        if let Some(proof) = state.created_blanks.get(&target) { latest.created_blanks.insert(target, proof.clone()); }
    }
    *state = latest;
    match result { Ok(()) => Output::ok(""), Err(message) => Output::err(message) }
}

fn attach(cdp: &mut Cdp, state: &Session, target: &str) -> Result<String, String> {
    let session = cdp::attach(cdp, target)?;
    if let Some(proof) = state.created_blanks.get(target) { cdp.restore_created_blank(target, proof); }
    cdp.har_begin(&session);
    for method in ["Page.enable", "Network.enable"] {
        if let Err(message) = cdp.call(method, json!({}), Some(&session)) { cdp::detach(cdp, &session); return Err(message) }
    }
    if let Err(message) = cdp.call("Fetch.enable", json!({"patterns":[{"urlPattern":"*","requestStage":"Response"}]}), Some(&session)) {
        cdp.set_decider(&session, None);
        cdp::detach(cdp, &session);
        return Err(message);
    }
    if let Err(message) = cdp.har_auto_attach(&session) {
        cdp.set_decider(&session, None);
        cdp::detach(cdp, &session);
        return Err(message);
    }
    Ok(session)
}

type RequestKey = (String, String);

struct Pending {
    metadata_only: bool,
    early_bodies: Bodies,
    inline: Bodies,
    request: Value,
    response: Option<Value>,
    redirect_extra: Option<Value>,
    expects_extra: bool,
    request_extra: bool,
    response_extra: bool,
    finished: bool,
    redirected: bool,
    epoch: u64,
    ordinary_document: bool,
    recovering_document: bool,
    document_url: String,
    timestamp: f64,
    wall: f64,
    end: f64,
    size: Option<f64>,
    loader: String,
    session: String,
    worker: bool,
}

struct Holder {
    files: Files,
    id: String,
    target: String,
    session: Option<String>,
    path: PathBuf,
    main_frame: String,
    paused: bool,
    generation: u64,
    body_budget: Rc<Cell<usize>>,
    entries: Vec<Value>,
    walls: Vec<Option<u64>>,
    pending: BTreeMap<RequestKey, Pending>,
    prior_extra: BTreeMap<RequestKey, u32>,
    redirects: BTreeMap<RequestKey, Vec<Pending>>,
    failed: BTreeMap<RequestKey, Pending>,
    held: Vec<(String, Pending, bool)>,
    denied: BTreeSet<RequestKey>,
    embed: bool,
    minimal: bool,
    credentials: bool,
    filter: Option<Glob>,
}

impl Holder {
    fn status(&self, event: &str) -> Value {
        json!({"event":event,"recordingId":self.id,"tab":self.target,"path":self.path,"entries":self.entries.len()})
    }

    fn checkpoint(&mut self, cdp: &Cdp) -> Result<(), String> {
        self.annotate();
        session::write_har(&self.path, !self.entries.is_empty(), |file, private| {
            if confirm_archive_mode(&mut self.embed, &mut self.entries, private) {
                eprintln!("har-start: output permissions could not be confirmed; recording metadata only");
            }
            let mut out = io::BufWriter::new(file);
            let result = (|| -> io::Result<()> {
                out.write_all(b"{\"log\":{\"version\":\"1.2\",\"creator\":")?;
                serde_json::to_writer(&mut out, &json!({"name":"SLICC playwright-cli","version":env!("PLAYWRIGHT_CLI_VERSION")}))?;
                out.write_all(b",\"entries\":[")?;
                let mut comma = false;
                for entry in &self.entries {
                    if !ordinary(cdp.har_guard(), text(&entry["request"], "url")) || !ordinary(cdp.har_guard(), text(&entry["response"], "_url")) { continue }
                    if comma { out.write_all(b",")?; }
                    serde_json::to_writer(&mut out, entry)?;
                    comma = true;
                }
                out.write_all(b"]}}")?;
                out.flush()
            })();
            result.map_err(|err| format!("har: {err}\n"))
        })
    }

    fn annotate(&mut self) {
        if self.walls.iter().all(Option::is_none) { return }
        let ledger = crate::intent::entries();
        for (entry, wall) in self.entries.iter_mut().zip(self.walls.iter_mut()) {
            let Some(at) = *wall else { continue };
            if let Some(found) = crate::intent::attribute(&ledger, &self.target, at) {
                entry["comment"] = json!(found.intent);
                *wall = None;
            }
        }
    }

    fn beat(&self) -> Result<(), String> {
        atomic_session(&self.files.record, &json!({"state":"recording","recordingId":self.id,"beat":now_ms(),"path":self.path,"tab":self.target}))
    }

    fn run(&mut self, cdp: &mut Cdp, state: &Session, endpoint: &str, url: Option<&str>) -> Result<(), String> {
        self.beat()?;
        if let Err(message) = self.checkpoint(cdp) { clear(&self.files, &self.id); return Err(message) }
        let mut input = crate::holder_input::input()?;
        emit(self.status("ready"))?;
        if self.paused { emit(self.status("paused"))?; }
        let watched = (|| {
            if let Some(url) = url {
                cdp.call("Page.navigate", json!({"url":url}), self.session.as_deref())?;
            }
            self.watch(cdp, state, endpoint, &mut input)
        })();
        let reason = watched.as_deref().unwrap_or("error");
        let saved = self.checkpoint(cdp);
        let mut stopped = self.status("stopped");
        stopped["reason"] = json!(reason);
        stopped["state"] = json!("stopped");
        let stored = if reason == "stdin" { clear(&self.files, &self.id); Ok(()) } else { atomic_session(&completion(&self.files, &self.id), &stopped) };
        let _ = fs::remove_file(&self.files.stop);
        let emitted = emit(stopped);
        watched.and(saved).and(stored).and(emitted).map(|_| ())
    }

    fn verify(&mut self, cdp: &mut Cdp) -> Option<String> {
        let session = self.session.as_deref()?;
        if cdp.content_blocked(session) || cdp.is_protected_target(&self.target) { return None }
        let tree = cdp.call("Page.getFrameTree", json!({}), Some(session)).ok()?;
        let frame = tree.pointer("/frameTree/frame")?;
        self.main_frame = text(frame, "id").to_string();
        let known = ordinary(cdp.har_guard(), text(frame, "url")) && ordinary(cdp.har_guard(), text(frame, "securityOrigin"))
            && !text(frame, "id").is_empty() && !text(frame, "loaderId").is_empty() && text(frame, "unreachableUrl").is_empty();
        if known { self.generation += 1; }
        known.then(|| text(frame, "loaderId").to_string())
    }

    fn recheck(&mut self, cdp: &mut Cdp) -> Result<bool, String> {
        for _ in 0..RECHECKS {
            let started = self.generation;
            if let Some(loader) = self.verify(cdp) {
                if self.paused { self.paused = false; emit(self.status("resumed"))?; }
                self.release(cdp, &loader, false)?;
                return Ok(false);
            }
            if self.absorb(cdp)? { return Ok(true) }
            if self.generation == started { break }
        }
        let protected = self.session.as_deref().is_some_and(|session| cdp.content_blocked(session))
            || cdp.is_protected_target(&self.target);
        if protected {
            self.pending.retain(|_, pending| pending.recovering_document);
            self.failed.retain(|_, pending| pending.recovering_document);
            self.held.clear();
        }
        self.checkpoint(cdp)?;
        self.pause()?;
        Ok(false)
    }

    fn watch(&mut self, cdp: &mut Cdp, state: &Session, endpoint: &str, input: &mut crate::holder_input::Input) -> Result<String, String> {
        let mut beat = Instant::now();
        let mut retry = Instant::now();
        loop {
            if self.absorb(cdp)? { return Ok("closed".into()) }
            if let Err(mpsc::TryRecvError::Disconnected) = input() { return self.finish_capture(cdp, "stdin") }
            if fs::read_to_string(&self.files.stop).is_ok_and(|id| id == self.id) { return self.finish_capture(cdp, "stop") }
            if beat.elapsed() >= Duration::from_secs(1) { self.beat()?; beat = Instant::now(); }
            if self.session.as_deref().is_some_and(|session| cdp.content_blocked(session) || cdp.is_protected_target(&self.target)) {
                if self.absorb(cdp)? { return Ok("closed".into()) }
                if let Some(session) = self.session.take() {
                    cdp.har_stop(&session);
                    cdp.set_decider(&session, None);
                    cdp::detach(cdp, &session);
                }
                self.pending.clear();
                self.failed.clear();
                self.held.clear();
                self.checkpoint(cdp)?;
                emit(self.status("checkpoint"))?;
                self.pause()?;
            }
            if Instant::now() >= retry {
                if self.session.is_none() { self.reattach(cdp, state, endpoint)?; }
                if self.recheck(cdp)? { return Ok("closed".into()) }
                retry = Instant::now() + Duration::from_millis(250);
            }
            for notice in cdp.take_notices() { eprint!("{notice}"); }
            cdp.pump(Instant::now() + Duration::from_millis(50))?;
        }
    }

    fn finish_capture(&mut self, cdp: &mut Cdp, reason: &str) -> Result<String, String> {
        drain(cdp);
        while !cdp.events().is_empty() {
            if self.absorb(cdp)? { return Ok("closed".into()) }
        }
        cdp.har_connected()?;
        if let Some(session) = self.session.as_deref() {
            cdp.har_stop(session);
        }
        cdp.har_connected()?;
        Ok(reason.into())
    }

    fn reattach(&mut self, cdp: &mut Cdp, state: &Session, endpoint: &str) -> Result<(), String> {
        let fresh = Cdp::connect(endpoint)?;
        let previous = Rc::new(RefCell::new(Some(std::mem::replace(cdp, fresh))));
        let pumped = Rc::clone(&previous);
        cdp.set_waiter(Some(Box::new(move |_: &Cdp| {
            if let Some(previous) = pumped.borrow_mut().as_mut() { drain(previous); }
        })));
        let attached = browser::list_pages(cdp).map(|pages| {
            if !pages.iter().any(|page| page.target_id == self.target && ordinary(cdp.har_guard(), &page.url)) { return None }
            attach(cdp, state, &self.target).ok()
        });
        cdp.set_waiter(None);
        let previous = previous.borrow_mut().take();
        match attached {
            Ok(Some(session)) => {
                self.session = Some(session);
                drop(cdp.har_take_events());
                Ok(())
            }
            attached => {
                if let Some(previous) = previous { *cdp = previous; }
                attached.map(|_| ())
            }
        }
    }

    fn pause(&mut self) -> Result<(), String> {
        if !self.paused { self.paused = true; emit(self.status("paused"))?; }
        Ok(())
    }

    fn owns(&self, cdp: &Cdp, session: Option<&str>) -> bool {
        session.is_some_and(|session| cdp.har_recording_session(session) && (self.session.as_deref() == Some(session) || cdp.har_owns(session)))
    }

    fn absorb(&mut self, cdp: &mut Cdp) -> Result<bool, String> {
        if self.session.as_deref().is_some_and(|s| !cdp.har_recording_session(s)) {
            self.pending.clear(); self.failed.clear(); self.held.clear();
            return Ok(true);
        }
        for event in cdp.har_take_events() {
            if event["method"] == "Target.targetDestroyed" && event["params"]["targetId"] == self.target {
                return Ok(true);
            }
            let session = event["sessionId"].as_str();
            if !self.owns(cdp, session) { continue }
            let worker = session.is_some_and(|session| cdp.har_owns(session));
            let params = &event["params"];
            let id = text(params, "requestId");
            let key = (session.unwrap_or("").to_owned(), id.to_owned());
            let method = text(&event, "method");
            if method != "Network.requestWillBeSent" && self.denied.contains(&key) { continue }
            if method == "Network.requestWillBeSent" && params.get("redirectResponse").is_some() && !self.pending.contains_key(&key) { self.failed.remove(&key); }
            if cdp.har_private_request(&key.0, id) || (method.starts_with("Network.") || method == "Fetch.requestPaused") && har_headers_private(cdp.har_guard(), params) {
                let blocked = if method == "Fetch.requestPaused" { (key.0.clone(), text(params,"networkId").to_owned()) } else { key.clone() };
                self.pending.remove(&blocked); self.failed.remove(&blocked); self.redirects.remove(&blocked); self.denied.insert(blocked);
                continue;
            }
            match method {
                "Page.frameNavigated" if !worker && params["frame"].get("parentId").is_none() => {
                    self.generation += 1;
                    self.checkpoint(cdp)?;
                    emit(self.status("checkpoint"))?;
                    if let Some(loader) = self.verify(cdp) {
                        if self.paused { self.paused = false; emit(self.status("resumed"))?; }
                        self.release(cdp, &loader, true)?;
                    } else {
                        let protected = cdp.is_protected_target(&self.target)
                            || self.session.as_deref().is_some_and(|session| cdp.content_blocked(session))
                            || !ordinary(cdp.har_guard(), text(&params["frame"], "url"));
                        if protected {
                            self.pending.clear();
                            self.failed.clear();
                            self.held.clear();
                        }
                        self.pause()?;
                    }
                }
                "Network.requestWillBeSent" => {
                    if let Some(response) = params.get("redirectResponse") {
                        if ordinary(cdp.har_guard(), text(response, "url")) {
                            if let Some(pending) = self.pending.get_mut(&key) {
                                pending.response = Some(response.clone()); pending.end = number(params, "timestamp");
                                pending.expects_extra |= params["redirectHasExtraInfo"] == true;
                            }
                            let expected = self.pending.get(&key).is_some_and(|p| p.expects_extra);
                            self.finish(cdp, &key, false)?;
                            if expected { *self.prior_extra.entry(key.clone()).or_default() += 1; }
                            if let Some(mut previous) = self.pending.remove(&key) {
                                previous.inline = Bodies::default(); previous.early_bodies = Bodies::default();
                                self.redirects.entry(key.clone()).or_default().push(previous);
                            }
                        } else { self.pending.remove(&key); self.denied.insert(key.clone()); }
                    }
                    let request = &params["request"];
                    if !ordinary(cdp.har_guard(), text(request, "url")) { self.pending.remove(&key); self.denied.insert(key.clone()); continue }
                    if self.denied.contains(&key) { continue }
                    if !worker && (self.main_frame.is_empty() || text(params, "frameId") != self.main_frame) { continue }
                    if ["origin", "referer"].iter().any(|name| header(&request["headers"], name).is_some_and(|url| cdp.har_guard().url(url))) { self.denied.insert(key); continue }
                    let resource = text(params, "type");
                    let recovering_document = !worker && self.paused && resource == "Document" && !self.main_frame.is_empty() && text(params, "frameId") == self.main_frame;
                    if self.paused && !recovering_document && !worker { continue }
                    if worker && self.paused { continue }
                    let document_url = if worker {
                        cdp.har_worker_url(session.unwrap_or("")).unwrap_or(text(params, "documentURL"))
                    } else {
                        text(params, "documentURL")
                    };
                    let loader = text(params, "loaderId");
                    if resource == "Document" && loader.is_empty() { continue }
                    if !document_context(cdp.har_guard(), document_url, loader) { continue }
                    if self.filter.as_ref().is_some_and(|filter| !filter.matches(text(request, "url"))) { continue }
                    let supplied = request["postData"].is_string() || request["postDataEntries"].is_array();
                    let inline = if supplied && self.embed && !self.paused && bounded_headers(&request["headers"]) {
                        let bytes = inline_post_data(cdp.har_guard(), request, self.body_budget.get().min(MAX_BODY));
                        Bodies::new(bytes, None).reserve(&self.body_budget)
                    } else { Bodies::default() };
                    self.pending.insert(key.clone(), Pending {
                        inline, metadata_only:false,
                        request: json!({"url":request["url"], "method":request["method"], "headers":request["headers"], "hasPostData":!supplied && request["hasPostData"] == true}),
                        early_bodies: Bodies::default(),
                        response: None,
                        redirect_extra: None, expects_extra:false, request_extra:false, response_extra:false, finished:false,
                        redirected:params.get("redirectResponse").is_some(), epoch:cdp.har_epoch(),
                        ordinary_document: !self.paused || worker,
                        recovering_document,
                        document_url: document_url.to_string(),
                        timestamp: number(params, "timestamp"),
                        wall: number(params, "wallTime"),
                        end: number(params, "timestamp"),
                        size: None,
                        loader: loader.to_string(),
                        session: session.unwrap_or("").to_string(),
                        worker,
                    });
                }
                "Network.responseReceived" => {
                    let response = &params["response"];
                    if !ordinary(cdp.har_guard(), text(response, "url")) || ["origin", "referer"].iter().any(|name| header(&response["headers"], name).is_some_and(|url| cdp.har_guard().url(url))) { self.pending.remove(&key); self.denied.insert(key.clone()); continue }
                    if let Some(pending) = self.pending.get_mut(&key) {
                        pending.expects_extra |= params["hasExtraInfo"] == true;
                        if pending.redirected && pending.expects_extra {
                            pending.metadata_only = true;
                            pending.inline = Bodies::default();
                            pending.early_bodies = Bodies::default();
                        }
                        pending.response = Some(response.clone());
                        pending.end = number(params, "timestamp");
                    }
                }
                "Network.requestWillBeSentExtraInfo" => {
                    if self.redirect_extra(cdp, &key, None)? { continue }
                    if let Some(p) = self.pending.get_mut(&key) {
                        p.request_extra = true;
                        if p.finished { self.finish(cdp, &key, true)?; }
                    }
                }
                "Network.responseReceivedExtraInfo" => {
                    if self.redirect_extra(cdp, &key, params["statusCode"].as_u64())? { continue }
                    let redirect = params["statusCode"].as_u64().is_some_and(|status| matches!(status, 301 | 302 | 303 | 307 | 308));
                    if let Some(p) = self.pending.get_mut(&key) {
                        if (!p.redirected && p.response.is_none()) || p.response.as_ref().is_some_and(|r| r["status"] == params["statusCode"] || r["status"] == 200 && params["statusCode"] == 304) { p.response_extra = true; }
                        if p.finished { self.finish(cdp, &key, true)?; continue }
                    }
                    if redirect {
                        if let Some(mut pending) = self.failed.remove(&key).filter(|p| !p.redirected) {
                            pending.metadata_only = true;
                            pending.response = Some(json!({"url":pending.request["url"],"status":params["statusCode"],"headers":params["headers"]}));
                            self.pending.insert(key.clone(), pending);
                            self.finish(cdp, &key, false)?;
                            continue;
                        }
                    }
                    if redirect {
                        if let Some(pending) = self.pending.get_mut(&key).filter(|p| !p.redirected && p.response.is_none()) {
                            pending.redirect_extra = Some(json!({"url":pending.request["url"],"status":params["statusCode"],"headers":params["headers"]}));
                        }
                    }
                }
                "Fetch.requestPaused" if params["responseStatusCode"].as_u64().is_some_and(|status| matches!(status, 301 | 302 | 303 | 307 | 308)) => {
                    let network = (key.0.clone(), text(params, "networkId").to_owned());
                    if !self.pending.contains_key(&network) {
                        if let Some(pending) = self.failed.remove(&network) { self.pending.insert(network.clone(), pending); }
                    }
                    let Some(pending) = self.pending.get_mut(&network) else { continue };
                    let mut headers = serde_json::Map::new();
                    for header in params["responseHeaders"].as_array().into_iter().flatten() { headers.insert(text(header, "name").to_string(), header["value"].clone()); }
                    pending.response = Some(json!({"url":pending.request["url"],"status":params["responseStatusCode"],"statusText":params["responseStatusText"],"headers":headers}));
                    pending.inline = Bodies::default();
                    pending.early_bodies = Bodies::default();
                    pending.request["hasPostData"] = json!(false);
                    self.finish(cdp, &network, false)?;
                }
                "Network.loadingFinished" => {
                    if let Some(pending) = self.pending.get_mut(&key) {
                        pending.end = number(params, "timestamp");
                        pending.finished = true;
                        pending.size = params["encodedDataLength"].as_f64().filter(|size| size.is_finite());
                    }
                    self.finish(cdp, &key, true)?;
                }
                "Network.loadingFailed" => {
                    if let Some(pending) = self.pending.get_mut(&key) {
                        pending.metadata_only = true;
                        pending.inline = Bodies::default(); pending.early_bodies = Bodies::default(); pending.request["hasPostData"] = json!(false);
                        if pending.response.is_none() { pending.response = pending.redirect_extra.take(); }
                    }
                    if self.pending.get(&key).and_then(|pending| pending.response.as_ref()).is_some_and(|response| response["status"].as_u64().is_some_and(|status| matches!(status, 301 | 302 | 303 | 307 | 308))) {
                        self.finish(cdp, &key, false)?;
                    } else if let Some(mut pending) = self.pending.remove(&key) {
                        pending.end = number(params, "timestamp");
                        pending.inline = Bodies::default();
                        pending.early_bodies = Bodies::default();
                        self.failed.insert(key.clone(), pending);
                    }
                }
                _ => {}
            }
        }
        self.resume_responses(cdp)?;
        cdp.har_connected()?;
        Ok(false)
    }

    fn redirect_extra(&mut self, cdp: &mut Cdp, key: &RequestKey, status: Option<u64>) -> Result<bool, String> {
        let Some(queue) = self.redirects.get_mut(key) else { return Ok(false) };
        let Some(i) = queue.iter().position(|p| match status {
            Some(s) => !p.response_extra && p.response.as_ref().is_some_and(|r| r["status"].as_u64() == Some(s)),
            None => !p.request_extra,
        }) else { return Ok(false) };
        if status.is_some() { queue[i].response_extra = true; } else { queue[i].request_extra = true; }
        if queue[i].response_extra && queue[i].request_extra {
            let hop = queue.remove(i);
            if queue.is_empty() { self.redirects.remove(key); }
            self.admit(cdp, &key.1, hop, false)?;
        }
        Ok(true)
    }

    fn resume_responses(&mut self, cdp: &mut Cdp) -> Result<(), String> {
        let Some(session) = self.session.clone().filter(|session| !cdp.content_blocked(session)) else { return Ok(()) };
        while !cdp.content_blocked(&session) {
            let Some(paused) = cdp.next_paused(Some(&session), Duration::ZERO)? else { break };
            if let Some(id) = paused.network_id.as_deref() {
                let key = (session.clone(), id.to_owned());
                let candidate = self.embed && self.body_budget.get() > 0 && !self.paused && !cdp.har_private_request(&session, id)
                    && paused.status.is_some_and(|status| (200..300).contains(&status) && !matches!(status, 204 | 205))
                    && paused.method != "HEAD" && paused.resource_type != "Document"
                    && paused.response_header("content-length").and_then(|s| s.parse::<usize>().ok()).is_some_and(|len| len <= MAX_BODY)
                    && !streaming(paused.response_header("content-type").unwrap_or(""))
                    && self.pending.get(&key).is_some_and(|p| !p.metadata_only && p.epoch == cdp.har_epoch() && p.ordinary_document && p.request["url"] == paused.url);
                if candidate && self.verify(cdp).is_some_and(|loader| self.pending[&key].loader == loader) && cdp.ordinary_response_body(&session, id) {
                    let mut early = reserved_response(cdp, &self.body_budget, "Fetch.getResponseBody", &session, &paused.request_id, paused.response_header("content-type").unwrap_or(""));
                    if cdp.ordinary_response_body(&session, id) {
                        early.merge(reserved_post(cdp, &self.body_budget, &self.pending[&key].request, &session, id, true));
                        if self.verify(cdp).is_some_and(|loader| self.pending[&key].loader == loader) && cdp.ordinary_response_body(&session, id) {
                            let pending = self.pending.get_mut(&key).unwrap();
                            pending.early_bodies = Bodies::default();
                            if !cdp.har_private_request(&session,id) && cdp.har_epoch() == pending.epoch {
                                pending.early_bodies = early;
                            }
                        }
                    }
                }
            }
            let decision = if paused.status.is_some() { cdp_client::fetch::Decision::ContinueResponse(Default::default()) } else { Default::default() };
            if let Err(err) = cdp_client::fetch::decide(cdp, &paused, &decision) {
                if cdp.content_blocked(&session) || cdp.is_protected_target(&self.target) { break }
                if cdp_client::fetch::continue_request(cdp, &paused, Default::default()).is_err() { return Err(err) }
            }
        }
        Ok(())
    }

    fn release(&mut self, cdp: &mut Cdp, loader: &str, committed: bool) -> Result<(), String> {
        let (ready, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.held).into_iter().partition(|(_, pending, _)| pending.loader == loader);
        if !committed { self.held = rest; }
        for (id, pending, body) in ready { self.admit(cdp, &id, pending, body)?; }
        Ok(())
    }

    fn finish(&mut self, cdp: &mut Cdp, key: &RequestKey, body: bool) -> Result<(), String> {
        if self.pending.get(key).is_some_and(|p| p.expects_extra && !(p.request_extra && p.response_extra)) {
            let (requests,responses) = cdp.har_extra_counts(&key.0,&key.1);
            let prior = self.prior_extra.get(key).copied().unwrap_or(0);
            if requests.min(responses) <= prior { return Ok(()) }
        }
        let Some(pending) = self.pending.remove(key) else { return Ok(()) };
        self.admit(cdp, &key.1, pending, body)
    }

    fn admit(&mut self, cdp: &mut Cdp, id: &str, mut pending: Pending, body: bool) -> Result<(), String> {
        if cdp.har_private_request(&pending.session,id) { return Ok(()) }
        let Some(response) = &pending.response else { return Ok(()) };
        if !document_context(cdp.har_guard(), &pending.document_url, &pending.loader)
            || !ordinary(cdp.har_guard(), text(&pending.request, "url"))
            || !ordinary(cdp.har_guard(), text(response, "url"))
        {
            return Ok(());
        }
        if !body && !response["status"].as_u64().is_some_and(|status| matches!(status, 301 | 302 | 303 | 307 | 308)) { return Ok(()) }
        let current = self.verify(cdp);
        let verified = current.as_ref().is_some_and(|loader| pending.worker || loader == &pending.loader);
        if !pending.ordinary_document && !(pending.recovering_document && verified && !self.paused) {
            if pending.recovering_document { self.held.push((id.to_string(), pending, body)); }
            return Ok(())
        }
        let redirect = response["status"].as_u64().is_some_and(|status| matches!(status, 301 | 302 | 303 | 307 | 308));
        if self.paused && !pending.ordinary_document && !redirect { return Ok(()) }
        let session = pending.session.as_str();
        let allowed = |cdp: &Cdp| self.embed && !pending.metadata_only && verified && !self.paused && self.owns(cdp, Some(session)) && cdp.ordinary_response_body(session, id);
        let mut bodies = Bodies::default();
        if !pending.metadata_only && current.is_some() && body && !redirect && self.embed && !self.paused && self.owns(cdp, Some(session)) && cdp.ordinary_response_body(session, id) {
            bodies = std::mem::take(&mut pending.early_bodies);
        }
        if !pending.metadata_only && pending.ordinary_document && ((bodies.response.is_some() && current.is_some()) || verified) && self.embed && !self.paused && cdp.ordinary_response_body(session, id) {
            bodies.merge(std::mem::take(&mut pending.inline));
        }
        if self.body_budget.get() > 0 && allowed(cdp) {
            let mut late = Bodies::default();
            if pending.ordinary_document && bodies.request.is_none() {
                late.merge(reserved_post(cdp, &self.body_budget, &pending.request, session, id, body && !redirect));
            }
            let mime = response["mimeType"].as_str().filter(|s| !s.is_empty()).or_else(|| header(&response["headers"], "content-type")).unwrap_or("");
            if bodies.response.is_none() && body && !redirect && bounded_headers(&response["headers"]) && !streaming(mime) && allowed(cdp) {
                late.merge(reserved_response(cdp, &self.body_budget, "Network.getResponseBody", session, id, mime));
            }
            if allowed(cdp) && self.verify(cdp).is_some_and(|loader| pending.worker || loader == pending.loader) && cdp.ordinary_response_body(session, id) {
                bodies.merge(late);
            } else { bodies = Bodies::default(); }
        }
        let credential_hop = header(&response["headers"], "location").is_some_and(|location| {
            url::Url::parse(text(response, "url")).and_then(|base| base.join(location)).is_ok_and(|url| cdp.har_guard().credential_url(url.as_str()))
        });
        if credential_hop { bodies = Bodies::default(); }
        cdp.har_connected()?;
        if cdp.har_private_request(session,id) { return Ok(()) }
        if redirect && pending.expects_extra && !(pending.request_extra && pending.response_extra) { bodies = Bodies::default(); }
        if cdp.har_epoch() != pending.epoch { bodies = Bodies::default(); }
        bodies.commit();
        self.entries.push(entry(cdp, &pending, bodies, self.credentials && !credential_hop && !pending.metadata_only, self.minimal));
        self.walls.push((pending.wall > 0.0).then_some((pending.wall * 1000.0) as u64));
        Ok(())
    }
}

fn confirm_archive_mode(embed: &mut bool, entries: &mut [Value], private: bool) -> bool {
    if private || !*embed { return false }
    *embed = false;
    for entry in entries {
        entry["request"].as_object_mut().unwrap().remove("postData");
        let content = entry["response"]["content"].as_object_mut().unwrap();
        content.remove("text");
        content.remove("encoding");
    }
    true
}

fn drain(cdp: &mut Cdp) {
    for _ in 0..64 {
        if !matches!(cdp.pump(Instant::now() + Duration::from_millis(1)), Ok(true)) { break }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_uploads_are_checked_before_retention_without_a_length_header() {
        let guard = cdp_client::protected::Protected::default();
        assert!(inline_post_data(&guard, &json!({"postData":"12345"}), 4).is_none());
        assert!(inline_post_data(&guard, &json!({"postDataEntries":[{"bytes":"QUJD"},{"bytes":"REVGRw=="}]}), 4).is_none());
        assert_eq!(inline_post_data(&guard, &json!({"postData":"1234"}), 4).unwrap(), b"1234");
    }

    #[test]
    fn body_lookup_preclaims_budget_and_only_keeps_typed_reply_fields() {
        let budget = Rc::new(Cell::new(11));
        let body = reserve_read(&budget, 9, |limit| {
            assert_eq!((limit,budget.get()), (9,2));
            assert!(bounded_response(json!({"body":"x", "base64Encoded":"false"})).is_none());
            assert!(bounded_response(json!({"body":"x"})).is_none());
            let clean = bounded_response(json!({"body":"x","base64Encoded":false,"extra":"ignored"}));
            assert_eq!(clean,Some(json!({"body":"x","base64Encoded":false})));
            Bodies::new(None,clean)
        });
        assert_eq!(budget.get(),10);
        drop(body);
        assert_eq!(budget.get(),11);
    }

    #[test]
    fn unfinished_uploads_and_discarded_early_responses_release_their_budget() {
        let budget = Rc::new(Cell::new(128));
        let mut pending = Vec::new();
        for _ in 0..32 {
            pending.push(Bodies::new(Some(vec![0;16]), Some(json!({"body":"reserved"}))).reserve(&budget));
        }
        assert_eq!(pending.iter().filter(|p| p.request.is_some()).count(), 5);
        assert_eq!(budget.get(), 0);
        pending.clear();
        assert_eq!(budget.get(), 128);
        let mut next = Bodies::new(Some(vec![1;128]), None).reserve(&budget);
        assert!(next.request.is_some());
        next.commit();
        drop(next);
        assert_eq!(budget.get(), 0);
    }

    #[test]
    fn archive_budget_keeps_earlier_bodies_and_serializes_later_entries_as_metadata() {
        struct Unused;
        impl cdp_client::cdp::Transport for Unused {
            fn send_text(&mut self, _: &str) -> Result<(), String> { unreachable!() }
            fn recv_text(&mut self, _: Instant) -> Result<Option<String>, String> { unreachable!() }
        }
        let cdp = Cdp::from_transport(Box::new(Unused));
        let pending = Pending {
            request: json!({"url":"https://example.test/api","method":"POST"}), response: Some(json!({"url":"https://example.test/api","status":200})),
            metadata_only:false, early_bodies: Default::default(), inline:Default::default(), redirect_extra:None, expects_extra:false, request_extra:false, response_extra:false, finished:false, redirected:false, epoch:0, ordinary_document:true, recovering_document:false, document_url:String::new(),
            timestamp:0., wall:0., end:0., size:None, loader:String::new(), session:String::new(), worker:false,
        };
        let remaining = Rc::new(Cell::new(ARCHIVE_BODY_BUDGET));
        let mut entries = Vec::new();
        for i in 0..9 {
            let n = if i < 8 { MAX_BODY } else { 1 };
            let request = Some(vec![b'a'; n]);
            let response = (i >= 7).then(|| json!({"body":"four","base64Encoded":false}));
            let mut bodies = Bodies::new(request, response).reserve(&remaining);
            bodies.commit();
            entries.push(entry(&cdp, &pending, bodies, false, false));
        }
        let path = std::env::temp_dir().join(format!("har-budget-{}.har", SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        atomic(&path, &json!({"log":{"version":"1.2","entries":entries}})).unwrap();
        drop(entries);
        let log = read(&path).unwrap();
        fs::remove_file(path).unwrap();
        assert_eq!(log["log"]["version"], "1.2");
        let entries = log["log"]["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 9);
        assert_eq!(entries[0]["request"]["postData"]["text"].as_str().unwrap().len(), MAX_BODY);
        assert!(entries[7]["response"]["content"].get("text").is_none());
        assert!(entries[8]["request"].get("postData").is_none());
        assert_eq!(entries[8]["response"]["status"], 200);
    }

    #[test]
    fn unconfirmed_wasi_stage_mode_keeps_the_recording_metadata_only() {
        assert!(!session::har_chmod_confirmed(false, 0));
        let mut embed = true;
        let mut entries = vec![json!({"request":{"postData":{"text":"post"}},"response":{"status":200,"content":{"text":"result","encoding":"base64"}}})];
        assert!(!confirm_archive_mode(&mut embed, &mut entries, true));
        assert!(confirm_archive_mode(&mut embed, &mut entries, session::har_chmod_confirmed(true, 52)));
        assert!(!confirm_archive_mode(&mut embed, &mut entries, false));
        assert!(!embed);
        assert_eq!(entries[0], json!({"request":{},"response":{"status":200,"content":{}}}));
    }

    #[test]
    fn empty_loader_worker_documents_are_ordinary_request_context() {
        let guard = cdp_client::protected::Protected::default();
        assert!(document_context(&guard, "", ""));
        assert!(document_context(&guard, "blob:https://example.test/1", ""));
        assert!(document_context(&guard, "data:text/javascript,1", ""));
        assert!(document_context(&guard, "https://example.test/", "L"));
        assert!(!document_context(&guard, "https://seven.sliccy.ai/", ""));
        assert!(!document_context(&guard, "file:///tmp/x", "L"));
    }

    #[test]
    fn recording_har_lives_beside_sessions_under_the_user_config_dir() {
        let path = session::recording_har("rec-test").unwrap();
        assert!(path.ends_with(Path::new("slicc/playwright-cli/recordings/rec-test/recording.har")));
        assert!(path.is_absolute());
        assert!(session::recording_har("../escape").is_none());
        assert!(session::recording_har("").is_none());
    }

    #[test]
    fn har_completion_published_before_owner_exit_wins_the_final_liveness_check() {
        let root = std::env::temp_dir().join(format!("slicc-har-ended-{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let files = Files { record: root.join("record.har.json"), stop: root.join("record.har.stop") };
        let id = "rec-ended-generation";
        atomic_session(&files.record, &json!({"state":"recording","recordingId":id,"beat":now_ms()})).unwrap();
        let lease = Lease::claim(&files.record, true).unwrap();
        assert!(completed(&files, id).is_none());
        let result = json!({"state":"stopped","recordingId":id,"reason":"stop","entries":1});
        atomic_session(&completion(&files, id), &result).unwrap();
        drop(lease);
        let checked = inspect(&files.record);
        assert!(!checked.alive);
        let reply = ended(&files, id);
        assert_eq!(reply.code, 0);
        assert_eq!(serde_json::from_str::<Value>(&reply.stdout).unwrap(), result);
        assert!(!files.record.exists());
        assert!(!completion(&files, id).exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn har_completion_is_an_immutable_generation_ack_not_a_heartbeat_replacement() {
        let root = std::env::temp_dir().join(format!("slicc-har-completion-{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let files = Files { record: root.join("record.har.json"), stop: root.join("record.har.stop") };
        let id = "rec-test-generation";
        let heartbeat = json!({"state":"recording","recordingId":id,"beat":now_ms()});
        atomic_session(&files.record, &heartbeat).unwrap();
        assert!(recent(&files, &heartbeat));
        let torn = "{\"entries\":1,\"event\":\"stopped\",\"recordingId\":\"rec-test-generation\",\"state\"";
        fs::write(&files.record, torn).unwrap();
        let result = json!({"state":"stopped","event":"stopped","recordingId":id,"reason":"stop","entries":1});
        atomic_session(&completion(&files, id), &result).unwrap();
        assert_eq!(fs::read_to_string(&files.record).unwrap(), torn);
        assert_eq!(completed(&files, id), Some(result));
        assert!(!recent(&files, &heartbeat));
        assert!(completed(&files, "another generation").is_none());
        assert!(completion(&files, "../../outside").starts_with(&root));
        clear(&files, id);
        assert!(!files.record.exists());
        assert!(!completion(&files, id).exists());
        fs::remove_dir_all(root).unwrap();
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}

fn number(value: &Value, key: &str) -> f64 {
    value[key].as_f64().filter(|value| value.is_finite()).unwrap_or(0.0)
}

fn ordinary(guard: &cdp_client::protected::Protected, value: &str) -> bool {
    !guard.url(value) && !guard.credential_url(value) && url::Url::parse(value).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
}

fn worker_document(value: &str) -> bool {
    value.is_empty()
        || url::Url::parse(value).is_ok_and(|url| matches!(url.scheme(), "blob" | "data"))
}

fn document_context(guard: &cdp_client::protected::Protected, document_url: &str, loader: &str) -> bool {
    ordinary(guard, document_url) || (loader.is_empty() && worker_document(document_url) && !guard.url(document_url))
}

fn headers(cdp: &Cdp, value: &Value, source: &str, credentials: bool) -> Vec<Value> {
    let mut value = value.clone();
    cdp.redact_redirect_carriers(&mut value, source);
    value.as_object().into_iter().flatten().filter(|(name, _)| credentials || !matches!(name.to_ascii_lowercase().as_str(), "cookie" | "set-cookie" | "authorization" | "proxy-authorization"))
        .flat_map(|(name, value)| value.as_str().into_iter().flat_map(move |value| value.split('\n').map(move |value| json!({"name":name,"value":value.trim_end_matches('\r')})))).collect()
}

#[derive(Default)]
struct Bodies {
    request: Option<Vec<u8>>,
    response: Option<Value>,
    reservations: Vec<Reservation>,
}

struct Reservation(Rc<Cell<usize>>, usize);

impl Drop for Reservation {
    fn drop(&mut self) { self.0.set(self.0.get() + self.1); }
}

impl Bodies {
    fn new(request: Option<Vec<u8>>, response: Option<Value>) -> Self { Self { request, response, reservations: Vec::new() } }

    fn merge(&mut self, mut other: Self) {
        if self.request.is_none() { self.request = other.request; }
        if self.response.is_none() { self.response = other.response; }
        self.reservations.append(&mut other.reservations);
    }

    fn commit(&mut self) { for reservation in &mut self.reservations { reservation.1 = 0; } }

    fn reserve(mut self, remaining: &Rc<Cell<usize>>) -> Self {
        let mut fits = |size: usize| {
            if size > remaining.get() || remaining.get() == 0 { return false }
            remaining.set(remaining.get() - size);
            self.reservations.push(Reservation(remaining.clone(), size));
            true
        };
        self.request = self.request.filter(|bytes| {
            let len = if std::str::from_utf8(bytes).is_ok() { bytes.len() } else { bytes.len().div_ceil(3) * 4 };
            fits(len)
        });
        self.response = self.response.filter(|body| fits(body["body"].as_str().map_or(0, str::len)));
        self
    }
}

fn streaming(mime: &str) -> bool {
    mime.split(';').next().is_some_and(|kind| matches!(kind.trim().to_ascii_lowercase().as_str(), "text/event-stream" | "multipart/x-mixed-replace"))
}

fn header<'a>(headers: &'a Value, name: &str) -> Option<&'a str> {
    headers.as_object()?.iter().find(|(key, _)| key.eq_ignore_ascii_case(name))?.1.as_str()
}

fn har_headers_private(guard: &cdp_client::protected::Protected, value: &Value) -> bool {
    let private = |name: &str, url: &str| (name.trim().eq_ignore_ascii_case("referer") || name.trim().eq_ignore_ascii_case("origin")) && url.trim() != "null" && guard.url(url.trim());
    [Some(value), value.get("request"), value.get("response"), value.get("redirectResponse")].into_iter().flatten().any(|carrier| {
        ["headers", "responseHeaders", "requestHeaders"].iter().any(|key| match &carrier[*key] {
            Value::Object(fields) => fields.iter().any(|(name,v)| v.as_str().is_some_and(|s| private(name,s))),
            Value::Array(fields) => fields.iter().any(|h| private(text(h,"name"),text(h,"value"))),
            _ => false,
        }) || ["headersText", "requestHeadersText"].iter().any(|key| text(carrier,key).lines().any(|line| line.split_once(':').is_some_and(|(name,url)| private(name,url))))
    })
}

fn bounded_headers(headers: &Value) -> bool {
    headers.as_object().into_iter().flatten().all(|(name, value)| {
        !name.eq_ignore_ascii_case("content-length") || value.as_str().and_then(|s| s.parse::<usize>().ok()).is_some_and(|n| n <= MAX_BODY)
    })
}

fn bounded_response(mut body: Value) -> Option<Value> {
    let encoded = body["base64Encoded"].as_bool()?;
    let text = body["body"].as_str()?;
    let len = if encoded {
        if text.len() > MAX_BODY.div_ceil(3) * 4 { return None }
        (text.len() / 4 * 3).saturating_sub(text.bytes().rev().take_while(|&b| b == b'=').take(2).count())
    } else { text.len() };
    if len > MAX_BODY { return None }
    body.as_object_mut()?.retain(|k,_| k == "body" || k == "base64Encoded");
    Some(body)
}

fn response_content(cdp: &Cdp, body: Value, mime: &str) -> Option<Value> {
    let body = bounded_response(body)?;
    if body["base64Encoded"] != true { return Some(body) }
    let bytes = cdp_client::net::base64_decode(body["body"].as_str()?).ok()?;
    if bytes.len() > MAX_BODY { return None }
    let utf8 = std::str::from_utf8(&bytes).ok()?;
    let (safe, changed) = cdp_client::shield::redact_text(cdp.har_guard(), utf8);
    let kind = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let textual = kind.starts_with("text/") || kind.ends_with("+json") || kind.ends_with("+xml") || matches!(kind.as_str(), "application/json" | "application/xml" | "application/javascript");
    if textual { return Some(json!({"body":safe,"base64Encoded":false})) }
    if changed { return Some(json!({"body":cdp_client::net::base64_encode(safe.as_bytes()),"base64Encoded":true})) }
    Some(body)
}

fn reserve_read(budget: &Rc<Cell<usize>>, max: usize, read: impl FnOnce(usize) -> Bodies) -> Bodies {
    let limit = max.min(budget.get());
    if limit == 0 { return Bodies::default() }
    budget.set(budget.get() - limit);
    let reservation = Reservation(budget.clone(), limit);
    let bodies = read(limit);
    drop(reservation);
    bodies.reserve(budget)
}

fn reserved_response(cdp: &mut Cdp, budget: &Rc<Cell<usize>>, method: &str, session: &str, id: &str, mime: &str) -> Bodies {
    reserve_read(budget, MAX_BODY.div_ceil(3)*4, |limit| {
        let body = cdp.call_for(method, json!({"requestId":id}), Some(session), Duration::from_secs(2)).ok()
            .filter(|b| b["body"].as_str().is_some_and(|s| s.len() <= limit))
            .and_then(|b| response_content(cdp,b,mime));
        Bodies::new(None, body)
    })
}

fn reserved_post(cdp: &mut Cdp, budget: &Rc<Cell<usize>>, request: &Value, session: &str, id: &str, lookup: bool) -> Bodies {
    if !lookup || request["hasPostData"] != true || !bounded_headers(&request["headers"]) { return Bodies::default() }
    reserve_read(budget, MAX_BODY, |limit| {
        let body = cdp.call_for("Network.getRequestPostData", json!({"requestId":id}), Some(session), Duration::from_secs(2)).ok()
            .and_then(|b| b["postData"].as_str().filter(|s| s.len() <= limit).map(|s| s.as_bytes().to_vec()));
        Bodies::new(body,None)
    })
}

fn inline_post_data(guard: &cdp_client::protected::Protected, request: &Value, limit: usize) -> Option<Vec<u8>> {
    if let Some(entries) = request["postDataEntries"].as_array().filter(|items| !items.is_empty()) {
        let mut bytes = Vec::new();
        for entry in entries {
            let remaining = limit - bytes.len();
            let encoded = entry["bytes"].as_str()?;
            let padding = encoded.bytes().rev().take(2).take_while(|b| *b == b'=').count();
            if encoded.len() % 4 != 0 || (encoded.len() / 4 * 3).saturating_sub(padding) > remaining { return None }
            let chunk = cdp_client::net::base64_decode(encoded).ok()?;
            if chunk.len() > remaining { return None }
            bytes.extend(chunk);
        }
        let (safe, redacted) = cdp_client::shield::redact_text(guard, &String::from_utf8_lossy(&bytes));
        if redacted && std::str::from_utf8(&bytes).is_err() { return None }
        return Some(if redacted { safe.into_bytes() } else { bytes });
    }
    request["postData"].as_str().filter(|s| s.len() <= limit).map(|s| s.as_bytes().to_vec())
}

fn archive_response_url(guard: &cdp_client::protected::Protected, raw: &str) -> String {
    let Some(safe) = cdp_client::shield::har_url(guard, raw) else { return String::new() };
    let Ok(mut url) = url::Url::parse(&safe) else { return String::new() };
    if url.query_pairs().any(|(k,v)| guard.url_read_only(&k) || guard.url_read_only(&v) || cdp_client::shield::redact_text(guard,&v).1) {
        url.set_query(None);
        url.set_fragment(None);
        return url.to_string();
    }
    safe
}

fn entry(cdp: &Cdp, pending: &Pending, bodies: Bodies, credentials: bool, minimal: bool) -> Value {
    let request = &pending.request;
    let response = pending.response.as_ref().unwrap();
    let redirected = response["status"].as_u64().is_some_and(|s| (300..400).contains(&s));
    let safe_url = if redirected { archive_response_url(cdp.har_guard(), text(request, "url")) } else { cdp_client::shield::har_url(cdp.har_guard(), text(request, "url")).unwrap_or_default() };
    let url = safe_url.as_str();
    let request_headers = headers(cdp, &request["headers"], url, credentials);
    let response_url = archive_response_url(cdp.har_guard(), text(response, "url"));
    let response_headers = headers(cdp, &response["headers"], &response_url, credentials);
    let location = response_headers.iter().find(|header| text(header, "name").eq_ignore_ascii_case("location")).map(|header| text(header, "value")).unwrap_or("");
    let duration = ((pending.end - pending.timestamp) * 1000.0).max(0.0);
    let size = pending.size.unwrap_or_else(|| number(response, "encodedDataLength")).max(0.0);
    let query: Vec<Value> = url::Url::parse(url).ok().into_iter().flat_map(|url| url.query_pairs().map(|(name, value)| json!({"name":name,"value":value})).collect::<Vec<_>>()).collect();
    let mut content = json!({"size":size,"mimeType":response["mimeType"].as_str().unwrap_or("application/octet-stream")});
    if let Some(body) = bodies.response.filter(|body| body["body"].is_string()) {
        content["text"] = body["body"].clone();
        if body["base64Encoded"] == true { content["encoding"] = json!("base64"); }
    }
    let mut timings = json!({"blocked":-1,"dns":-1,"connect":-1,"ssl":-1,"send":0,"wait":if minimal { 0.0 } else { duration },"receive":0});
    if !minimal {
        if let Some(timing) = response.get("timing") {
            let phase = |start: &str, end: &str| match (timing[start].as_f64(), timing[end].as_f64()) {
                (Some(start), Some(end)) if start >= 0.0 && end >= start => end - start,
                _ => -1.0,
            };
            timings = json!({"blocked":0,"dns":phase("dnsStart","dnsEnd"),"connect":phase("connectStart","connectEnd"),"ssl":phase("sslStart","sslEnd"),"send":phase("sendStart","sendEnd").max(0.0),"wait":phase("sendEnd","receiveHeadersStart").max(0.0),"receive":(duration-number(timing,"receiveHeadersEnd")).max(0.0)});
        }
    }
    let mut entry = json!({
        "startedDateTime":date(pending.wall),"time":if minimal { 0.0 } else { duration },
        "request":{"method":request["method"].as_str().unwrap_or("GET"),"url":url,"httpVersion":"HTTP/1.1","cookies":[],"headers":request_headers,"queryString":query,"headersSize":-1,"bodySize":-1},
        "response":{"status":response["status"].as_u64().unwrap_or(0),"statusText":text(response,"statusText"),"httpVersion":response["protocol"].as_str().unwrap_or("HTTP/1.1"),"cookies":[],"headers":response_headers,"content":content,"redirectURL":location,"headersSize":-1,"bodySize":size,"_url":response_url},
        "cache":{},"timings":timings
    });
    if let Some(bytes) = bodies.request {
        let mime = request_headers.iter().find(|header| text(header,"name").eq_ignore_ascii_case("content-type")).map(|header| text(header,"value")).unwrap_or("application/octet-stream");
        entry["request"]["bodySize"] = json!(bytes.len());
        let mut post = json!({"mimeType":mime});
        if let Ok(text) = std::str::from_utf8(&bytes) {
            post["text"] = json!(text);
        } else {
            post["text"] = json!(cdp_client::net::base64_encode(&bytes));
            post["encoding"] = json!("base64");
        }
        entry["request"]["postData"] = post;
    }
    entry
}

fn date(seconds: f64) -> String {
    let millis = (seconds.max(0.0).min(253402300799.0) * 1000.0) as i64;
    let days = millis / 86400000;
    let z = days + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z", millis / 3600000 % 24, millis / 60000 % 60, millis / 1000 % 60, millis % 1000)
}

fn emit(event: Value) -> Result<(), String> {
    let mut stdout = io::stdout();
    writeln!(stdout, "{event}").and_then(|_| stdout.flush()).map_err(|err| format!("har-start: {err}\n"))
}
