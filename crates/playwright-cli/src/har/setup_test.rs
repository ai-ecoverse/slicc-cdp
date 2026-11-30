fn invocation_at(root: &Path) -> Invocation {
    let mut invocation = parsed(&["har-start", "traffic.har"]);
    invocation.cwd = Some(root.to_owned());
    invocation
}

struct Listing(Browser);

impl cdp::Transport for Listing {
    fn send_text(&mut self, sent: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(sent).unwrap();
        if call["method"] == "Target.getTargets" {
            let mut backend = self.0 .0.borrow_mut();
            backend.0.push("Target.getTargets".into());
            backend.1.push_back(json!({"id":call["id"],"result":{"targetInfos":[{"targetId":"fixture-page","type":"page","url":"https://example.test/"}]}}).to_string());
            return Ok(());
        }
        self.0.send_text(sent)
    }

    fn recv_text(&mut self, deadline: Instant) -> Result<Option<String>, String> {
        self.0.recv_text(deadline)
    }
}

#[test]
fn setup_stop_at_each_boundary() {
    const NAME: &str = "har::tests::setup_stop_at_each_boundary";
    if std::env::var_os(RECEIVE_CHILD).is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
            .env(RECEIVE_CHILD, "1")
            .output()
            .unwrap();
        let out = String::from_utf8(child.stdout).unwrap();
        assert!(
            child.status.success(),
            "{out} {}",
            String::from_utf8_lossy(&child.stderr)
        );
        let events: Vec<Value> = out
            .lines()
            .filter_map(|line| serde_json::from_str(line.get(line.find('{')?..)?).ok())
            .collect();
        assert_eq!(events.len(), 7, "{out}");
        assert!(events
            .iter()
            .all(|event| event["event"] == "stopped" && event["checkpointWritten"] == false));
        return;
    }
    for (k, tab) in [
        (1, None),
        (1, Some("requested")),
        (2, None),
        (3, None),
        (4, None),
        (5, None),
        (6, None),
    ] {
        let root = scratch("boundary");
        let mut invocation = invocation_at(&root.0);
        if let Some(tab) = tab {
            invocation.flags.insert("tab".into(), tab.into());
        }
        let destination = root.0.join("traffic.har");
        fs::write(&destination, b"original").unwrap();
        let backend = Rc::new(RefCell::new(Default::default()));
        let wire = crate::document_client::scripted(
            Box::new(Listing(Browser(backend.clone()))),
            "S",
            false,
        );
        let mut cdp = Cdp::from_transport(wire);
        let mut stopper = None;
        let mut stop = invocation.clone();
        stop.command = Some("har-stop".into());
        stop.positionals.clear();
        let mut boundary = 0;
        let result = hold_inner(
            &mut cdp,
            &mut Session::default(),
            &invocation,
            "",
            |holder| {
                boundary += 1;
                assert!(boundary <= k, "missed boundary {k}");
                let record = read(&holder.files.record).unwrap();
                assert_eq!(record["state"], "starting");
                assert_eq!(record["path"], json!(holder.path));
                assert_eq!(record["recordingId"], holder.id);
                assert!(recent(&holder.files, &record));
                assert!(inspect(&holder.files.record).alive);
                assert_eq!(holder.target.is_empty(), boundary == 1);
                assert_eq!(holder.session.is_some(), boundary >= 3);
                let commands = &backend.borrow().0;
                assert_eq!(
                    commands.iter().any(|m| m == "Target.setAutoAttach"),
                    boundary >= 4
                );
                assert_eq!(!holder.main_frame.is_empty(), boundary >= 5);
                if boundary == k {
                    #[cfg(unix)]
                    if k == 3 {
                        let mut stale = record.clone();
                        stale["beat"] = json!(0);
                        atomic_session(&holder.files.record, &stale).unwrap();
                        fs::File::open(holder.files.record.with_extension("lock"))
                            .unwrap()
                            .set_modified(UNIX_EPOCH + Duration::from_secs(1))
                            .unwrap();
                    }
                    let request = stop.clone();
                    let worker = std::thread::spawn(move || stop_inner(&request));
                    let until = Instant::now() + Duration::from_secs(10);
                    while fs::read_to_string(&holder.files.stop).ok().as_ref() != Some(&holder.id) {
                        assert!(
                            !worker.is_finished() && Instant::now() < until,
                            "no marker at {k}"
                        );
                        std::thread::yield_now();
                    }
                    stopper = Some(worker);
                } else if boundary >= 2 {
                    let mut stale = record;
                    stale["beat"] = json!(0);
                    atomic_session(&holder.files.record, &stale).unwrap();
                }
                holder.stop_requested()
            },
        );
        assert_eq!(
            (result.code, result.stderr.as_str()),
            (0, ""),
            "boundary {k}"
        );
        let ack = stopper.unwrap().join().unwrap();
        assert_eq!((ack.code, ack.stderr.as_str()), (0, ""));
        let event: Value = serde_json::from_str(&ack.stdout).unwrap();
        let id = event["recordingId"].as_str().unwrap();
        let parts: Vec<_> = id.split('-').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], "rec");
        assert!(parts[1].parse::<u64>().is_ok());
        assert!(parts[2].len() == 12 && u64::from_str_radix(parts[2], 16).is_ok());
        assert_eq!(
            event,
            json!({"event":"stopped","state":"stopped","recordingId":id,"reason":"stop","tab":if k == 1 { tab } else { Some("fixture-page") },"entries":0,"checkpointWritten":false,"path":destination})
        );
        assert_eq!(fs::read(&destination).unwrap(), b"original");
        let files = files(&invocation).unwrap();
        assert!(
            !files.record.exists()
                && !files.stop.exists()
                && !files.record.with_extension("lock").exists()
        );
    }
}

