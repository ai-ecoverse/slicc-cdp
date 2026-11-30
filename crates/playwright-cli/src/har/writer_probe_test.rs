mod platform_har {
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Read, Write};
    use std::path::Path;
    use std::process::{Command, ExitStatus, Stdio};
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    fn escaped(value: &str) -> String {
        let mut out = String::new();
        for byte in value.bytes() {
            if byte.is_ascii_graphic() && byte != b'%' {
                out.push(char::from(byte));
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        out
    }

    const COMMAND_LIMIT: Duration = Duration::from_secs(30);
    const DRAIN_LIMIT: Duration = Duration::from_secs(2);
    const P5_BUDGET: Duration = Duration::from_secs(if cfg!(windows) { 90 } else { 120 });

    enum Ran {
        Done(ExitStatus, Option<Vec<u8>>, Option<Vec<u8>>),
        Killed {
            killed: bool,
            reaped: bool,
            drained: bool,
        },
    }

    fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> io::Result<mpsc::Receiver<Vec<u8>>> {
        let (tx, rx) = mpsc::channel();
        if let Some(mut pipe) = pipe {
            thread::Builder::new()
                .name("har-writer-probe-drain".into())
                .spawn(move || {
                    let mut buf = Vec::new();
                    let _ = pipe.read_to_end(&mut buf);
                    let _ = tx.send(buf);
                })?;
        }
        Ok(rx)
    }

    fn collect(rx: &mpsc::Receiver<Vec<u8>>, until: Instant) -> Option<Vec<u8>> {
        rx.recv_timeout(until.saturating_duration_since(Instant::now()))
            .ok()
    }

    fn run(tool: &str, args: &[&str], dir: &Path, limit: Duration) -> io::Result<Ran> {
        let mut child = Command::new(tool)
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let pipes =
            drain(child.stdout.take()).and_then(|out| Ok((out, drain(child.stderr.take())?)));
        let (out, err) = match pipes {
            Ok(pipes) => pipes,
            Err(e) => {
                let _ = child.kill();
                let _ = child.try_wait();
                return Err(e);
            }
        };
        let deadline = Instant::now() + limit;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                result => {
                    let killed = child.kill().is_ok();
                    let until = Instant::now() + DRAIN_LIMIT;
                    let reaped = loop {
                        match child.try_wait() {
                            Ok(Some(_)) => break true,
                            Ok(None) if Instant::now() < until => {
                                thread::sleep(Duration::from_millis(10))
                            }
                            _ => break false,
                        }
                    };
                    let drained = collect(&out, until).is_some() & collect(&err, until).is_some();
                    return result.map(|_| Ran::Killed {
                        killed,
                        reaped,
                        drained,
                    });
                }
            }
        };
        let until = Instant::now() + DRAIN_LIMIT;
        Ok(Ran::Done(
            status,
            collect(&out, until),
            collect(&err, until),
        ))
    }

    struct Probe<'a> {
        id: &'static str,
        site: &'a str,
        dir: &'a Path,
    }

    impl Probe<'_> {
        fn fact(&self, fields: &str) {
            println!("HAR-WRITER-PROBE {} site={} {fields}", self.id, self.site);
        }

        fn unresolved(&self, key: &str, why: impl std::fmt::Display) {
            println!(
                "HAR-WRITER-PROBE {} unresolved {key}={} site={}",
                self.id,
                escaped(&why.to_string()),
                self.site
            );
        }

        fn absent(&self, tool: &str) {
            println!(
                "HAR-WRITER-PROBE {} absent {tool} site={}",
                self.id, self.site
            );
        }

        fn attempt<T>(&self, key: &str, work: impl FnOnce() -> io::Result<T>) -> Option<T> {
            match work() {
                Ok(value) => Some(value),
                Err(err) => {
                    self.unresolved(key, err);
                    None
                }
            }
        }

        fn command(&self, key: &str, tool: &str, args: &[&str], dir: &Path) -> Option<String> {
            match run(tool, args, dir, COMMAND_LIMIT) {
                Ok(Ran::Done(status, Some(stdout), _)) if status.success() => Some(
                    String::from_utf8_lossy(&stdout)
                        .trim()
                        .lines()
                        .map(str::trim)
                        .collect::<Vec<_>>()
                        .join(";"),
                ),
                Ok(Ran::Done(status, None, _)) if status.success() => {
                    self.unresolved(key, "stdout held open past exit");
                    None
                }
                Ok(Ran::Done(status, _, stderr)) => {
                    self.unresolved(
                        key,
                        format!(
                            "{status}: {}",
                            String::from_utf8_lossy(stderr.as_deref().unwrap_or_default()).trim()
                        ),
                    );
                    None
                }
                Ok(Ran::Killed {
                    killed,
                    reaped,
                    drained,
                }) => {
                    println!(
                        "HAR-WRITER-PROBE {} unresolved tool={} timeout key={} limit_s={} killed={killed} reaped={reaped} drained={drained} site={}",
                        self.id,
                        escaped(tool),
                        escaped(key),
                        COMMAND_LIMIT.as_secs(),
                        self.site
                    );
                    None
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    self.absent(tool);
                    None
                }
                Err(err) => {
                    self.unresolved(key, err);
                    None
                }
            }
        }

        fn filesystem(&self) {
            #[cfg(target_os = "linux")]
            let fs = self.command("fs", "stat", &["-f", "-c", "%T", "."], self.dir);
            #[cfg(target_os = "macos")]
            let fs = self.command(
                "fs",
                "node",
                &["-p", "require('node:fs').statfsSync('.').type"],
                self.dir,
            );
            #[cfg(windows)]
            let fs = self.command(
                "fs",
                "powershell",
                &[
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "(Get-Volume -FilePath (Get-Item .).FullName -ErrorAction Stop).FileSystemType",
                ],
                self.dir,
            );
            #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
            let fs: Option<String> = None;
            if let Some(fs) = fs {
                self.fact(&format!("fs={}", escaped(&fs)));
            }
        }
    }

    fn exclusive(path: &Path) -> io::Result<File> {
        let mut options = OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
            #[cfg(target_os = "linux")]
            options.custom_flags(libc::O_CLOEXEC);
        }
        options.write(true).create_new(true).open(path)
    }

    fn dirsync(dir: &Path) -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x02000000;
            options.write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        }
        options.open(dir)?.sync_all()
    }

    fn timings(
        p: &Probe,
        entries: usize,
        entry_bytes: usize,
        body: &[u8],
        sync: &str,
        start: Instant,
        done: &mut usize,
    ) -> io::Result<bool> {
        let dir = p.dir.join(format!("{sync}-{entries}-{entry_bytes}"));
        fs::create_dir(&dir)?;
        let stage = dir.join("stage");
        let dest = dir.join("dest");
        exclusive(&dest)?;
        let mut times = [Duration::ZERO; 30];
        for time in &mut times {
            if start.elapsed() >= P5_BUDGET {
                return Ok(false);
            }
            let begin = Instant::now();
            let mut file = exclusive(&stage)?;
            file.write_all(body)?;
            if sync != "none" {
                file.sync_all()?;
            }
            drop(file);
            fs::rename(&stage, &dest)?;
            if sync == "file+dir" {
                dirsync(&dir)?;
            }
            *time = begin.elapsed();
            *done += 1;
        }
        times.sort_unstable();
        let ms = |rank: usize| times[rank - 1].as_secs_f64() * 1000.0;
        p.fact(&format!(
            "entries={entries} entry_bytes={entry_bytes} bytes={} sync={sync} n=30 p50_ms={:.3} p95_ms={:.3} max_ms={:.3}",
            body.len(),
            ms(15),
            ms(29),
            ms(30)
        ));
        fs::remove_file(dest)?;
        Ok(true)
    }

    fn p5(p: &Probe) {
        let start = Instant::now();
        let mut done = 0;
        let directory_sync = match dirsync(p.dir) {
            Ok(()) => true,
            Err(err) => {
                p.absent("dirsync");
                p.unresolved("dirsync", err);
                false
            }
        };
        let exceeded = |done: usize| {
            println!(
                "HAR-WRITER-PROBE {} unresolved probe=P5 site={} budget=exceeded done={done} limit_s={}",
                p.id,
                p.site,
                P5_BUDGET.as_secs()
            );
        };
        for (entries, data) in [(1, 3072), (100, 3072), (10_000, 288), (10_000, 3072)] {
            if start.elapsed() >= P5_BUDGET {
                return exceeded(done);
            }
            let entry = format!("{{\"data\":\"{}\"}}", "x".repeat(data));
            let mut body = String::with_capacity(32 + entries * (entry.len() + 1));
            body.push_str("{\"log\":{\"entries\":[");
            for i in 0..entries {
                if i != 0 {
                    body.push(',');
                }
                body.push_str(&entry);
            }
            body.push_str("]}}");
            for sync in ["none", "file", "file+dir"] {
                if !directory_sync && sync == "file+dir" {
                    continue;
                }
                let more = p.attempt(&format!("cycle_{sync}_{entries}_{}", entry.len()), || {
                    timings(
                        p,
                        entries,
                        entry.len(),
                        body.as_bytes(),
                        sync,
                        start,
                        &mut done,
                    )
                });
                if more == Some(false) {
                    return exceeded(done);
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    mod linux {
        use super::*;
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::MetadataExt;

        fn errno(err: &io::Error) -> String {
            let name = match err.raw_os_error() {
                Some(libc::ENODATA) => "ENODATA",
                Some(libc::EOPNOTSUPP) => "EOPNOTSUPP",
                Some(libc::EEXIST) => "EEXIST",
                Some(libc::ENOSYS) => "ENOSYS",
                Some(libc::EPERM) => "EPERM",
                Some(libc::EACCES) => "EACCES",
                Some(libc::EINVAL) => "EINVAL",
                Some(libc::EXDEV) => "EXDEV",
                Some(libc::EROFS) => "EROFS",
                Some(libc::ENOSPC) => "ENOSPC",
                Some(libc::ENOENT) => "ENOENT",
                Some(libc::EDQUOT) => "EDQUOT",
                Some(libc::EIO) => "EIO",
                Some(libc::ERANGE) => "ERANGE",
                _ => return escaped(&err.to_string()),
            };
            name.to_owned()
        }

        fn decode_acl(raw: &[u8]) -> io::Result<String> {
            let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid POSIX ACL v2");
            let rest = raw.strip_prefix(&2u32.to_le_bytes()).ok_or_else(invalid)?;
            let mut entries = Vec::new();
            let mut mask = None;
            let mut accept = true;
            for chunk in rest.chunks(8) {
                let &[a, b, c, d, e, f, g, h] = chunk else {
                    return Err(invalid());
                };
                let tag = u16::from_le_bytes([a, b]);
                let perm = u16::from_le_bytes([c, d]);
                let id = u32::from_le_bytes([e, f, g, h]);
                let name = match tag {
                    1 => "user_obj",
                    2 => "user",
                    4 => "group_obj",
                    8 => "group",
                    16 => "mask",
                    32 => "other",
                    _ => return Err(invalid()),
                };
                if perm > 7 {
                    return Err(invalid());
                }
                if tag == 16 {
                    mask = Some(perm);
                }
                accept &= tag == 1 || (matches!(tag, 4 | 16 | 32) && perm == 0);
                entries.push(format!("({name},{perm:o},{id})"));
            }
            Ok(format!(
                "entries={} mask={} acl_check={}",
                entries.join(";"),
                mask.map_or("none".into(), |m| format!("{m:o}")),
                if accept { "use_mode" } else { "warn" }
            ))
        }

        fn encode_acl(entries: &[(u16, u16, u32)]) -> Vec<u8> {
            let mut value = 2u32.to_le_bytes().to_vec();
            for (tag, perm, id) in entries {
                value.extend_from_slice(&tag.to_le_bytes());
                value.extend_from_slice(&perm.to_le_bytes());
                value.extend_from_slice(&id.to_le_bytes());
            }
            value
        }

        fn default_acl(named: u32) -> Vec<u8> {
            encode_acl(&[
                (0x0001, 7, u32::MAX),
                (0x0002, 7, named),
                (0x0004, 5, u32::MAX),
                (0x0010, 7, u32::MAX),
                (0x0020, 5, u32::MAX),
            ])
        }

        fn set_default_acl(dir: &Path, value: &[u8]) -> io::Result<(i32, String)> {
            use std::os::unix::ffi::OsStrExt;
            let path = std::ffi::CString::new(dir.as_os_str().as_bytes())?;
            let rc = unsafe {
                libc::setxattr(
                    path.as_ptr(),
                    c"system.posix_acl_default".as_ptr(),
                    value.as_ptr().cast(),
                    value.len(),
                    0,
                )
            };
            let err = if rc == -1 {
                errno(&io::Error::last_os_error())
            } else {
                "none".into()
            };
            Ok((rc, err))
        }

        fn inherited(p: &Probe, dir: &Path) {
            let named = if unsafe { libc::geteuid() } == 65534 {
                65533
            } else {
                65534
            };
            let value = default_acl(named);
            let Some((rc, err)) =
                p.attempt("setxattr_default_acl", || set_default_acl(dir, &value))
            else {
                return;
            };
            for (case, mode) in [("default_acl_0600", 0o600), ("default_acl_0644", 0o644)] {
                p.fact(&format!(
                    "case={case} setxattr={rc} errno={err} named_uid={named}"
                ));
                if rc != 0 {
                    continue;
                }
                let path = dir.join(format!("file-{mode:o}"));
                let file = p.attempt(&format!("open_{case}"), || {
                    use std::os::unix::fs::OpenOptionsExt;
                    OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(mode)
                        .custom_flags(libc::O_CLOEXEC)
                        .open(&path)
                });
                let Some(file) = file else {
                    continue;
                };
                if let Some(meta) = p.attempt(&format!("fstat_{case}"), || file.metadata()) {
                    p.fact(&format!("case={case} mode={:04o}", meta.mode() & 0o7777));
                }
                acl(p, case, &file);
                drop(file);
                if let Some(meta) = p.attempt(&format!("stat_{case}"), || fs::metadata(&path)) {
                    p.fact(&format!(
                        "case={case} stat_mode={:04o} group_class={:o}",
                        meta.mode() & 0o7777,
                        (meta.mode() >> 3) & 0o7
                    ));
                }
                p.attempt(&format!("cleanup_{case}"), || fs::remove_file(&path));
            }
        }

        fn acl(p: &Probe, case: &str, file: &File) {
            let mut raw = vec![0u8; 65536];
            let rc = unsafe {
                libc::fgetxattr(
                    file.as_raw_fd(),
                    c"system.posix_acl_access".as_ptr(),
                    raw.as_mut_ptr().cast(),
                    raw.len(),
                )
            };
            if rc < 0 {
                let err = io::Error::last_os_error();
                let check = match err.raw_os_error() {
                    Some(libc::ENODATA | libc::EOPNOTSUPP) => "use_mode",
                    _ => "unverified",
                };
                p.fact(&format!(
                    "case={case} fgetxattr={rc} errno={} acl_check={check}",
                    errno(&err)
                ));
                if check == "unverified" {
                    p.unresolved(&format!("xattr_{case}"), err);
                }
            } else {
                raw.truncate(rc as usize);
                let hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
                p.fact(&format!("case={case} fgetxattr={rc} errno=none hex={hex}"));
                if let Some(decoded) = p.attempt(&format!("decode_{case}"), || decode_acl(&raw)) {
                    p.fact(&format!("case={case} {decoded}"));
                }
            }
        }

        pub(super) fn p1(p: &Probe) {
            p.filesystem();
            let present = |tool| {
                let ok = p.command(tool, tool, &["--version"], p.dir).is_some();
                if ok {
                    p.fact(&format!("{tool}=present"));
                }
                ok
            };
            let set = present("setfacl");
            let get = present("getfacl");
            for (case, entry) in [
                ("baseline", None),
                ("named", Some("u:nobody:rwx")),
                ("group", Some("g::rwx")),
            ] {
                let dir = p.dir.join(case);
                if p.attempt(case, || fs::create_dir(&dir)).is_none() {
                    continue;
                }
                if let Some(entry) = entry {
                    if !set
                        || p.command(case, "setfacl", &["-d", "-m", entry, "."], &dir)
                            .is_none()
                    {
                        continue;
                    }
                }
                if let Some(file) =
                    p.attempt(&format!("open_{case}"), || exclusive(&dir.join("file")))
                {
                    if let Some(meta) = p.attempt(&format!("fstat_{case}"), || file.metadata()) {
                        p.fact(&format!("case={case} mode={:04o}", meta.mode() & 0o7777));
                    }
                    acl(p, case, &file);
                    if get {
                        if let Some(list) = p.command(case, "getfacl", &["-n", "file"], &dir) {
                            p.fact(&format!("case={case} getfacl={}", escaped(&list)));
                        }
                    }
                }
            }
            let dir = p.dir.join("default_acl");
            if p.attempt("default_acl", || fs::create_dir(&dir)).is_some() {
                inherited(p, &dir);
                p.attempt("cleanup_default_acl", || fs::remove_dir(&dir));
            }
        }

        pub(super) fn p6(p: &Probe) {
            p.filesystem();
            for case in ["absent", "present", "exists", "appeared"] {
                p.attempt(case, || {
                    let dir = p.dir.join(case);
                    fs::create_dir(&dir)?;
                    let stage = dir.join("stage");
                    let dest = dir.join("dest");
                    exclusive(&stage)?;
                    if case == "appeared" {
                        match fs::symlink_metadata(&dest) {
                            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                                p.fact("case=appeared before=absent")
                            }
                            Err(err) => return Err(err),
                            Ok(_) => {
                                return Err(io::Error::other(
                                    "destination already present before arrival",
                                ))
                            }
                        }
                    }
                    if case != "absent" {
                        exclusive(&dest)?;
                    }
                    if matches!(case, "exists" | "appeared") {
                        let result = fs::hard_link(stage, dest);
                        let (rc, err) =
                            result.map_or_else(|e| (-1, errno(&e)), |()| (0, "none".into()));
                        p.fact(&format!("case={case} hard_link={rc} errno={err}"));
                    } else {
                        let handle = File::open(dir)?;
                        let fd = handle.as_raw_fd();
                        let rc = unsafe {
                            libc::syscall(
                                libc::SYS_renameat2,
                                fd,
                                c"stage".as_ptr(),
                                fd,
                                c"dest".as_ptr(),
                                libc::RENAME_NOREPLACE,
                            )
                        };
                        let err = if rc == -1 {
                            errno(&io::Error::last_os_error())
                        } else {
                            "none".into()
                        };
                        p.fact(&format!("case={case} renameat2={rc} errno={err}"));
                    }
                    Ok(())
                });
            }
        }
    }

    #[cfg(windows)]
    mod windows {
        use super::*;
        use std::os::windows::fs::OpenOptionsExt;

        pub(super) fn p3(p: &Probe) {
            let path = p.dir.join("file");
            let writer = p.attempt("create_new", || exclusive(&path));
            if let Some(mut writer) = writer {
                if p.attempt("write", || writer.write_all(b"x")).is_some() {
                    match File::open(&path).and_then(|mut reader| reader.read_exact(&mut [0])) {
                        Ok(()) => p.fact("second_read=ok"),
                        Err(err) => p.fact(&format!("second_read={}", escaped(&err.to_string()))),
                    }
                }
                drop(writer);
                if let Some(out) = p.command("file_acl", "icacls", &["file"], p.dir) {
                    p.fact(&format!("file_acl={}", escaped(&out)));
                }
            }
            if let Some(out) = p.command("dir_acl", "icacls", &["."], p.dir) {
                p.fact(&format!("dir_acl={}", escaped(&out)));
            }
        }

        pub(super) fn p6(p: &Probe) {
            const FILE_SHARE_READ: u32 = 1;
            for case in ["closed", "read_std_share_rwd", "read_share_r"] {
                p.attempt(case, || {
                    let dest = p.dir.join(case);
                    let stage = p.dir.join(format!("stage-{case}"));
                    exclusive(&dest)?;
                    exclusive(&stage)?;
                    let reader = match case {
                        "closed" => None,
                        "read_std_share_rwd" => Some(File::open(&dest)?),
                        _ => Some(
                            OpenOptions::new()
                                .read(true)
                                .share_mode(FILE_SHARE_READ)
                                .open(&dest)?,
                        ),
                    };
                    let result = fs::rename(stage, dest);
                    drop(reader);
                    let status =
                        result.map_or_else(|err| escaped(&err.to_string()), |()| "ok".into());
                    let fields = format!("case={case} rename={status}");
                    p.fact(&fields);
                    Probe { id: "P3", ..*p }.fact(&fields);
                    Ok(())
                });
            }
        }
    }

    #[cfg(unix)]
    fn identity(meta: fs::Metadata) -> (u64, u64) {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    }

    #[cfg(windows)]
    fn identity(p: &Probe, name: &str) -> Option<(u64, u64)> {
        let out = p.command(name, "node", &["-e", "const s = require('node:fs').lstatSync(process.argv[1], { bigint: true }); console.log(String(s.dev), String(s.ino))", name], p.dir)?;
        let pair = out
            .split_once(' ')
            .and_then(|(dev, ino)| Some((dev.parse().ok()?, ino.parse().ok()?)));
        if pair.is_none() {
            p.unresolved(name, "unreadable device or inode");
        }
        pair
    }

    #[cfg(any(unix, windows))]
    fn p7(p: &Probe) {
        p.filesystem();
        p.attempt("identity", || {
            let stage = p.dir.join("stage");
            let dest = p.dir.join("dest");
            let file = exclusive(&stage)?;
            exclusive(&dest)?;
            #[cfg(unix)]
            let before = Some(identity(file.metadata()?));
            #[cfg(windows)]
            let before = identity(p, "stage");
            drop(file);
            fs::rename(stage, &dest)?;
            #[cfg(unix)]
            let after = Some(identity(fs::symlink_metadata(dest)?));
            #[cfg(windows)]
            let after = identity(p, "dest");
            if let (Some((dev, ino)), Some((d, i))) = (before, after) {
                p.fact(&format!(
                    "stage_dev={dev} stage_ino={ino} dest_dev={d} dest_ino={i} equal={}",
                    (dev, ino) == (d, i)
                ));
            }
            Ok(())
        });
    }

    fn observe(site: &str, root: &Path, id: &'static str, work: fn(&Probe)) {
        let dir = root.join(id);
        let p = Probe {
            id,
            site,
            dir: &dir,
        };
        if p.attempt("mkdir", || fs::create_dir(&dir)).is_some()
            && std::panic::catch_unwind(|| work(&p)).is_err()
        {
            p.unresolved("observation", "panic");
        }
    }

    fn observations(site: &str, root: &Path) {
        #[cfg(target_os = "linux")]
        observe(site, root, "P1", linux::p1);
        #[cfg(windows)]
        observe(site, root, "P3", windows::p3);
        #[cfg(target_os = "linux")]
        observe(site, root, "P6", linux::p6);
        #[cfg(windows)]
        observe(site, root, "P6", windows::p6);
        #[cfg(any(unix, windows))]
        observe(site, root, "P7", p7);
        observe(site, root, "P5", p5);
    }

    #[test]
    fn writer_probe_filesystems() {
        use std::env;
        if env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
            return;
        }
        println!();
        for site in ["temp", "workspace"] {
            #[cfg(target_os = "linux")]
            if let Some(root) = env::var_os(format!("HAR_WRITER_PROBE_{site}")) {
                observations(site, Path::new(&root));
            }
            #[cfg(not(target_os = "linux"))]
            {
                let base = if site == "temp" {
                    env::temp_dir()
                } else {
                    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
                };
                let p = Probe {
                    id: "wrapper",
                    site,
                    dir: &base,
                };
                if let Some(name) = p.command(
                    "mkdtemp",
                    "node",
                    &["-p", "require('node:fs').mkdtempSync('.har-writer-probe-')"],
                    &base,
                ) {
                    if name.strip_prefix(".har-writer-probe-").is_some_and(|s| {
                        s.len() == 6 && s.bytes().all(|b| b.is_ascii_alphanumeric())
                    }) {
                        let root = base.join(name);
                        observations(site, &root);
                        p.attempt("cleanup", || fs::remove_dir_all(root));
                    } else {
                        p.unresolved("mkdtemp", "unexpected basename");
                    }
                }
            }
        }
    }
}
