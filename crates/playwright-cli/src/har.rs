use crate::args::{Invocation, Output};
use crate::browser;
use crate::cdp::{self, Cdp};
use crate::commands::resolve_target;
use crate::har_lease::{inspect, Lease};
use crate::route::Glob;
use crate::session::{self, Session};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod credential;

const NONE: &str = "har-stop: no HAR recording in progress\n";
const ALREADY: &str = "har-start: a HAR recording is already in progress\n";
const RECHECKS: usize = 4;
const UNVERIFIED: &str = "har-start: bodies are not embedded on this platform because private output cannot be verified\n";

const PRIVATE_OUTPUT: bool = cfg!(any(unix, target_os = "wasi"));

fn content_mode(invocation: &Invocation, private_output: bool) -> (bool, bool) {
    let requested = invocation.flags.get("content").is_some_and(|value| value == "embed");
    (requested && private_output, requested && !private_output)
}

fn production_mode(invocation: &Invocation) -> (bool, bool) {
    content_mode(invocation, PRIVATE_OUTPUT)
}

fn notice(withheld: &mut bool) -> Option<&'static str> {
    std::mem::take(withheld).then_some(UNVERIFIED)
}

fn announce(mut ready: Value, withheld: &mut bool, stdout: &mut impl Write, stderr: &mut impl Write) -> Result<(), String> {
    if let Some(notice) = notice(withheld) {
        let _ = stderr.write_all(notice.as_bytes()).and_then(|_| stderr.flush());
        ready["embed"] = json!("withheld");
    }
    write_event(stdout, &ready)
}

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

pub(super) fn clean_error(message: &str) -> String {
    if credential::blanks(message) {
        "HAR command failed\n".into()
    } else {
        message.into()
    }
}

fn cleaned(mut value: Value) -> Value {
    if value["error"].as_str().is_some_and(credential::blanks) { value["error"] = json!("HAR command failed"); }
    value
}

fn ended(files: &Files, owner: &str) -> Output {
    if let Some(value) = completed(files, owner) {
        clear(files, owner);
        return acknowledged(&cleaned(value));
    }
    clear(files, owner);
    let _ = fs::remove_dir_all(files.record.with_extension("lock"));
    Output::err(NONE)
}

pub fn stop(invocation: &Invocation) -> Output {
    let mut output = stop_inner(invocation);
    if output.code != 0 && output.stdout.is_empty() { output.stderr = clean_error(&output.stderr); }
    output
}