fn setup_client() -> Cdp {
    Cdp::from_transport(crate::document_client::scripted(
        Box::new(Listing(Browser(Default::default()))),
        "S",
        false,
    ))
}

struct SetupFile(PathBuf);

impl Drop for SetupFile {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.0) {
            if error.kind() != io::ErrorKind::NotFound && !std::thread::panicking() {
                panic!("remove {}: {error}", self.0.display());
            }
        }
    }
}

#[test]
fn setup_checkpoint_failure_releases_its_claim_and_selects_the_existing_target() {
    let root = scratch("checkpoint-failure");
    let _session = SetupFile(session::storage_path(&root.0).unwrap());
    let invocation = invocation_at(&root.0);
    fs::create_dir(root.0.join("traffic.har")).unwrap();
    let files = files(&invocation).unwrap();
    let mut state = Session {
        cwd: invocation.cwd.clone(),
        ..Default::default()
    };
    let mut id = None;
    let out = hold_inner(&mut setup_client(), &mut state, &invocation, "", |holder| {
        id = Some(holder.id.clone());
        false
    });
    assert_eq!(out.code, 1);
    assert!(out.stderr.contains("session:"), "{out:?}");
    assert!(!files.record.exists() && !files.record.with_extension("lock").exists());
    assert!(!completion(&files, &id.unwrap()).exists());
    session::save(&state).unwrap();
    let saved = session::load_in(None, invocation.cwd.as_deref());
    assert_eq!(saved.current.as_deref(), Some("fixture-page"));
    assert!(saved.owned.is_empty() && saved.created_blanks.is_empty());
}

#[test]
fn setup_first_record_stop_has_no_requested_tab() {
    let root = scratch("uncreated");
    let _session = SetupFile(session::storage_path(&root.0).unwrap());
    let mut invocation = invocation_at(&root.0);
    invocation.command = Some("record".into());
    invocation.positionals.clear();
    invocation.flags.insert("tab".into(), "unused".into());
    let mut done = None;
    let out = hold_inner(
        &mut setup_client(),
        &mut Session::default(),
        &invocation,
        "",
        |holder| {
            done = Some(SetupFile(completion(&holder.files, &holder.id)));
            fs::write(&holder.files.stop, &holder.id).unwrap();
            holder.stop_requested()
        },
    );
    assert_eq!(out.code, 0, "{out:?}");
    let done = done.unwrap();
    let stopped = read(&done.0).unwrap();
    assert_eq!(stopped.get("tab"), Some(&Value::Null));
    assert_eq!(stopped["checkpointWritten"], false);
}

