use super::*;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::atomic::{AtomicU64, Ordering};

fn recording_id(record: &Path) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = record
        .ancestors()
        .find_map(|ancestor| {
            let canonical = ancestor.canonicalize().ok()?;
            let rest = record.strip_prefix(ancestor).ok()?;
            Some(if rest.as_os_str().is_empty() {
                canonical
            } else {
                canonical.join(rest)
            })
        })
        .unwrap_or_else(|| record.to_owned());
    let clock = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let random = RandomState::new();
    let mut nonce = Vec::new();
    nonce.extend(clock.as_nanos().to_le_bytes());
    nonce.extend(random.hash_one(0u64).to_le_bytes());
    nonce.extend(random.hash_one(1u64).to_le_bytes());
    nonce.extend(NEXT.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    nonce.extend(path.as_os_str().as_encoded_bytes());
    format!(
        "rec-{}-{}",
        clock.as_millis(),
        &cdp_client::hash::sha256_hex(&nonce)[..12]
    )
}

fn destination(invocation: &Invocation, alias: bool, id: &str) -> Result<PathBuf, String> {
    if alias {
        return session::recording_har(id)
            .ok_or_else(|| "session: user config dir is not absolute\n".into());
    }
    let path = PathBuf::from(&invocation.positionals[0]);
    Ok(if path.is_absolute() {
        path
    } else {
        invocation
            .cwd
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default()
            .join(path)
    })
}

pub(super) enum SetupEnd {
    Stop(Option<String>),
    Failure(String),
}

impl From<String> for SetupEnd {
    fn from(message: String) -> Self {
        Self::Failure(message)
    }
}

fn release(files: &Files, id: &str) {
    if read(&files.record).is_some_and(|value| value["recordingId"] == id) {
        let _ = fs::remove_file(&files.record);
    }
    if fs::read_to_string(&files.stop).is_ok_and(|owner| owner == id) {
        let _ = fs::remove_file(&files.stop);
    }
}

pub(super) fn refused(
    cdp: &mut Cdp,
    session: Option<&str>,
    claim: Option<&Holder>,
    ending: SetupEnd,
    close_alias: impl FnOnce(&mut Cdp),
) -> Output {
    let deadline = cdp.begin_teardown(teardown_deadline());
    if let Some(session) = session {
        cdp.har_stop_until(session, deadline);
    }
    let forced = teardown_until(cdp, session, deadline, close_alias);
    let result = if cdp.receive_limit().is_some() && !claim.is_some_and(|holder| holder.announced) {
        Err(crate::net::RECEIVE_LIMITED.to_string())
    } else {
        match ending {
            SetupEnd::Failure(message) => Err(message),
            SetupEnd::Stop(tab) => {
                let holder = claim.expect("a setup stop requires a claim");
                let mut stopped = concluded(holder.status("stopped"), "stop", 0, None);
                stopped["tab"] = json!(tab);
                stopped["checkpointWritten"] = json!(false);
                if forced {
                    stopped["teardown"] = json!("forced");
                }
                let stored = atomic_session(&completion(&holder.files, &holder.id), &stopped);
                stored.and(emit(stopped))
            }
        }
    };
    if let Some(holder) = claim {
        release(&holder.files, &holder.id);
    }
    match result {
        Ok(()) => Output::ok(""),
        Err(message) => Output::err(message),
    }
}