fn stop_inner(invocation: &Invocation) -> Output {
    let files = match files(invocation) { Ok(files) => files, Err(message) => return Output::err(message) };
    let Some(found) = read(&files.record) else { return Output::err(NONE) };
    if invocation.positionals.first().is_some_and(|id| found["recordingId"].as_str() != Some(id)) {
        return Output::err("stop-recording: recordingId does not belong to this session\n");
    }
    let owner = found["recordingId"].as_str().unwrap_or("");
    if let Some(stopped) = completed(&files, owner).or_else(|| (found["state"] == "stopped").then(|| found.clone())) {
        clear(&files, owner);
        return acknowledged(&cleaned(stopped));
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
            return acknowledged(&cleaned(value));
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
    let mut output = hold_inner(cdp, state, invocation, endpoint);
    if output.code != 0 { output.stderr = clean_error(&output.stderr); }
    output
}

fn hold_inner(cdp: &mut Cdp, state: &mut Session, invocation: &Invocation, endpoint: &str) -> Output {
    let files = match files(invocation) { Ok(files) => files, Err(message) => return refused(cdp, None, &message, |_| {}) };
    if read(&files.record).is_some_and(|value| recent(&files, &value)) { return refused(cdp, None, ALREADY, |_| {}) }
    let alias = invocation.command.as_deref() == Some("record");
    let target = if alias {
        browser::create_target(cdp, state, "about:blank", true).map(|opened| opened.id)
    } else {
        browser::list_pages(cdp).and_then(|pages| resolve_target(cdp, invocation, state, &pages, false))
    };
    let target = match latched(target, cdp) {
        Ok(target) => target,
        Err(message) => return refused(cdp, None, &message, |_| {}),
    };
    let session = match attach(cdp, state, &target) {
        Ok(session) => session,
        Err((session, message)) => return refused(cdp, session.as_deref(), &message, |_| {}),
    };
    let id = format!("rec-{}-{}", now_ms(), &cdp_client::hash::sha256_hex(format!("{target}:{session}:{:?}", SystemTime::now()).as_bytes())[..12]);
    let close_alias = |cdp: &mut Cdp| {
        if alias {
            let _ = browser::close_target(cdp, &target);
            state.owned.retain(|owned| owned != &target);
            state.created_blanks.remove(&target);
        }
    };
    let path = if alias {
        match session::recording_har(&id) {
            Some(path) => path,
            None => {
                return refused(
                    cdp,
                    Some(&session),
                    "session: user config dir is not absolute\n",
                    close_alias,
                )
            }
        }
    } else {
        let path = PathBuf::from(&invocation.positionals[0]);
        if path.is_absolute() { path } else { invocation.cwd.clone().or_else(|| std::env::current_dir().ok()).unwrap_or_default().join(path) }
    };
    let (embed, withheld) = production_mode(invocation);
    let mut holder = Holder {
        files, id, target: target.clone(), session: Some(session), path, main_frame: String::new(), seen: cdp.events().len(), paused: true, generation: 0,
        entries: Vec::new(), walls: Vec::new(), pending: BTreeMap::new(), failed: BTreeMap::new(), held: Vec::new(), denied: BTreeSet::new(),
        persisted: 0,
        announced: false,
        embed,
        withheld,
        minimal: invocation.flags.get("mode").is_some_and(|value| value == "minimal"),
        credentials: invocation.flags.get("include-credentials").is_some_and(|value| value == "true"),
        filter: invocation.flags.get("filter").or_else(|| invocation.flags.get("url-filter")).and_then(|pattern| Glob::parse(pattern).ok()),
    };
    holder.paused = holder.verify(cdp).is_none();
    if cdp.receive_limit().is_some() {
        return refused(
            cdp,
            holder.session.as_deref(),
            crate::net::RECEIVE_LIMITED,
            close_alias,
        );
    }
    let _lease = match Lease::claim(&holder.files.record, read(&holder.files.record).is_some_and(|value| recent(&holder.files, &value))) {
        Ok(lease) => lease,
        Err(message) => return refused(cdp, holder.session.as_deref(), &message, close_alias),
    };
    let result = holder.run(cdp, state, endpoint, if alias { invocation.positionals.first().map(String::as_str) } else { None });
    let mut latest = session::load_in(state.session_name.as_deref(), state.cwd.as_deref());
    latest.endpoint = state.endpoint.clone();
    latest.provenance = state.provenance.clone();
    latest.current = Some(target.clone());
    if alias {
        session::note_owned(&mut latest, &target);
        if let Some(proof) = state.created_blanks.get(&target) { latest.created_blanks.insert(target, proof.clone()); }
    }
    *state = latest;
    match result {
        Ok(()) => Output::ok(""),
        Err(message) => Output::err(message),
    }
}

fn latched<T>(result: Result<T, String>, cdp: &Cdp) -> Result<T, String> {
    if cdp.receive_limit().is_some() { return Err(crate::net::RECEIVE_LIMITED.to_string()) }
    result
}

fn teardown_deadline() -> Instant {
    Instant::now() + crate::net::HAR_TEARDOWN
}

fn refused(
    cdp: &mut Cdp,
    session: Option<&str>,
    message: &str,
    cleanup: impl FnOnce(&mut Cdp),
) -> Output {
    let deadline = cdp.begin_teardown(teardown_deadline());
    if let Some(session) = session {
        cdp.har_stop_until(session, deadline);
    }
    teardown_until(cdp, session, deadline, cleanup);
    Output::err(if cdp.receive_limit().is_some() { crate::net::RECEIVE_LIMITED } else { message })
}

fn teardown_until(
    cdp: &mut Cdp,
    session: Option<&str>,
    deadline: Instant,
    cleanup: impl FnOnce(&mut Cdp),
) -> bool {
    if let Some(session) = session {
        cdp.set_decider(session, None);
        cdp::detach_until(cdp, session, deadline);
    }
    cleanup(cdp);
    cdp.retire_private_sessions(deadline);
    let forced = cdp.receive_limit().is_none() && Instant::now() >= deadline;
    cdp.force_close();
    forced
}

fn attach(
    cdp: &mut Cdp,
    state: &Session,
    target: &str,
) -> Result<String, (Option<String>, String)> {
    cdp.limit_requests(REQUEST_LIMIT);
    let session = cdp::attach(cdp, target).map_err(|message| (None, message))?;
    if let Some(proof) = state.created_blanks.get(target) { cdp.restore_created_blank(target, proof); }
    for method in ["Page.enable", "Network.enable"] {
        if let Err(message) = cdp.call(method, json!({}), Some(&session)) {
            return Err((Some(session), message));
        }
    }
    cdp.set_decider(&session, Some(Box::new(|paused| {
        if paused.status.is_some() { cdp_client::fetch::Decision::ContinueResponse(Default::default()) }
        else { cdp_client::fetch::Decision::default() }
    })));
    if let Err(message) = cdp.call("Fetch.enable", json!({"patterns":[{"urlPattern":"*","requestStage":"Response"}]}), Some(&session)) {
        return Err((Some(session), message));
    }
    if let Err(message) = latched(cdp.har_auto_attach(&session), cdp) {
        return Err((Some(session), message));
    }
    Ok(session)
}

struct Pending {
    request: Value,
    response: Option<Value>,
    extra_headers: Option<(u64, Value)>,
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
    seen: usize,
    paused: bool,
    generation: u64,
    entries: Vec<Value>,
    walls: Vec<Option<u64>>,
    pending: BTreeMap<String, Pending>,
    failed: BTreeMap<String, Pending>,
    held: Vec<(String, Pending, bool)>,
    denied: BTreeSet<String>,
    persisted: usize,
    announced: bool,
    embed: bool,
    withheld: bool,
    minimal: bool,
    credentials: bool,
    filter: Option<Glob>,
}

impl Holder {
    fn status(&self, event: &str) -> Value {
        json!({"event":event,"recordingId":self.id,"tab":self.target,"path":self.path,"entries":self.persisted})
    }

    fn checkpoint(&mut self, cdp: &Cdp) -> Result<(), String> {
        self.annotate();
        self.persisted = save(&self.path, &self.entries, cdp.guard())?;
        Ok(())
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
        let mut input = match self.start(cdp) {
            Ok(input) => input,
            Err(message) => {
                let cleanup = refused(cdp, self.session.as_deref(), &message, |_| {});
                return Err(if self.announced {
                    message
                } else {
                    cleanup.stderr
                });
            }
        };
        let observed = (|| {
            if let Some(url) = url {
                cdp.call("Page.navigate", json!({"url":url}), self.session.as_deref())?;
            }
            self.watch(cdp, state, endpoint, &mut input)
        })();
        self.end_until(cdp, observed, teardown_deadline(), emit)
    }

    fn start(&mut self, cdp: &Cdp) -> Result<crate::holder_input::Input, String> {
        self.beat()?;
        if let Err(message) = self.checkpoint(cdp) {
            clear(&self.files, &self.id);
            return Err(message);
        }
        let input = crate::holder_input::input()?;
        self.announced = true;
        announce(
            self.status("ready"),
            &mut self.withheld,
            &mut io::stdout(),
            &mut io::stderr(),
        )?;
        if self.paused && !cdp.teardown_started() {
            emit(self.status("paused"))?;
        }
        Ok(input)
    }

    fn end_until(
        &mut self,
        cdp: &mut Cdp,
        observed: Result<String, String>,
        deadline: Instant,
        publish: impl FnOnce(Value) -> Result<(), String>,
    ) -> Result<(), String> {
        let (reason, captured, forced) = self.conclude(cdp, observed, deadline);
        let saved = self.checkpoint(cdp);
        let failure = captured.clone().and(saved.clone()).err().map(|message| clean_error(&message));
        let mut stopped = concluded(self.status("stopped"), &reason, self.persisted, failure.as_deref());
        if forced { stopped["teardown"] = json!("forced"); }
        let stored = if reason == "stdin" { clear(&self.files, &self.id); Ok(()) } else { atomic_session(&completion(&self.files, &self.id), &stopped) };
        let _ = fs::remove_file(&self.files.stop);
        let emitted = publish(stopped);
        captured.and(saved).and(stored).and(emitted)
    }

    fn verify(&mut self, cdp: &mut Cdp) -> Option<String> {
        let session = self.session.as_deref()?;
        if cdp.content_blocked(session) || cdp.is_protected_target(&self.target) { return None }
        let tree = cdp.call("Page.getFrameTree", json!({}), Some(session)).ok()?;
        let frame = tree.pointer("/frameTree/frame")?;
        self.main_frame = text(frame, "id").to_string();
        let known = ordinary(cdp.guard(), text(frame, "url")) && ordinary(cdp.guard(), text(frame, "securityOrigin"))
            && !text(frame, "id").is_empty() && !text(frame, "loaderId").is_empty() && text(frame, "unreachableUrl").is_empty();
        if known { self.generation += 1; }
        known.then(|| text(frame, "loaderId").to_string())
    }

    fn recheck(&mut self, cdp: &mut Cdp) -> Result<bool, String> {
        for _ in 0..RECHECKS {
            let started = self.generation;
            if let Some(loader) = self.verify(cdp) {
                self.set_paused(cdp, false)?;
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
        self.set_paused(cdp, true)?;
        Ok(false)
    }

    fn watch(&mut self, cdp: &mut Cdp, state: &Session, endpoint: &str, input: &mut crate::holder_input::Input) -> Result<String, String> {
        let mut beat = Instant::now();
        let mut retry = Instant::now();
        loop {
            if cdp.receive_limit().is_some() { return Ok("receive-limit".into()) }
            if self.absorb(cdp)? { return Ok("closed".into()) }
            if cdp.request_limit_reached() { return Ok("limit".into()) }
            if let Err(mpsc::TryRecvError::Disconnected) = input() { return Ok("stdin".into()) }
            if fs::read_to_string(&self.files.stop).is_ok_and(|id| id == self.id) { return Ok("stop".into()) }
            if beat.elapsed() >= Duration::from_secs(1) { self.beat()?; beat = Instant::now(); }
            if self.session.as_deref().is_some_and(|session| cdp.content_blocked(session) || cdp.is_protected_target(&self.target)) {
                if self.absorb(cdp)? { return Ok("closed".into()) }
                if let Some(session) = self.session.take() {
                    cdp.har_stop(&session);
                    cdp.set_decider(&session, None);
                    cdp::detach(cdp, &session);
                    if self.absorb(cdp)? {
                        return Ok("closed".into());
                    }
                }
                self.pending.clear();
                self.failed.clear();
                self.held.clear();
                self.checkpoint_event(cdp)?;
                self.set_paused(cdp, true)?;
            }
            if cdp.receive_limit().is_some() { return Ok("receive-limit".into()) }
            if cdp.request_limit_reached() { return Ok("limit".into()) }
            if Instant::now() >= retry {
                if self.session.is_none() { self.reattach(cdp, state, endpoint)?; }
                if self.recheck(cdp)? { return Ok("closed".into()) }
                retry = Instant::now() + Duration::from_millis(250);
            }
            for notice in cdp.take_notices() { eprint!("{}", clean_error(&notice)); }
            cdp.pump(Instant::now() + Duration::from_millis(50))?;
        }
    }

    fn reattach(&mut self, cdp: &mut Cdp, state: &Session, endpoint: &str) -> Result<(), String> {
        let budget = cdp.receive_budget().unwrap_or_default();
        if budget.limited().is_some() { return Err(crate::net::RECEIVE_LIMITED.to_string()) }
        let previous = Rc::new(RefCell::new(Some(std::mem::replace(cdp, Cdp::connect_with(endpoint, budget)?))));
        if let Some(old) = previous.borrow().as_ref() { cdp.share_request_limit(old); }
        let pumped = Rc::clone(&previous);
        cdp.set_waiter(Some(Box::new(move |_: &Cdp| {
            if let Some(previous) = pumped.borrow_mut().as_mut() { drain(previous); }
        })));
        let attached = browser::list_pages(cdp).map(|pages| {
            if !pages.iter().any(|page| page.target_id == self.target && ordinary(cdp.guard(), &page.url)) { return None }
            attach(cdp, state, &self.target).ok()
        });
        cdp.set_waiter(None);
        let previous = previous.borrow_mut().take();
        match attached {
            Ok(Some(session)) => {
                self.session = Some(session);
                self.seen = cdp.events().len();
                Ok(())
            }
            attached => {
                if let Some(previous) = previous { *cdp = previous; }
                attached.map(|_| ())
            }
        }
    }

    fn checkpoint_event(&mut self, cdp: &mut Cdp) -> Result<(), String> {
        if cdp.check_recording().is_ok() {
            self.checkpoint(cdp)?;
            if cdp.check_recording().is_ok() {
                emit(self.status("checkpoint"))?;
            }
        }
        Ok(())
    }

    fn set_paused(&mut self, cdp: &Cdp, paused: bool) -> Result<(), String> {
        if self.paused != paused {
            self.paused = paused;
            if !cdp.teardown_started() {
                emit(self.status(if paused { "paused" } else { "resumed" }))?;
            }
        }
        Ok(())
    }

    fn owns(&self, cdp: &Cdp, session: Option<&str>) -> bool {
        session.is_some_and(|session| self.session.as_deref() == Some(session) || cdp.har_owns(session))
    }

    fn absorb(&mut self, cdp: &mut Cdp) -> Result<bool, String> {
        let events = cdp.events()[self.seen.min(cdp.events().len())..].to_vec();
        self.seen = cdp.events().len();
        for event in events {
            if event["method"] == "Target.targetDestroyed" && event["params"]["targetId"] == self.target {
                return Ok(true);
            }
            if cdp.request_limit_reached() && !cdp.request_admitted(&event) { continue }
            let session = event["sessionId"].as_str();
            if !self.owns(cdp, session) { continue }
            let worker = session.is_some_and(|session| cdp.har_owns(session));
            let params = &event["params"];
            let id = text(params, "requestId");
            match text(&event, "method") {
                "Page.frameNavigated" if !worker && params["frame"].get("parentId").is_none() => {
                    self.generation += 1;
                    self.checkpoint_event(cdp)?;
                    if let Some(loader) = self.verify(cdp) {
                        self.set_paused(cdp, false)?;
                        self.release(cdp, &loader, true)?;
                    } else {
                        let protected = cdp.is_protected_target(&self.target)
                            || self.session.as_deref().is_some_and(|session| cdp.content_blocked(session))
                            || !ordinary(cdp.guard(), text(&params["frame"], "url"));
                        if protected {
                            self.pending.clear();
                            self.failed.clear();
                            self.held.clear();
                        }
                        self.set_paused(cdp, true)?;
                    }
                }
                "Network.requestWillBeSent" => {
                    if let Some(response) = params.get("redirectResponse") {
                        if ordinary(cdp.guard(), text(response, "url")) {
                            if let Some(pending) = self.pending.get_mut(id) { pending.response = Some(response.clone()); pending.end = number(params, "timestamp"); }
                            self.finish(cdp, id, false)?;
                        } else { self.pending.remove(id); self.denied.insert(id.to_string()); }
                    }
                    let request = &params["request"];
                    if !ordinary(cdp.guard(), text(request, "url")) { self.pending.remove(id); self.denied.insert(id.to_string()); continue }
                    if self.denied.contains(id) { continue }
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
                    if !document_context(cdp.guard(), document_url, loader) { continue }
                    if self.filter.as_ref().is_some_and(|filter| !filter.matches(text(request, "url"))) { continue }
                    self.pending.insert(id.to_string(), Pending {
                        request: request.clone(),
                        response: None,
                        extra_headers: None,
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
                    if !ordinary(cdp.guard(), text(response, "url")) { self.pending.remove(id); self.denied.insert(id.to_string()); continue }
                    if let Some(pending) = self.pending.get_mut(id) {
                        let mut response = response.clone();
                        if let Some((status, extra)) = &pending.extra_headers {
                            if response["status"].as_u64() == Some(*status) || response["status"] == 200 && *status == 304 {
                                if let (Some(fields), Some(extra)) = (response["headers"].as_object_mut(), extra.as_object()) { fields.extend(extra.clone()); }
                            }
                        }
                        pending.response = Some(response);
                        pending.end = number(params, "timestamp");
                    }
                }
                "Network.responseReceivedExtraInfo" => {
                    let redirect = params["statusCode"].as_u64().is_some_and(|status| matches!(status, 301 | 302 | 303 | 307 | 308));
                    if redirect {
                        if let Some(mut pending) = self.failed.remove(id) {
                            pending.response = Some(json!({"url":pending.request["url"],"status":params["statusCode"],"headers":params["headers"]}));
                            self.pending.insert(id.to_string(), pending);
                            self.finish(cdp, id, false)?;
                            continue;
                        }
                    }
                    if let Some(pending) = self.pending.get_mut(id) {
                        if let Some(status) = params["statusCode"].as_u64().filter(|status| (100..600).contains(status)) {
                            pending.extra_headers = Some((status, params["headers"].clone()));
                            if let Some(response) = pending.response.as_mut() {
                                if response["status"].as_u64() == Some(status) || response["status"] == 200 && status == 304 {
                                    if let (Some(fields), Some(extra)) = (response["headers"].as_object_mut(), params["headers"].as_object()) { fields.extend(extra.clone()); }
                                }
                            }
                        }
                    }
                }
                "Fetch.requestPaused" if params["responseStatusCode"].as_u64().is_some_and(|status| matches!(status, 301 | 302 | 303 | 307 | 308)) => {
                    let network = text(params, "networkId");
                    if !self.pending.contains_key(network) {
                        if let Some(pending) = self.failed.remove(network) { self.pending.insert(network.to_string(), pending); }
                    }
                    let Some(pending) = self.pending.get_mut(network) else { continue };
                    let mut headers = serde_json::Map::new();
                    for header in params["responseHeaders"].as_array().into_iter().flatten() { headers.insert(text(header, "name").to_string(), header["value"].clone()); }
                    pending.response = Some(json!({"url":pending.request["url"],"status":params["responseStatusCode"],"statusText":params["responseStatusText"],"headers":headers}));
                    self.finish(cdp, network, false)?;
                }
                "Network.loadingFinished" => {
                    if let Some(pending) = self.pending.get_mut(id) {
                        pending.end = number(params, "timestamp");
                        pending.size = params["encodedDataLength"].as_f64().filter(|size| size.is_finite());
                    }
                    self.finish(cdp, id, true)?;
                }
                "Network.loadingFailed" => {
                    if self.pending.get(id).and_then(|pending| pending.response.as_ref()).is_some_and(|response| response["status"].as_u64().is_some_and(|status| matches!(status, 301 | 302 | 303 | 307 | 308))) {
                        self.finish(cdp, id, false)?;
                    } else if let Some(mut pending) = self.pending.remove(id) {
                        pending.end = number(params, "timestamp");
                        self.failed.insert(id.to_string(), pending);
                    }
                }
                _ => {}
            }
        }
        Ok(false)
    }

    fn release(&mut self, cdp: &mut Cdp, loader: &str, committed: bool) -> Result<(), String> {
        let (ready, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.held).into_iter().partition(|(_, pending, _)| pending.loader == loader);
        if !committed { self.held = rest; }
        for (id, pending, body) in ready { self.admit(cdp, &id, pending, body)?; }
        Ok(())
    }

    fn finish(&mut self, cdp: &mut Cdp, id: &str, body: bool) -> Result<(), String> {
        let Some(pending) = self.pending.remove(id) else { return Ok(()) };
        self.admit(cdp, id, pending, body)
    }

    fn admit(&mut self, cdp: &mut Cdp, id: &str, pending: Pending, body: bool) -> Result<(), String> {
        let Some(response) = &pending.response else { return Ok(()) };
        if !document_context(cdp.guard(), &pending.document_url, &pending.loader)
            || !ordinary(cdp.guard(), text(&pending.request, "url"))
            || !ordinary(cdp.guard(), text(response, "url"))
        {
            return Ok(());
        }
        if !body && !response["status"].as_u64().is_some_and(|status| matches!(status, 301 | 302 | 303 | 307 | 308)) { return Ok(()) }
        let verified = if pending.worker {
            self.verify(cdp).is_some()
        } else {
            self.verify(cdp).is_some_and(|loader| !pending.loader.is_empty() && loader == pending.loader)
        };
        if !pending.ordinary_document && !(pending.recovering_document && verified && !self.paused) {
            if pending.recovering_document { self.held.push((id.to_string(), pending, body)); }
            return Ok(())
        }
        let redirect = response["status"].as_u64().is_some_and(|status| matches!(status, 301 | 302 | 303 | 307 | 308));
        if self.paused && !pending.ordinary_document && !redirect { return Ok(()) }
        let body_session = if pending.worker { pending.session.as_str() } else { self.session.as_deref().unwrap_or("") };
        let eligible = self.embed && !self.paused && !body_session.is_empty() && cdp.ordinary_response_body(body_session, id);
        let can_embed = eligible && verified;
        let mut withheld =
            eligible && body && !verified && cdp.closed_by_teardown(crate::net::TEARDOWN_CLOSED);
        let content = if can_embed && body {
            cdp.call_for("Network.getResponseBody", json!({"requestId":id}), Some(body_session), Duration::from_secs(2))
                .inspect_err(|error| withheld = cdp.closed_by_teardown(error))
                .ok()
                .filter(|_| !self.paused && cdp.ordinary_response_body(body_session, id))
        } else { None };
        let mut admitted = entry(cdp, &pending, content.as_ref(), self.credentials, can_embed && pending.ordinary_document && !withheld, self.minimal);
        if withheld { admitted["_embed"] = json!("withheld"); }
        self.entries.push(admitted);
        self.walls.push((pending.wall > 0.0).then_some((pending.wall * 1000.0) as u64));
        Ok(())
    }
}

const REQUEST_LIMIT: usize = 10_000;

fn save(path: &Path, entries: &[Value], guard: &cdp_client::protected::Protected) -> Result<usize, String> {
    let kept: Vec<_> = entries.iter().filter(|entry| ordinary(guard, text(&entry["request"], "url")) && ordinary(guard, text(&entry["response"], "_url")) && !credential::hop(entry)).map(credential::metadata).collect();
    atomic(path, &json!({"log":{"version":"1.2","creator":{"name":"SLICC playwright-cli","version":env!("PLAYWRIGHT_CLI_VERSION")},"entries":kept}}))?;
    Ok(kept.len())
}

fn concluded(mut stopped: Value, reason: &str, persisted: usize, failure: Option<&str>) -> Value {
    stopped["entries"] = json!(persisted);
    stopped["reason"] = json!(reason);
    stopped["state"] = json!("stopped");
    if let Some(message) = failure { stopped["error"] = json!(message.trim_end()); }
    stopped
}

fn acknowledged(value: &Value) -> Output {
    let mut output = Output::ok(format!("{value}\n"));
    if let Some(message) = value["error"].as_str() {
        output.stderr = format!("{message}\n");
        output.code = 1;
    }
    output
}

fn limit_warning() -> String {
    format!("har-start: the recording ended because it reached the limit of {},{:03} requests\n", REQUEST_LIMIT / 1000, REQUEST_LIMIT % 1000)
}

fn receive_limit_warning(limit: &crate::net::ReceiveLimit) -> String {
    let reached = match limit.dimension {
        crate::net::Dimension::MessageSize => format!("{} MiB per message", limit.limit >> 20),
        crate::net::Dimension::Messages => {
            format!("{},{:03} messages", limit.limit / 1000, limit.limit % 1000)
        }
        crate::net::Dimension::Bytes => format!("{} MiB", limit.limit >> 20),
    };
    format!("har-start: the recording ended because the browser connection reached its receive limit ({reached})\n")
}

impl Holder {
    fn conclude(
        &mut self,
        cdp: &mut Cdp,
        observed: Result<String, String>,
        deadline: Instant,
    ) -> (String, Result<(), String>, bool) {
        let deadline = cdp.begin_teardown(deadline);
        let observed = observed.or_else(|message| {
            if cdp.closed_by_receive_limit(&message) {
                Ok("receive-limit".to_string())
            } else if cdp.closed_by_teardown(&message) {
                Ok("closed".to_string())
            } else {
                Err(message)
            }
        });
        let (mut reason, mut captured) = match observed { Ok(reason) => (reason, Ok(())), Err(message) => ("error".to_string(), Err(message)) };
        if reason != "closed" || self.seen < cdp.events().len() {
            drain(cdp);
            while self.seen < cdp.events().len() {
                match self.absorb(cdp) {
                    Ok(false) => {}
                    Ok(true) => { if captured.is_ok() { reason = "closed".into(); } break }
                    Err(message) => { captured = captured.and(Err(message)); reason = "error".into(); break }
                }
            }
        }
        if let Some(session) = self.session.as_deref() {
            cdp.har_stop_until(session, deadline);
        }
        let forced = teardown_until(cdp, self.session.as_deref(), deadline, |_| {});
        if let Some(limit) = cdp.receive_limit() {
            eprint!("{}", receive_limit_warning(&limit));
            reason = "receive-limit".into();
        } else if cdp.request_limit_reached() {
            eprint!("{}", limit_warning());
            reason = "limit".into();
        }
        (reason, captured, forced)
    }
}

fn drain(cdp: &mut Cdp) {
    for _ in 0..64 {
        if !matches!(cdp.pump(Instant::now() + Duration::from_millis(1)), Ok(true)) { break }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(argv: &[&str]) -> Invocation {
        let invocation = crate::args::parse(&argv.iter().map(|arg| arg.to_string()).collect::<Vec<_>>()).unwrap();
        crate::args::validate(&invocation, crate::spec::lookup(invocation.command.as_deref().unwrap()).unwrap()).unwrap();
        assert_eq!(precheck(&invocation), None);
        invocation
    }

    fn starts(content: &[&str]) -> [Invocation; 2] {
        [
            parsed(&[&["har-start"], content, &["traffic.har"]].concat()),
            parsed(&[&["record", "https://example.test/"], content].concat()),
        ]
    }

    #[test]
    fn embed_without_private_output_records_metadata_only_and_withholds() {
        for invocation in starts(&["--content", "embed"]).iter().chain(&starts(&["--content=embed"])) {
            assert_eq!(content_mode(invocation, false), (false, true));
        }
    }

    #[test]
    fn embed_with_private_output_keeps_bodies_without_warning() {
        for invocation in starts(&["--content", "embed"]).iter().chain(&starts(&["--content=embed"])) {
            assert_eq!(content_mode(invocation, true), (true, false));
        }
    }

    #[test]
    fn default_and_omitted_content_never_embed_or_warn_on_either_platform() {
        for invocation in starts(&[]).iter().chain(&starts(&["--content", "omit"])) {
            for private_output in [false, true] {
                assert_eq!(content_mode(invocation, private_output), (false, false));
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_production_embed_records_metadata_only_and_withholds() {
        for invocation in starts(&["--content", "embed"]).iter().chain(&starts(&["--content=embed"])) {
            assert_eq!(production_mode(invocation), (false, true));
        }
        for invocation in starts(&[]).iter().chain(&starts(&["--content", "omit"])) {
            assert_eq!(production_mode(invocation), (false, false));
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Fault { Clean, Write, Flush }

    type Log = Vec<(&'static str, &'static str, String)>;

    struct Tap(Rc<RefCell<Log>>, &'static str, Fault);

    impl Write for Tap {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.2 == Fault::Write { return Err(io::Error::other("closed")) }
            let mut log = self.0.borrow_mut();
            match log.last_mut() {
                Some((stream, "write", text)) if *stream == self.1 => text.push_str(&String::from_utf8_lossy(bytes)),
                _ => log.push((self.1, "write", String::from_utf8_lossy(bytes).into())),
            }
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            if self.2 == Fault::Flush { return Err(io::Error::other("closed")) }
            self.0.borrow_mut().push((self.1, "flush", String::new()));
            Ok(())
        }
    }

    const READY: &str = "{\"entries\":0,\"event\":\"ready\",\"path\":\"/tmp/traffic.har\",\"recordingId\":\"rec-1\",\"tab\":\"TAB\"}\n";
    const MARKED: &str = "{\"embed\":\"withheld\",\"entries\":0,\"event\":\"ready\",\"path\":\"/tmp/traffic.har\",\"recordingId\":\"rec-1\",\"tab\":\"TAB\"}\n";

    fn announced(withheld: &mut bool, stdout: Fault, stderr: Fault) -> (Result<(), String>, Log) {
        let log = Rc::new(RefCell::new(Vec::new()));
        let ready = json!({"event":"ready","recordingId":"rec-1","tab":"TAB","path":"/tmp/traffic.har","entries":0});
        let result = announce(ready, withheld, &mut Tap(Rc::clone(&log), "stdout", stdout), &mut Tap(Rc::clone(&log), "stderr", stderr));
        (result, log.take())
    }

    fn op(stream: &'static str, kind: &'static str, text: &str) -> (&'static str, &'static str, String) {
        (stream, kind, text.to_string())
    }

    #[test]
    fn withheld_recording_warns_on_stderr_before_the_marked_ready_line() {
        let (result, log) = announced(&mut true, Fault::Clean, Fault::Clean);
        assert_eq!(result, Ok(()));
        assert_eq!(log, [op("stderr", "write", UNVERIFIED), op("stderr", "flush", ""), op("stdout", "write", MARKED), op("stdout", "flush", "")]);
    }

    #[test]
    fn withheld_warning_is_one_line_ending_in_a_newline() {
        let (_, log) = announced(&mut true, Fault::Clean, Fault::Clean);
        let warning = &log[0].2;
        assert_eq!(log[0].0, "stderr");
        assert!(warning.ends_with('\n'));
        assert_eq!(warning.matches('\n').count(), 1);
        assert_eq!(warning.lines().count(), 1);
    }

    #[test]
    fn unwithheld_recording_keeps_the_ready_line_unchanged_and_silent() {
        let (result, log) = announced(&mut false, Fault::Clean, Fault::Clean);
        assert_eq!(result, Ok(()));
        assert_eq!(log, [op("stdout", "write", READY), op("stdout", "flush", "")]);
    }

    #[test]
    fn withheld_warning_survives_a_failed_ready_write() {
        let (result, log) = announced(&mut true, Fault::Write, Fault::Clean);
        assert!(result.is_err());
        assert_eq!(log, [op("stderr", "write", UNVERIFIED), op("stderr", "flush", "")]);
    }

    #[test]
    fn failed_warning_write_still_writes_the_marked_ready_line() {
        let (result, log) = announced(&mut true, Fault::Clean, Fault::Write);
        assert_eq!(result, Ok(()));
        assert_eq!(log, [op("stdout", "write", MARKED), op("stdout", "flush", "")]);
    }

    #[test]
    fn failed_warning_flush_still_writes_the_marked_ready_line() {
        let (result, log) = announced(&mut true, Fault::Clean, Fault::Flush);
        assert_eq!(result, Ok(()));
        assert_eq!(log, [op("stderr", "write", UNVERIFIED), op("stdout", "write", MARKED), op("stdout", "flush", "")]);
    }

    #[test]
    fn metadata_only_recording_warns_once() {
        let mut withheld = true;
        let warnings: usize = (0..3).map(|_| announced(&mut withheld, Fault::Clean, Fault::Clean).1.iter().filter(|(stream, kind, _)| *stream == "stderr" && *kind == "write").count()).sum();
        assert_eq!(warnings, 1);
        assert!(!withheld);
    }

    #[test]
    fn a_receive_limit_warning_names_the_breached_dimension_in_one_line() {
        use crate::net::{
            Dimension, ReceiveLimit, RECEIVE_BYTES_LIMIT, RECEIVE_MESSAGES_LIMIT,
            RECEIVE_MESSAGE_LIMIT,
        };
        let warning = |dimension, limit| {
            receive_limit_warning(&ReceiveLimit {
                dimension,
                observed: limit + 1,
                limit,
            })
        };
        let prefix = "har-start: the recording ended because the browser connection reached its receive limit";
        assert_eq!(
            warning(Dimension::MessageSize, RECEIVE_MESSAGE_LIMIT),
            format!("{prefix} (12 MiB per message)\n")
        );
        assert_eq!(
            warning(Dimension::Messages, RECEIVE_MESSAGES_LIMIT),
            format!("{prefix} (150,000 messages)\n")
        );
        assert_eq!(
            warning(Dimension::Bytes, RECEIVE_BYTES_LIMIT),
            format!("{prefix} (128 MiB)\n")
        );
    }

    struct Browser(Rc<RefCell<(Vec<String>, std::collections::VecDeque<String>)>>);

    impl cdp::Transport for Browser {
        fn send_text(&mut self, sent: &str) -> Result<(), String> {
            let call: Value = serde_json::from_str(sent).unwrap();
            let method = text(&call, "method").to_string();
            let result = match method.as_str() {
                "Page.getFrameTree" => json!({"frameTree":{"frame":{"id":"F","loaderId":"L","url":"https://example.test/","securityOrigin":"https://example.test"}}}),
                "Network.getResponseBody" => json!({"body":"ordinary-body","base64Encoded":false}),
                _ => json!({}),
            };
            let mut state = self.0.borrow_mut();
            state.0.push(method);
            state.1.push_back(json!({"id":call["id"],"result":result}).to_string());
            Ok(())
        }

        fn recv_text(&mut self, _: Instant) -> Result<Option<String>, String> {
            Ok(self.0.borrow_mut().1.pop_front())
        }
    }

    fn recorded(embed: bool) -> (Vec<String>, Value) {
        let state = Rc::new(RefCell::new((Vec::new(), std::collections::VecDeque::new())));
        let mut cdp = crate::document_client::client(Box::new(Browser(Rc::clone(&state))), "S");
        let mut holder = Holder {
            files: Files { record: PathBuf::new(), stop: PathBuf::new() }, id: "rec-1".into(), target: "fixture-page".into(), session: Some("S".into()),
            path: PathBuf::new(), main_frame: "F".into(), seen: cdp.events().len(), paused: false, generation: 0, entries: Vec::new(), walls: Vec::new(),
            pending: BTreeMap::new(), failed: BTreeMap::new(), held: Vec::new(), denied: BTreeSet::new(), persisted: 0, announced: false, embed, withheld: false, minimal: false, credentials: false, filter: None,
        };
        let url = "https://example.test/form";
        let events = [
            json!({"method":"Network.requestWillBeSent","sessionId":"S","params":{"requestId":"R","loaderId":"L","frameId":"F","documentURL":"https://example.test/","type":"XHR","timestamp":1.0,"wallTime":1.0,"request":{"url":url,"method":"POST","headers":{"Content-Type":"text/plain"},"postData":"ordinary-post"}}}),
            json!({"method":"Network.responseReceived","sessionId":"S","params":{"requestId":"R","loaderId":"L","frameId":"F","type":"XHR","timestamp":1.5,"response":{"url":url,"status":200,"headers":{},"mimeType":"text/plain"}}}),
            json!({"method":"Network.loadingFinished","sessionId":"S","params":{"requestId":"R","timestamp":2.0,"encodedDataLength":13}}),
        ];
        state.borrow_mut().1.extend(events.iter().map(Value::to_string));
        drain(&mut cdp);
        let before = state.borrow().0.len();
        assert_eq!(holder.absorb(&mut cdp), Ok(false));
        assert_eq!(holder.entries.len(), 1);
        let sent = state.borrow().0[before..].to_vec();
        (sent, holder.entries.remove(0))
    }

    const BODY_READS: [&str; 3] = ["Network.getResponseBody", "Fetch.getResponseBody", "Network.getRequestPostData"];

    #[test]
    fn holder_without_embed_reads_no_body_and_writes_no_payload() {
        let (sent, entry) = recorded(false);
        assert!(sent.iter().all(|method| !BODY_READS.contains(&method.as_str())), "{sent:?}");
        assert_eq!(entry["request"]["url"], "https://example.test/form");
        assert!(entry["request"].get("postData").is_none());
        assert!(entry["response"]["content"].get("text").is_none());
        let written = entry.to_string();
        assert!(!written.contains("ordinary-post") && !written.contains("ordinary-body"));
    }

    #[test]
    fn holder_with_embed_reads_the_body_and_writes_the_payload() {
        let (sent, entry) = recorded(true);
        assert_eq!(sent.iter().filter(|method| BODY_READS.contains(&method.as_str())).collect::<Vec<_>>(), ["Network.getResponseBody"]);
        assert_eq!(entry["request"]["postData"], json!({"mimeType":"text/plain","text":"ordinary-post"}));
        assert_eq!(entry["response"]["content"]["text"], "ordinary-body");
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
    fn har_stop_after_a_dead_holder_cleans_the_stored_error_once() {
        struct Scratch(PathBuf);
        impl Drop for Scratch { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
        let scratch = Scratch(std::env::temp_dir().join(format!("slicc-har-ended-error-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos())));
        let root = scratch.0.join("session");
        let files = Files { record: root.join("record.har.json"), stop: root.join("record.har.stop") };
        let id = "rec-ended-error";
        let bounded = "a".repeat(262_144);
        let matching = "Could not complete https://ims-na1.adobelogin.com/p?code=SYNTH-ENDED\n";
        for (stored, expected) in [("disk full  \n", "disk full  \n"), (bounded.as_str(), bounded.as_str()), (matching, "HAR command failed")] {
            atomic_session(&files.record, &json!({"state":"recording","recordingId":id,"beat":now_ms()})).unwrap();
            let result = json!({"state":"stopped","event":"stopped","recordingId":id,"reason":"error","entries":0,"error":stored});
            atomic_session(&completion(&files, id), &result).unwrap();
            assert!(!inspect(&files.record).alive);
            let reply = ended(&files, id);
            let value: Value = serde_json::from_str(&reply.stdout).unwrap();
            assert_eq!(value["error"], json!(expected));
            assert_eq!(reply.stderr, format!("{expected}\n"));
            assert_eq!(reply.code, 1);
            assert!(!completion(&files, id).exists());
        }
        fs::remove_dir_all(&scratch.0).unwrap();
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

    #[cfg(unix)]
    #[test]
    fn a_failed_final_write_after_a_filtered_checkpoint_reports_the_entries_on_disk() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("slicc-har-filtered-{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("traffic.har");
        let guard = cdp_client::protected::Protected::default();
        let kept = json!({"request":{"url":"https://example.test/kept"},"response":{"_url":"https://example.test/kept"}});
        let omitted = json!({"request":{"url":"https://seven.sliccy.ai/omitted"},"response":{"_url":"https://seven.sliccy.ai/omitted"}});
        let mut entries = vec![kept.clone(), omitted, kept];
        let persisted = save(&path, &entries, &guard).unwrap();
        assert_eq!(persisted, 2);
        fs::set_permissions(&root, fs::Permissions::from_mode(0o555)).unwrap();
        let writable = fs::write(root.join("probe"), "").is_ok();
        entries.push(json!({"request":{"url":"https://example.test/late"},"response":{"_url":"https://example.test/late"}}));
        let failed = save(&path, &entries, &guard);
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        if writable { fs::remove_dir_all(root).unwrap(); return }
        let message = failed.unwrap_err();
        let stopped = concluded(json!({"event":"stopped","entries":entries.len()}), "stop", persisted, Some(&message));
        let on_disk = read(&path).unwrap()["log"]["entries"].as_array().unwrap().len();
        assert_eq!(stopped["entries"], json!(on_disk));
        assert_eq!(on_disk, 2);
        assert_eq!(stopped["reason"], "stop");
        assert_eq!(stopped["error"], json!(message.trim_end()));
        let reply = acknowledged(&stopped);
        assert_eq!(reply.code, 1);
        assert_eq!(reply.stderr, format!("{}\n", message.trim_end()));
        fs::remove_dir_all(root).unwrap();
    }

    const CONCLUDE_CHILD: &str = "SLICC_HAR_CONCLUDE_CHILD";
    const CONCLUDE_PAYLOAD: &str = "conclude-payload ";

    fn destroyed(event: &&Value) -> bool {
        event["method"] == "Target.targetDestroyed" && event["params"]["targetId"] == "fixture-page"
    }

    fn concluded_with_an_unread_destruction_after_the_limit() -> Value {
        let root = std::env::temp_dir().join(format!("slicc-har-conclude-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("traffic.har");
        let state = Rc::new(RefCell::new((Vec::new(), std::collections::VecDeque::new())));
        let mut cdp = crate::document_client::client(Box::new(Browser(Rc::clone(&state))), "S");
        cdp.limit_requests(2);
        let mut holder = Holder {
            files: Files { record: root.join("record.har.json"), stop: root.join("record.har.stop") }, id: "rec-1".into(), target: "fixture-page".into(), session: Some("S".into()),
            path: path.clone(), main_frame: "F".into(), seen: cdp.events().len(), paused: false, generation: 0, entries: Vec::new(), walls: Vec::new(),
            pending: BTreeMap::new(), failed: BTreeMap::new(), held: Vec::new(), denied: BTreeSet::new(), persisted: 0, announced: false, embed: false, withheld: false, minimal: false, credentials: false, filter: None,
        };
        let url = |id: &str| format!("https://example.test/api/{id}");
        let events = [
            json!({"method":"Network.requestWillBeSent","sessionId":"S","params":{"requestId":"R1","loaderId":"L","frameId":"F","documentURL":"https://example.test/","type":"XHR","timestamp":1.0,"wallTime":1.0,"request":{"url":url("R1"),"method":"GET","headers":{}}}}),
            json!({"method":"Network.responseReceived","sessionId":"S","params":{"requestId":"R1","loaderId":"L","frameId":"F","type":"XHR","timestamp":1.5,"response":{"url":url("R1"),"status":200,"headers":{},"mimeType":"text/plain"}}}),
            json!({"method":"Network.loadingFinished","sessionId":"S","params":{"requestId":"R1","timestamp":2.0,"encodedDataLength":1}}),
            json!({"method":"Network.requestWillBeSent","sessionId":"S","params":{"requestId":"R2","loaderId":"L","frameId":"F","documentURL":"https://example.test/","type":"XHR","timestamp":3.0,"wallTime":3.0,"request":{"url":url("R2"),"method":"GET","headers":{}}}}),
        ];
        state.borrow_mut().1.extend(events.iter().map(Value::to_string));
        drain(&mut cdp);
        assert!(cdp.request_limit_reached());
        assert_eq!(holder.absorb(&mut cdp), Ok(false));
        assert_eq!(holder.entries.len(), 1);
        assert_eq!(holder.seen, cdp.events().len());
        assert!(cdp.events().iter().any(|event| event["params"]["requestId"] == "R2"));
        assert!(state.borrow().1.is_empty());
        state.borrow_mut().1.push_back(json!({"method":"Target.targetDestroyed","params":{"targetId":"fixture-page"}}).to_string());
        let mut input: crate::holder_input::Input = Box::new(|| Err(mpsc::TryRecvError::Empty));
        let observed = holder.watch(&mut cdp, &Session::default(), "", &mut input);
        assert_eq!(observed, Ok("limit".to_string()));
        assert_eq!(state.borrow().1.len(), 1);
        assert!(!cdp.events().iter().any(|event| destroyed(&event)));
        holder
            .end_until(&mut cdp, observed, teardown_deadline(), |_| Ok(()))
            .unwrap();
        assert_eq!(cdp.events().iter().filter(destroyed).count(), 1);
        assert_eq!(holder.seen, cdp.events().len());
        let stopped = read(&completion(&holder.files, &holder.id)).unwrap();
        assert_eq!(stopped, json!({"event":"stopped","recordingId":"rec-1","tab":"fixture-page","path":path,"entries":1,"reason":"limit","state":"stopped"}));
        assert_eq!(read(&path).unwrap()["log"]["entries"].as_array().unwrap().len(), 1);
        fs::remove_dir_all(root).unwrap();
        stopped
    }

    #[test]
    fn a_destruction_unread_when_conclude_starts_with_the_limit_latched_keeps_reason_limit_one_warning_and_the_stopped_payload() {
        const NAME: &str = "har::tests::a_destruction_unread_when_conclude_starts_with_the_limit_latched_keeps_reason_limit_one_warning_and_the_stopped_payload";
        if std::env::var_os(CONCLUDE_CHILD).is_some() {
            println!("{CONCLUDE_PAYLOAD}{}", concluded_with_an_unread_destruction_after_the_limit());
            return;
        }
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
            .env(CONCLUDE_CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&child.stdout);
        let stderr = String::from_utf8_lossy(&child.stderr);
        assert!(child.status.success(), "{stdout}{stderr}");
        assert!(stdout.contains("test result: ok. 1 passed;"), "{stdout}");
        assert_eq!(stderr, limit_warning());
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
        let payload: Value = serde_json::from_str(stdout.lines().find_map(|line| line.split_once(CONCLUDE_PAYLOAD).map(|(_, rest)| rest)).unwrap()).unwrap();
        assert_eq!((&payload["event"], &payload["reason"], &payload["state"], &payload["entries"]), (&json!("stopped"), &json!("limit"), &json!("stopped"), &json!(1)));
        assert!(payload.get("error").is_none(), "{payload}");
    }

    fn oversized() -> Vec<u8> {
        let mut out = vec![0x81, 127];
        out.extend_from_slice(&(crate::net::RECEIVE_MESSAGE_LIMIT + 1).to_be_bytes());
        out
    }

    fn served(value: &Value) -> Vec<u8> {
        let payload = value.to_string().into_bytes();
        let mut out = vec![0x81];
        if payload.len() < 126 {
            out.push(payload.len() as u8);
        } else if payload.len() <= 0xffff {
            out.push(126);
            out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            out.push(127);
            out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        out.extend(payload);
        out
    }

    #[derive(Default)]
    struct Peer {
        inbound: Vec<u8>,
        out: std::collections::VecDeque<u8>,
        methods: Vec<String>,
        commands: Vec<Value>,
        eof: bool,
        answers: Vec<(String, Vec<u8>)>,
        shutdowns: usize,
        methods_at_shutdown: usize,
        reads_after_shutdown: usize,
        publication: Option<PathBuf>,
        events: Vec<&'static str>,
        body_timeout: Duration,
    }

    impl Peer {
        fn serve(&mut self) {
            loop {
                if self.inbound.len() < 2 { return }
                let (len, at) = match self.inbound[1] & 0x7f {
                    126 if self.inbound.len() >= 4 => (u16::from_be_bytes([self.inbound[2], self.inbound[3]]) as usize, 4),
                    127 if self.inbound.len() >= 10 => (u64::from_be_bytes(self.inbound[2..10].try_into().unwrap()) as usize, 10),
                    126 | 127 => return,
                    short => (short as usize, 2),
                };
                let start = at + if self.inbound[1] & 0x80 != 0 { 4 } else { 0 };
                if self.inbound.len() < start + len { return }
                let mut payload = self.inbound[start..start + len].to_vec();
                if start > at {
                    let key = self.inbound[at..start].to_vec();
                    for (index, byte) in payload.iter_mut().enumerate() { *byte ^= key[index & 3]; }
                }
                self.inbound.drain(..start + len);
                let call: Value = serde_json::from_slice(&payload).unwrap();
                let method = text(&call, "method").to_string();
                self.methods.push(method.clone());
                self.commands.push(call.clone());
                let answer = match self.answers.iter().position(|(name, _)| name == &method) {
                    Some(index) => self.answers.remove(index).1,
                    None => {
                        let result = match method.as_str() {
                            "Page.getFrameTree" => json!({"frameTree":{"frame":{"id":"F","loaderId":"L","url":"https://example.test/","securityOrigin":"https://example.test"}}}),
                            "Network.getResponseBody" => json!({"body":"ordinary-body","base64Encoded":false}),
                            _ => json!({}),
                        };
                        served(&json!({"id":call["id"],"result":result}))
                    }
                };
                self.out.extend(answer);
            }
        }
    }

    struct PeerWire(Rc<RefCell<Peer>>);

    impl io::Read for PeerWire {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut peer = self.0.borrow_mut();
            if peer.shutdowns > 0 { peer.reads_after_shutdown += 1; return Ok(0) }
            if peer.out.is_empty() && peer.eof { return Ok(0) }
            if peer.out.is_empty() { return Err(io::ErrorKind::WouldBlock.into()) }
            let n = buf.len().min(peer.out.len());
            for (slot, byte) in buf.iter_mut().zip(peer.out.drain(..n)) { *slot = byte; }
            Ok(n)
        }
    }

    impl Write for PeerWire {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let mut peer = self.0.borrow_mut();
            peer.inbound.extend_from_slice(bytes);
            peer.serve();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }

    impl crate::net::ReadWrite for PeerWire {
        fn set_nonblocking(&mut self, _: bool) -> io::Result<()> { Ok(()) }
        fn read_timeout(&self) -> io::Result<Option<Duration>> { Ok(None) }
        fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
            let mut peer = self.0.borrow_mut();
            if peer
                .methods
                .last()
                .is_some_and(|method| method == "Network.getResponseBody")
            {
                peer.body_timeout = peer.body_timeout.max(timeout.unwrap_or_default());
            }
            Ok(())
        }
        fn shutdown_both(&mut self) -> io::Result<()> {
            let mut peer = self.0.borrow_mut();
            assert!(!peer.publication.as_ref().is_some_and(|path| path.exists()));
            peer.events.push("shutdown");
            peer.shutdowns += 1;
            peer.methods_at_shutdown = peer.methods.len();
            Ok(())
        }
    }

    fn capped_client(answers: Vec<(&str, Vec<u8>)>) -> (Cdp, Rc<RefCell<Peer>>) {
        let peer = Rc::new(RefCell::new(Peer {
            answers: answers.into_iter().map(|(method, bytes)| (method.to_string(), bytes)).collect(),
            ..Peer::default()
        }));
        let budget = crate::net::ReceiveBudget::default();
        let capped = crate::net::capped_over(Box::new(PeerWire(Rc::clone(&peer))), budget.clone()).unwrap();
        (crate::document_client::client_with(Box::new(capped), "S", budget), peer)
    }

    struct Root(PathBuf);

    impl Drop for Root {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }

    fn scratch(name: &str) -> Root {
        let root = std::env::temp_dir().join(format!("slicc-har-{name}-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&root).unwrap();
        Root(root)
    }

    fn holding(root: &Path, cdp: &Cdp, embed: bool) -> Holder {
        Holder {
            files: Files { record: root.join("record.har.json"), stop: root.join("record.har.stop") }, id: "rec-1".into(), target: "fixture-page".into(), session: Some("S".into()),
            path: root.join("traffic.har"), main_frame: "F".into(), seen: cdp.events().len(), paused: false, generation: 0, entries: Vec::new(), walls: Vec::new(),
            pending: BTreeMap::new(), failed: BTreeMap::new(), held: Vec::new(), denied: BTreeSet::new(), persisted: 0, announced: false, embed, withheld: false, minimal: false, credentials: false, filter: None,
        }
    }

    fn exchange(id: &str) -> Vec<Value> {
        let url = format!("https://example.test/api/{id}");
        vec![
            json!({"method":"Network.requestWillBeSent","sessionId":"S","params":{"requestId":id,"loaderId":"L","frameId":"F","documentURL":"https://example.test/","type":"XHR","timestamp":1.0,"wallTime":1.0,"request":{"url":url,"method":"GET","headers":{}}}}),
            json!({"method":"Network.responseReceived","sessionId":"S","params":{"requestId":id,"loaderId":"L","frameId":"F","type":"XHR","timestamp":1.5,"response":{"url":url,"status":200,"headers":{},"mimeType":"text/plain"}}}),
            json!({"method":"Network.loadingFinished","sessionId":"S","params":{"requestId":id,"timestamp":2.0,"encodedDataLength":13}}),
        ]
    }

    fn queue(peer: &Rc<RefCell<Peer>>, events: &[Value]) {
        peer.borrow_mut().out.extend(events.iter().flat_map(served));
    }

    fn listener() -> (std::net::TcpListener, String) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(!(9222..=9229).contains(&port));
        listener.set_nonblocking(true).unwrap();
        (listener, format!("ws://127.0.0.1:{port}/devtools/browser/fixture"))
    }

    fn undialed(listener: &std::net::TcpListener) {
        match listener.accept() {
            Err(err) => assert_eq!(err.kind(), io::ErrorKind::WouldBlock),
            Ok((_, peer)) => panic!("a latched recording dialed {peer}"),
        }
    }

    const RECEIVE_CHILD: &str = "SLICC_HAR_RECEIVE_CHILD";

    fn in_child(name: &str, body: impl FnOnce() -> Value) -> Option<(Value, String)> {
        if std::env::var_os(RECEIVE_CHILD).is_some() {
            println!("{CONCLUDE_PAYLOAD}{}", body());
            return None;
        }
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("har::tests::{name}"), "--nocapture", "--test-threads=1"])
            .env(RECEIVE_CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&child.stdout);
        let stderr = String::from_utf8_lossy(&child.stderr).to_string();
        assert!(child.status.success(), "{stdout}{stderr}");
        assert!(stdout.contains("test result: ok. 1 passed;"), "{stdout}");
        let payload = serde_json::from_str(stdout.lines().find_map(|line| line.split_once(CONCLUDE_PAYLOAD).map(|(_, rest)| rest)).unwrap()).unwrap();
        Some((payload, stderr))
    }

    fn size_warning() -> String {
        receive_limit_warning(&crate::net::ReceiveLimit { dimension: crate::net::Dimension::MessageSize, observed: crate::net::RECEIVE_MESSAGE_LIMIT + 1, limit: crate::net::RECEIVE_MESSAGE_LIMIT })
    }

    fn published(holder: &mut Holder, cdp: &Cdp, reason: &str, captured: Result<(), String>) -> Value {
        let saved = holder.checkpoint(cdp);
        concluded(holder.status("stopped"), reason, holder.persisted, captured.and(saved).err().as_deref())
    }

    #[test]
    fn a_stop_marker_loses_to_a_latch_in_the_conclude_catch_up_which_records_the_queued_entry_without_its_body() {
        let Some((payload, stderr)) = in_child("a_stop_marker_loses_to_a_latch_in_the_conclude_catch_up_which_records_the_queued_entry_without_its_body", || {
            let root = scratch("stop-latch");
            let (mut cdp, peer) = capped_client(Vec::new());
            let mut holder = holding(&root.0, &cdp, true);
            queue(&peer, &exchange("NEXT"));
            peer.borrow_mut().out.extend(oversized());
            let (reason, captured, _) = holder.conclude(&mut cdp, Ok("stop".into()), teardown_deadline());
            assert_eq!((reason.as_str(), &captured), ("receive-limit", &Ok(())));
            assert_eq!(peer.borrow().shutdowns, 1);
            assert_eq!(peer.borrow().reads_after_shutdown, 0);
            assert!(!peer.borrow().methods.iter().any(|method| method == "Network.getResponseBody"));
            assert_eq!(holder.entries.len(), 1);
            assert_eq!(holder.entries[0]["request"]["url"], "https://example.test/api/NEXT");
            assert!(holder.entries[0]["response"]["content"].get("text").is_none());
            published(&mut holder, &cdp, &reason, captured)
        }) else { return };
        assert_eq!(stderr, size_warning());
        assert_eq!((&payload["reason"], &payload["entries"]), (&json!("receive-limit"), &json!(1)));
        assert!(payload.get("error").is_none(), "{payload}");
    }

    #[test]
    fn a_destruction_read_before_a_latch_that_refuses_the_body_read_keeps_reason_receive_limit_one_warning_and_a_metadata_only_entry() {
        let Some((payload, stderr)) = in_child("a_destruction_read_before_a_latch_that_refuses_the_body_read_keeps_reason_receive_limit_one_warning_and_a_metadata_only_entry", || {
            let root = scratch("destruction-latch");
            let mut answer = served(&json!({"method":"Target.targetDestroyed","params":{"targetId":"fixture-page"}}));
            answer.extend(oversized());
            let (mut cdp, peer) = capped_client(vec![("Network.getResponseBody", answer)]);
            let mut holder = holding(&root.0, &cdp, true);
            queue(&peer, &exchange("LAST"));
            let (reason, captured, _) = holder.conclude(&mut cdp, Ok("stop".into()), teardown_deadline());
            assert_eq!((reason.as_str(), &captured), ("receive-limit", &Ok(())));
            assert!(cdp.events().iter().any(|event| destroyed(&event)));
            assert_eq!(peer.borrow().methods.iter().filter(|method| *method == "Network.getResponseBody").count(), 1);
            assert_eq!(peer.borrow().methods_at_shutdown, peer.borrow().methods.len());
            assert_eq!(peer.borrow().reads_after_shutdown, 0);
            assert_eq!(holder.entries.len(), 1);
            assert_eq!(holder.entries[0]["response"]["status"], 200);
            assert!(holder.entries[0]["response"]["content"].get("text").is_none());
            published(&mut holder, &cdp, &reason, captured)
        }) else { return };
        assert_eq!(stderr, size_warning());
        assert_eq!((&payload["reason"], &payload["entries"]), (&json!("receive-limit"), &json!(1)));
        assert!(payload.get("error").is_none(), "{payload}");
    }

    #[test]
    fn a_peer_error_reply_that_carries_the_receive_limit_sentence_stays_a_capture_error_after_a_real_latch() {
        for message in [crate::net::RECEIVE_LIMITED.trim_end().to_string(), format!("upstream said {}", crate::net::RECEIVE_LIMITED.trim_end())] {
            let root = scratch("peer-sentence");
            let reply = served(&json!({"id":0,"error":{"code":-32000,"message":message}}));
            let (mut cdp, peer) = capped_client(vec![("Page.navigate", reply)]);
            let mut holder = holding(&root.0, &cdp, false);
            let observed = cdp.call("Page.navigate", json!({"url":"https://example.test/"}), Some("S")).map(|_| String::new());
            let error = observed.clone().unwrap_err();
            assert!(error.contains(crate::net::RECEIVE_LIMITED.trim_end()), "{error}");
            peer.borrow_mut().out.extend(oversized());
            drain(&mut cdp);
            assert!(cdp.receive_limit().is_some());
            assert!(!cdp.closed_by_receive_limit(&error));
            let (reason, captured, _) = holder.conclude(&mut cdp, observed, teardown_deadline());
            assert_eq!(reason, "receive-limit");
            assert_eq!(captured, Err(error.clone()));
            let stopped = published(&mut holder, &cdp, &reason, captured);
            assert_eq!(stopped["error"], json!(error.trim_end()));
            assert_eq!(acknowledged(&stopped).code, 1);
        }
    }

    #[test]
    fn the_exact_status_string_is_recognised_by_every_client_sharing_a_latched_budget_and_a_method_prefixed_copy_or_an_unlatched_budget_is_not() {
        let root = scratch("transport-status");
        let (mut cdp, peer) = capped_client(Vec::new());
        let restored = crate::document_client::client_with(Box::new(crate::net::capped_over(Box::new(PeerWire(Rc::new(RefCell::new(Peer::default())))), cdp.receive_budget().unwrap()).unwrap()), "S", cdp.receive_budget().unwrap());
        let mut holder = holding(&root.0, &cdp, false);
        assert!(!cdp.closed_by_receive_limit(crate::net::RECEIVE_LIMITED));
        peer.borrow_mut().out.extend(oversized());
        let observed = cdp.call("Page.navigate", json!({"url":"https://example.test/"}), Some("S")).map(|_| String::new());
        assert_eq!(observed, Err(crate::net::RECEIVE_LIMITED.to_string()));
        assert!(cdp.closed_by_receive_limit(crate::net::RECEIVE_LIMITED));
        assert!(!cdp.closed_by_receive_limit(&format!("Page.navigate: {}", crate::net::RECEIVE_LIMITED)));
        let (reason, captured, _) = holder.conclude(&mut cdp, observed.clone(), teardown_deadline());
        assert_eq!((reason.as_str(), captured), ("receive-limit", Ok(())));
        assert!(restored.receive_limit().is_some());
        assert!(restored.closed_by_receive_limit(crate::net::RECEIVE_LIMITED));
        assert!(!restored.closed_by_receive_limit(&format!("Target.getTargets: {}", crate::net::RECEIVE_LIMITED)));
        let (stranger, _) = capped_client(Vec::new());
        assert!(!stranger.closed_by_receive_limit(crate::net::RECEIVE_LIMITED));
    }

    #[test]
    fn a_latch_tripped_by_the_protected_target_cleanup_ends_the_watch_before_a_due_reattach_and_dials_nothing() {
        let root = scratch("protected-latch");
        let (listener, endpoint) = listener();
        let (mut cdp, peer) = capped_client(vec![("Target.detachFromTarget", Vec::new())]);
        cdp.protect_origins(&["https://private.example.test"]);
        queue(&peer, &[json!({"method":"Page.frameNavigated","sessionId":"S","params":{"type":"Navigation","frame":{"id":"F","loaderId":"L2","url":"https://private.example.test/","securityOrigin":"https://private.example.test","mimeType":"text/html"}}})]);
        drain(&mut cdp);
        assert!(cdp.content_blocked("S") || cdp.is_protected_target("fixture-page"));
        assert!(cdp.receive_limit().is_none());
        assert_eq!(peer.borrow().methods.iter().filter(|method| *method == "Target.detachFromTarget").count(), 1);
        peer.borrow_mut().out.extend(oversized());
        let mut holder = holding(&root.0, &cdp, false);
        let mut input: crate::holder_input::Input = Box::new(|| Err(mpsc::TryRecvError::Empty));
        let observed = holder.watch(&mut cdp, &Session::default(), &endpoint, &mut input);
        assert_eq!(observed, Ok("receive-limit".to_string()));
        assert!(holder.session.is_none());
        assert!(cdp.receive_limit().is_some());
        assert_eq!(peer.borrow().shutdowns, 1);
        assert_eq!(peer.borrow().methods_at_shutdown, peer.borrow().methods.len());
        undialed(&listener);
        let reattached = holder.reattach(&mut cdp, &Session::default(), &endpoint);
        assert_eq!(reattached, Err(crate::net::RECEIVE_LIMITED.to_string()));
        assert!(cdp.receive_limit().is_some());
        undialed(&listener);
    }

    include!("har/teardown_test.rs");
    include!("har/ending_status_test.rs");

    struct Upstream {
        url: String,
        eof: mpsc::Receiver<(usize, usize)>,
    }

    fn upstream() -> Upstream {
        let (listener, url) = listener();
        let (eof_tx, eof) = mpsc::channel();
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
                    Err(err) => panic!("{err}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                assert_eq!(io::Read::read(&mut socket, &mut byte).unwrap(), 1);
                head.push(byte[0]);
            }
            socket.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: x\r\n\r\n").unwrap();
            let mut peer = Peer { answers: vec![("Target.detachFromTarget".into(), oversized())], ..Peer::default() };
            let mut after = 0;
            let mut buf = [0u8; 4096];
            loop {
                let n = io::Read::read(&mut socket, &mut buf).unwrap();
                if n == 0 { break }
                if peer.answers.is_empty() { after += n; continue }
                peer.inbound.extend_from_slice(&buf[..n]);
                peer.serve();
                let out: Vec<u8> = peer.out.drain(..).collect();
                socket.write_all(&out).unwrap();
            }
            let _ = eof_tx.send((peer.methods.len(), after));
        });
        Upstream { url, eof }
    }

    #[test]
    fn a_latch_during_detach_closes_the_socket_at_once_as_seen_by_the_peer() {
        let upstream = upstream();
        let mut cdp = Cdp::connect_with(&upstream.url, crate::net::ReceiveBudget::default()).unwrap();
        cdp::detach_until(&mut cdp, "S", teardown_deadline());
        assert!(cdp.receive_limit().is_some());
        let (calls, after) = upstream.eof.recv_timeout(Duration::from_secs(30)).expect("the peer saw no close while the connection object was still alive");
        assert_eq!((calls, after), (1, 0));
        drop(cdp);
    }

}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}

fn number(value: &Value, key: &str) -> f64 {
    value[key].as_f64().filter(|value| value.is_finite()).unwrap_or(0.0)
}

fn ordinary(guard: &cdp_client::protected::Protected, value: &str) -> bool {
    !guard.url(value) && url::Url::parse(value).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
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

fn entry(cdp: &Cdp, pending: &Pending, body: Option<&Value>, credentials: bool, embed: bool, minimal: bool) -> Value {
    let request = &pending.request;
    let response = pending.response.as_ref().unwrap();
    let url = text(request, "url");
    let request_headers = headers(cdp, &request["headers"], url, credentials);
    let response_headers = headers(cdp, &response["headers"], text(response, "url"), credentials);
    let location = response_headers.iter().find(|header| text(header, "name").eq_ignore_ascii_case("location")).map(|header| text(header, "value")).unwrap_or("");
    let duration = ((pending.end - pending.timestamp) * 1000.0).max(0.0);
    let size = pending.size.unwrap_or_else(|| number(response, "encodedDataLength")).max(0.0);
    let mut content = json!({"size":size,"mimeType":response["mimeType"].as_str().unwrap_or("application/octet-stream")});
    if let Some(body) = body { content["text"] = json!(text(body, "body")); if body["base64Encoded"] == true { content["encoding"] = json!("base64"); } }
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
        "request":{"method":request["method"].as_str().unwrap_or("GET"),"url":url,"httpVersion":"HTTP/1.1","cookies":[],"headers":request_headers,"queryString":[],"headersSize":-1,"bodySize":-1},
        "response":{"status":response["status"].as_u64().unwrap_or(0),"statusText":text(response,"statusText"),"httpVersion":response["protocol"].as_str().unwrap_or("HTTP/1.1"),"cookies":[],"headers":response_headers,"content":content,"redirectURL":location,"headersSize":-1,"bodySize":size,"_url":text(response,"url")},
        "cache":{},"timings":timings
    });
    if embed {
        if let Some(post) = request["postData"].as_str() {
            let mime = request_headers.iter().find(|header| text(header,"name").eq_ignore_ascii_case("content-type")).map(|header| text(header,"value")).unwrap_or("application/octet-stream");
            entry["request"]["postData"] = json!({"mimeType":mime,"text":post});
            entry["request"]["bodySize"] = json!(post.len());
        }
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
    write_event(&mut io::stdout(), &event)
}

fn write_event(stdout: &mut impl Write, event: &Value) -> Result<(), String> {
    writeln!(stdout, "{event}").and_then(|_| stdout.flush()).map_err(|err| format!("har-start: {err}\n"))
}