#[test]
fn setup_abort_at_an_expired_deadline_publishes_forced_without_a_checkpoint() {
    let root = scratch("forced-abort");
    let (mut cdp, _) = capped_client(Vec::new());
    let holder = holding(&root.0, &cdp, false);
    cdp.begin_teardown(Instant::now());
    let out = setup::refused(
        &mut cdp,
        Some("S"),
        Some(&holder),
        setup::SetupEnd::Stop(Some(holder.target.clone())),
        |_| {},
    );
    assert_eq!(out.code, 0, "{out:?}");
    let stopped = read(&completion(&holder.files, &holder.id)).unwrap();
    assert_eq!(stopped["event"], "stopped");
    assert_eq!(stopped["teardown"], "forced");
    assert_eq!(stopped["checkpointWritten"], false);
    assert!(!holder.path.exists());
}

#[test]
fn setup_fails_closed_at_each_starting_write() {
    for failed in [0, 2, 3, 4, 5, 6] {
        let root = scratch("failed-beat");
        let invocation = invocation_at(&root.0);
        let files = files(&invocation).unwrap();
        if failed == 0 {
            fs::create_dir_all(&files.record).unwrap();
        }
        let mut boundary = 0;
        let out = hold_inner(
            &mut setup_client(),
            &mut Session::default(),
            &invocation,
            "",
            |holder| {
                boundary += 1;
                if boundary == failed {
                    fs::remove_file(&holder.files.record).unwrap();
                    fs::create_dir(&holder.files.record).unwrap();
                }
                false
            },
        );
        assert_eq!(out.code, 1, "{out:?}");
        assert!(out.stderr.contains("session:"));
        assert_eq!(boundary, failed);
        assert!(files.record.is_dir());
        assert!(
            !root.0.join("traffic.har").exists() && !files.record.with_extension("lock").exists()
        );
        fs::remove_dir(files.record).unwrap();
    }
    let root = scratch("failed-recording-beat");
    let (cdp, _) = capped_client(Vec::new());
    let mut holder = holding(&root.0, &cdp, false);
    fs::create_dir(&holder.files.record).unwrap();
    assert!(holder.start(&cdp).err().unwrap().contains("session:"));
    assert!(!holder.path.exists() && !holder.announced);
}

#[test]
fn setup_marker_is_exact_and_read_only() {
    let root = scratch("marker");
    let (cdp, _) = capped_client(Vec::new());
    let holder = holding(&root.0, &cdp, false);
    let marker = &holder.files.stop;
    assert!(!holder.stop_requested());
    fs::create_dir(marker).unwrap();
    assert!(!holder.stop_requested());
    fs::remove_dir(marker).unwrap();
    for bytes in [
        b"".as_slice(),
        b"stranger",
        &[255],
        b"rec-1\n",
        holder.id.as_bytes(),
    ] {
        fs::write(marker, bytes).unwrap();
        assert_eq!(holder.stop_requested(), bytes == holder.id.as_bytes());
        assert_eq!(fs::read(marker).unwrap(), bytes);
    }
}

#[test]
fn setup_receive_limit_in_abort_cleanup_refuses_without_publication() {
    let root = scratch("abort-latch");
    let (mut cdp, _) = capped_client(vec![("Fetch.disable", oversized())]);
    let holder = holding(&root.0, &cdp, false);
    fs::write(&holder.path, "original").unwrap();
    atomic_session(&holder.files.record, &json!({"recordingId":holder.id})).unwrap();
    fs::write(&holder.files.stop, &holder.id).unwrap();
    assert!(cdp.receive_limit().is_none());
    let out = setup::refused(
        &mut cdp,
        Some("S"),
        Some(&holder),
        setup::SetupEnd::Stop(Some(holder.target.clone())),
        |_| {},
    );
    assert_eq!(
        (out.code, out.stderr.as_str(), out.stdout.as_str()),
        (1, crate::net::RECEIVE_LIMITED, "")
    );
    assert!(cdp.receive_limit().is_some());
    assert_eq!(fs::read(&holder.path).unwrap(), b"original");
    assert!(!completion(&holder.files, &holder.id).exists());
    assert!(!holder.files.record.exists() && !holder.files.stop.exists());
}