pub(super) fn hold_inner(
    cdp: &mut Cdp,
    state: &mut Session,
    invocation: &Invocation,
    endpoint: &str,
    mut marker: impl FnMut(&Holder) -> bool,
) -> Output {
    let unclaimed =
        |cdp: &mut Cdp, message: String| refused(cdp, None, None, message.into(), |_| {});
    let filter = match FilterSet::parse(invocation) {
        Ok(filter) => filter,
        Err(message) => return unclaimed(cdp, message.into()),
    };
    let files = match files(invocation) {
        Ok(files) => files,
        Err(message) => return unclaimed(cdp, message),
    };
    let previous = read(&files.record);
    if previous.as_ref().is_some_and(|value| recent(&files, value)) {
        return unclaimed(cdp, ALREADY.into());
    }
    let id = recording_id(&files.record);
    let alias = invocation.command.as_deref() == Some("record");
    let path = match destination(invocation, alias, &id) {
        Ok(path) => path,
        Err(message) => return unclaimed(cdp, message),
    };
    let _lease = match Lease::claim(
        &files.record,
        read(&files.record).is_some_and(|value| recent(&files, &value)),
    ) {
        Ok(lease) => lease,
        Err(message) => return unclaimed(cdp, message),
    };
    if let Some(stale) = previous.filter(|value| value["state"] == "starting" && !live(value)) {
        if let Some(old) = stale["recordingId"].as_str() {
            release(&files, old);
        }
    }
    let mut holder = Holder::new(files, id, path, invocation, filter);
    let mut created = None;
    let mut sample = |holder: &Holder, cdp: &Cdp| {
        latched(Ok(()), cdp)?;
        if marker(holder) {
            let tab = if holder.target.is_empty() {
                invocation.flags.get("tab").filter(|_| !alias).cloned()
            } else {
                Some(holder.target.clone())
            };
            return Err(SetupEnd::Stop(tab));
        }
        Ok(())
    };
    let setup = (|| {
        holder.starting()?;
        sample(&holder, cdp)?;
        holder.target = if alias {
            browser::create_target_tracking(cdp, state, "about:blank", true, |target| {
                created = Some(target.to_owned())
            })?
            .id
        } else {
            let pages = browser::list_pages(cdp)?;
            resolve_target(cdp, invocation, state, &pages, false)?
        };
        holder.boundary(cdp, &mut sample)?;
        holder.session = Some(guard_attach(cdp, state, &holder.target)?);
        holder.boundary(cdp, &mut sample)?;
        enable(cdp, holder.session.as_deref().unwrap())?;
        holder.boundary(cdp, &mut sample)?;
        holder.seen = cdp.events().len();
        holder.paused = holder.verify(cdp).is_none();
        holder.boundary(cdp, &mut sample)?;
        Ok::<(), SetupEnd>(())
    })();
    let setup = setup.and_then(|()| holder.boundary(cdp, &mut sample));
    let keep_selection_before_start = setup.is_err();
    let input = setup.and_then(|()| Ok(holder.start(cdp)?));
    let output = match input {
        Ok(input) => {
            let url = invocation
                .positionals
                .first()
                .filter(|_| alias)
                .map(String::as_str);
            match holder.capture(cdp, state, endpoint, url, input) {
                Ok(()) => Output::ok(""),
                Err(message) => Output::err(message),
            }
        }
        Err(ending) => {
            let output = refused(
                cdp,
                holder.session.as_deref(),
                Some(&holder),
                ending,
                |cdp| {
                    if let Some(target) = &created {
                        let _ = browser::close_target(cdp, target);
                        state.owned.retain(|owned| owned != target);
                        state.forget_opened(target);
                        state.created_blanks.remove(target);
                    }
                },
            );
            let keep_cleaned_alias_state = alias;
            if keep_cleaned_alias_state || keep_selection_before_start {
                return output;
            }
            output
        }
    };
    let mut latest = session::load_in(state.session_name.as_deref(), state.cwd.as_deref());
    latest.endpoint = state.endpoint.clone();
    latest.provenance = state.provenance.clone();
    latest.current = Some(holder.target.clone());
    if alias {
        latest.browser_key = state.browser_key.clone();
        session::note_owned(&mut latest, &holder.target);
        if let Some(proof) = state.created_blanks.get(&holder.target) {
            latest.created_blanks.insert(holder.target, proof.clone());
        }
    }
    *state = latest;
    output
}

impl Holder {
    fn new(
        files: Files,
        id: String,
        path: PathBuf,
        invocation: &Invocation,
        filter: FilterSet,
    ) -> Self {
        let (embed, withheld) = production_mode(invocation);
        Self {
            files,
            id,
            target: String::new(),
            session: None,
            path,
            main_frame: String::new(),
            seen: 0,
            paused: true,
            navigations: 0,
            periodic: PeriodicCheck::Inactive,
            entries: Vec::new(),
            walls: Vec::new(),
            pending: BTreeMap::new(),
            failed: BTreeMap::new(),
            held: Vec::new(),
            denied: BTreeSet::new(),
            persisted: 0,
            announced: false,
            embed,
            withheld,
            minimal: invocation
                .flags
                .get("mode")
                .is_some_and(|value| value == "minimal"),
            credentials: invocation
                .flags
                .get("include-credentials")
                .is_some_and(|value| value == "true"),
            filter,
        }
    }

    pub(super) fn stop_requested(&self) -> bool {
        fs::read_to_string(&self.files.stop).is_ok_and(|id| id == self.id)
    }

    fn starting(&self) -> Result<(), String> {
        atomic_session(
            &self.files.record,
            &json!({"state":"starting","recordingId":self.id,"beat":now_ms(),"path":self.path}),
        )
    }

    fn boundary(
        &self,
        cdp: &Cdp,
        sample: &mut impl FnMut(&Holder, &Cdp) -> Result<(), SetupEnd>,
    ) -> Result<(), SetupEnd> {
        sample(self, cdp)?;
        Ok(self.starting()?)
    }
}