#[cfg(unix)]
#[test]
fn setup_stale_starting_requires_a_dead_owner_for_stop_and_reclaim() {
    for (held, stop) in [(false, true), (false, false), (true, false)] {
        let root = scratch("stale-setup");
        let invocation = invocation_at(&root.0);
        let files = files(&invocation).unwrap();
        let lock = files.record.with_extension("lock");
        let lease = held.then(|| Lease::claim(&files.record, false).unwrap());
        if !held {
            fs::create_dir_all(&lock).unwrap();
            fs::write(lock.join("owner"), "dead").unwrap();
        }
        fs::File::open(&lock)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(1))
            .unwrap();
        let old = json!({"state":"starting","recordingId":"old","beat":1,"path":"old.har"});
        atomic_session(&files.record, &old).unwrap();
        fs::write(&files.stop, "old").unwrap();
        let backend = Rc::new(RefCell::new(Default::default()));
        if stop {
            let mut request = invocation.clone();
            request.command = Some("har-stop".into());
            request.positionals.clear();
            assert_eq!(stop_inner(&request).stderr, NONE);
        } else {
            let mut cdp = Cdp::from_transport(Box::new(Browser(backend.clone())));
            let result = hold_inner(
                &mut cdp,
                &mut Session::default(),
                &invocation,
                "",
                Holder::stop_requested,
            );
            assert_eq!(result.code, 1);
            if held {
                assert_eq!(result.stderr, ALREADY);
            } else {
                assert!(result.stderr.contains("--tab"), "{result:?}");
            }
            assert_eq!(backend.borrow().0.is_empty(), held);
        }
        if held {
            assert_eq!(read(&files.record), Some(old));
            assert_eq!(fs::read(&files.stop).unwrap(), b"old");
            assert!(inspect(&files.record).alive);
        } else {
            assert!(!files.record.exists() && !files.stop.exists() && !lock.exists());
        }
        drop(lease);
    }
}

#[test]
fn setup_aborting_claim_preserves_foreign_or_unreadable_state() {
    for record in [b"{\"recordingId\":\"other\"}".as_slice(), &[255]] {
        let root = scratch("abort-owner");
        let invocation = invocation_at(&root.0);
        let files = files(&invocation).unwrap();
        let lock = files.record.with_extension("lock");
        let mut done = None;
        let backend = Rc::new(RefCell::new(Default::default()));
        let mut cdp = Cdp::from_transport(Box::new(Browser(backend.clone())));
        let result = hold_inner(
            &mut cdp,
            &mut Session::default(),
            &invocation,
            "",
            |holder| {
                done = Some(completion(&holder.files, &holder.id));
                fs::write(&holder.files.record, record).unwrap();
                fs::write(&holder.files.stop, &holder.id).unwrap();
                holder.stop_requested()
            },
        );
        assert_eq!(result.code, 0, "{result:?}");
        assert!(backend.borrow().0.is_empty());
        assert_eq!(fs::read(&files.record).unwrap(), record);
        assert!(!files.stop.exists() && !lock.exists());
        fs::remove_file(done.take().unwrap()).unwrap();
        fs::remove_file(files.record).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn setup_refusal_leaves_a_successors_lock_and_marker() {
    let root = scratch("foreign-lease");
    let invocation = invocation_at(&root.0);
    let files = files(&invocation).unwrap();
    let lock = files.record.with_extension("lock");
    let backend = Rc::new(RefCell::new(Default::default()));
    let mut cdp = Cdp::from_transport(Box::new(Browser(backend)));
    let out = hold_inner(
        &mut cdp,
        &mut Session::default(),
        &invocation,
        "",
        |holder| {
            let lock = holder.files.record.with_extension("lock");
            fs::rename(&lock, lock.with_extension("displaced")).unwrap();
            fs::create_dir(&lock).unwrap();
            fs::write(lock.join("owner"), "successor").unwrap();
            fs::write(&holder.files.stop, "different-id").unwrap();
            holder.stop_requested()
        },
    );
    assert_eq!(out.code, 1);
    assert!(!files.record.exists());
    assert_eq!(fs::read(&files.stop).unwrap(), b"different-id");
    assert_eq!(fs::read(lock.join("owner")).unwrap(), b"successor");
    fs::remove_dir_all(lock.with_extension("displaced")).unwrap();
    fs::remove_dir_all(lock).unwrap();
    fs::remove_file(files.stop).unwrap();
}
