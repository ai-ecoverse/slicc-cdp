use super::*;
use serde_json::json;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

const FAKE_SLICC_TIMEOUT: Duration = Duration::from_secs(60);

const GLOBAL_SHIM: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@ai-ecoverse\\slicc\\bin\\slicc.js\" %*\r\n";

const BIN_SHIM: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\..\\@ai-ecoverse\\slicc\\bin\\slicc.js\" %*\r\n";

const PNPM_SHIM: &str = "@SETLOCAL\r\n@IF EXIST \"%~dp0\\node.exe\" (\r\n  \"%~dp0\\node.exe\"  \"%~dp0\\node_modules\\@ai-ecoverse\\slicc\\bin\\slicc.js\" %*\r\n) ELSE (\r\n  @SET PATHEXT=%PATHEXT:;.JS;=;%\r\n  node  \"%~dp0\\node_modules\\@ai-ecoverse\\slicc\\bin\\slicc.js\" %*\r\n)\r\n";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self::within(&std::env::temp_dir())
    }

    fn within(base: &Path) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = base.join(format!(
            "slicc-cdp-shim-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn dir(&self, parts: &[&str]) -> PathBuf {
        let path = parts
            .iter()
            .fold(self.0.clone(), |path, part| path.join(part));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn file(&self, path: &Path, body: &[u8]) -> PathBuf {
        assert!(path.starts_with(&self.0));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
        path.to_path_buf()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn search(dirs: &[&Path]) -> OsString {
    std::env::join_paths(dirs).unwrap()
}

fn package_script(root: &Path, name: &str) -> PathBuf {
    root.join("node_modules")
        .join("@ai-ecoverse")
        .join(name)
        .join("bin")
        .join("slicc.js")
}

fn global_prefix(scratch: &Scratch, name: &str) -> (PathBuf, PathBuf) {
    let prefix = scratch.dir(&[name]);
    scratch.file(&prefix.join("slicc.cmd"), GLOBAL_SHIM.as_bytes());
    let script = scratch.file(&package_script(&prefix, "slicc"), b"");
    (prefix, script)
}

fn listing(port: u16) -> String {
    json!({
        "schema": 1,
        "entries": [{
            "id": format!("cdp:127.0.0.1:{port}"),
            "kind": "endpoint",
            "tier": 1,
            "endpoint": {
                "cdp": format!("http://127.0.0.1:{port}"),
                "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/browser/{port}"),
                "sevenOpen": true,
            },
        }],
    })
    .to_string()
}

#[test]
fn a_global_npm_shim_runs_its_script_with_the_node_beside_it() {
    let scratch = Scratch::new();
    let earlier = scratch.dir(&["earlier"]);
    scratch.file(&earlier.join("node.exe"), b"");
    let empty = scratch.dir(&["empty"]);
    let (prefix, script) = global_prefix(&scratch, "prefix");
    let beside = scratch.file(&prefix.join("node.exe"), b"");
    let later = scratch.dir(&["later"]);
    scratch.file(&later.join("node.exe"), b"");
    assert_eq!(
        windows_slicc_launch(&search(&[&earlier, &empty, &prefix, &later])),
        Some(SliccLaunch::NpmShim {
            node: beside,
            script
        })
    );
}

#[test]
fn a_node_modules_bin_shim_reaches_its_package_and_takes_the_first_node_exe_on_path() {
    let scratch = Scratch::new();
    let bin = scratch.dir(&["project", "node_modules", ".bin"]);
    scratch.file(&bin.join("slicc.cmd"), BIN_SHIM.as_bytes());
    scratch.file(&package_script(&scratch.0.join("project"), "slicc"), b"");
    let empty = scratch.dir(&["empty"]);
    let nodes = scratch.dir(&["nodes"]);
    let node = scratch.file(&nodes.join("node.exe"), b"");
    let later = scratch.dir(&["later"]);
    scratch.file(&later.join("node.exe"), b"");
    let script = bin
        .join("..")
        .join("@ai-ecoverse")
        .join("slicc")
        .join("bin")
        .join("slicc.js");
    assert!(script.is_file());
    assert_eq!(
        windows_slicc_launch(&search(&[&bin, &empty, &nodes, &later])),
        Some(SliccLaunch::NpmShim { node, script })
    );
}

#[test]
fn slicc_exe_comes_first_in_a_directory_and_the_first_directory_holding_either_decides() {
    let scratch = Scratch::new();
    let (both, _) = global_prefix(&scratch, "both");
    let exe = scratch.file(&both.join("slicc.exe"), b"");
    scratch.file(&both.join("node.exe"), b"");
    assert_eq!(
        windows_slicc_launch(&search(&[&both])),
        Some(SliccLaunch::Program(exe))
    );
    let (shim, script) = global_prefix(&scratch, "shim");
    let node = scratch.file(&shim.join("node.exe"), b"");
    let native = scratch.dir(&["native"]);
    let later = scratch.file(&native.join("slicc.exe"), b"");
    assert_eq!(
        windows_slicc_launch(&search(&[&shim, &native])),
        Some(SliccLaunch::NpmShim { node, script })
    );
    assert_eq!(
        windows_slicc_launch(&search(&[&native, &shim])),
        Some(SliccLaunch::Program(later.clone()))
    );
    let other = scratch.dir(&["other"]);
    for name in ["slicc.ps1", "slicc.bat", "slicc.com", "slicc"] {
        scratch.file(&other.join(name), GLOBAL_SHIM.as_bytes());
    }
    scratch.dir(&["other", "slicc.exe"]);
    scratch.dir(&["other", "slicc.cmd"]);
    assert_eq!(windows_slicc_launch(&search(&[&other])), None);
    assert_eq!(
        windows_slicc_launch(&search(&[&other, &native])),
        Some(SliccLaunch::Program(later))
    );
    assert_eq!(windows_slicc_launch(&OsString::new()), None);
}

#[test]
fn any_slicc_cmd_but_the_npm_shim_of_slicc_fails_closed_before_a_later_slicc() {
    let scratch = Scratch::new();
    let native = scratch.dir(&["native"]);
    scratch.file(&native.join("slicc.exe"), b"");
    let mut bom = vec![0xEF, 0xBB, 0xBF];
    bom.extend_from_slice(GLOBAL_SHIM.as_bytes());
    let wide: Vec<u8> = GLOBAL_SHIM
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let padded = format!("{GLOBAL_SHIM}{}", " ".repeat(NPM_SHIM_MAX_BYTES as usize));
    let variants: Vec<(&str, Vec<u8>)> = vec![
        ("lf", GLOBAL_SHIM.replace("\r\n", "\n").into_bytes()),
        ("appended", format!("{GLOBAL_SHIM}calc\r\n").into_bytes()),
        ("prefixed", format!("@calc\r\n{GLOBAL_SHIM}").into_bytes()),
        ("unterminated", GLOBAL_SHIM.trim_end().as_bytes().to_vec()),
        (
            "lowercase",
            GLOBAL_SHIM.replace("@ECHO off", "@echo off").into_bytes(),
        ),
        (
            "other",
            GLOBAL_SHIM
                .replace("@ai-ecoverse\\slicc\\bin", "@ai-ecoverse\\other\\bin")
                .into_bytes(),
        ),
        (
            "upward",
            GLOBAL_SHIM
                .replace("%dp0%\\node_modules\\", "%dp0%\\..\\..\\node_modules\\")
                .into_bytes(),
        ),
        (
            "direct",
            GLOBAL_SHIM
                .replace("\"%_prog%\"  \"%dp0%", "\"%dp0%")
                .into_bytes(),
        ),
        ("pnpm", PNPM_SHIM.as_bytes().to_vec()),
        ("bom", bom),
        ("utf16", wide),
        ("padded", padded.into_bytes()),
        ("empty", Vec::new()),
    ];
    for (name, body) in variants {
        let dir = scratch.dir(&[name]);
        scratch.file(&dir.join("slicc.cmd"), &body);
        scratch.file(&dir.join("node.exe"), b"");
        scratch.file(&package_script(&dir, "slicc"), b"");
        scratch.file(&package_script(&dir, "other"), b"");
        assert_eq!(
            windows_slicc_launch(&search(&[&dir, &native])),
            None,
            "{name}"
        );
    }
}

#[test]
fn a_recognised_shim_without_its_script_or_any_node_exe_fails_closed() {
    let scratch = Scratch::new();
    let native = scratch.dir(&["native"]);
    scratch.file(&native.join("slicc.exe"), b"");
    let scriptless = scratch.dir(&["scriptless"]);
    scratch.file(&scriptless.join("slicc.cmd"), GLOBAL_SHIM.as_bytes());
    scratch.file(&scriptless.join("node.exe"), b"");
    assert_eq!(windows_slicc_launch(&search(&[&scriptless, &native])), None);
    let hollow = scratch.dir(&["hollow"]);
    scratch.file(&hollow.join("slicc.cmd"), GLOBAL_SHIM.as_bytes());
    scratch.file(&hollow.join("node.exe"), b"");
    std::fs::create_dir_all(package_script(&hollow, "slicc")).unwrap();
    assert_eq!(windows_slicc_launch(&search(&[&hollow, &native])), None);
    let (nodeless, _) = global_prefix(&scratch, "nodeless");
    scratch.dir(&["nodeless", "node.exe"]);
    assert_eq!(windows_slicc_launch(&search(&[&nodeless, &native])), None);
}

#[test]
fn only_absolute_path_entries_are_searched() {
    let scratch = Scratch::new();
    let absolute = scratch.dir(&["absolute"]);
    let path = std::env::join_paths([
        Path::new("."),
        Path::new(""),
        Path::new("relative"),
        Path::new("relative/bin"),
        absolute.as_path(),
        Path::new(".."),
    ])
    .unwrap();
    assert_eq!(absolute_path_dirs(&path), vec![absolute]);
    assert_eq!(
        windows_slicc_launch(&std::env::join_paths([".", "", "bin", ".."]).unwrap()),
        None
    );
}

#[cfg(unix)]
#[test]
fn a_relative_path_entry_that_reaches_a_slicc_exe_is_not_searched() {
    let scratch = Scratch::new();
    let dir = scratch.dir(&["relative"]);
    let exe = scratch.file(&dir.join("slicc.exe"), b"");
    let cwd = std::env::current_dir().unwrap();
    let up: PathBuf = cwd.components().skip(1).map(|_| Path::new("..")).collect();
    let relative = up.join(dir.strip_prefix("/").unwrap());
    assert!(relative.is_relative());
    assert!(relative.join("slicc.exe").is_file());
    assert_eq!(windows_slicc_launch(relative.as_os_str()), None);
    assert_eq!(
        windows_slicc_launch(dir.as_os_str()),
        Some(SliccLaunch::Program(exe))
    );
}

#[cfg(unix)]
#[test]
fn a_shim_launch_hands_node_the_script_then_browsers_json() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new();
    let (prefix, script) = global_prefix(&scratch, "prefix");
    let node = scratch.file(
        &prefix.join("node.exe"),
        format!(
            "#!/bin/sh\n[ \"$#\" = 3 ] && [ \"$1\" = '{}' ] && [ \"$2\" = browsers ] && [ \"$3\" = --json ] || exit 7\nprintf '%s' '{}'\n",
            script.display(),
            listing(9401)
        )
        .as_bytes(),
    );
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
    let launch = windows_slicc_launch(prefix.as_os_str()).unwrap();
    assert_eq!(
        launch,
        SliccLaunch::NpmShim {
            node: node.clone(),
            script: script.clone()
        }
    );
    assert_eq!(
        run_slicc_launch(&launch, FAKE_SLICC_TIMEOUT, CLI_MAX_STDOUT),
        SliccBrowsersOutcome::Found(version_url(9401))
    );
    let elsewhere = SliccLaunch::NpmShim {
        node,
        script: prefix.join("elsewhere.js"),
    };
    assert_eq!(
        run_slicc_launch(&elsewhere, FAKE_SLICC_TIMEOUT, CLI_MAX_STDOUT),
        SliccBrowsersOutcome::Failed
    );
}

#[cfg(windows)]
#[test]
fn windows_root_and_drive_relative_path_entries_are_not_searched() {
    let cwd = std::env::current_dir().unwrap();
    let scratch = Scratch::within(&cwd);
    let dir = scratch.dir(&["relative"]);
    scratch.file(&dir.join("slicc.exe"), b"");
    let text = dir.to_str().unwrap();
    assert_eq!(text.as_bytes()[1], b':', "{text}");
    let drive = &text[..2];
    let rooted = PathBuf::from(&text[2..]);
    let drive_relative = PathBuf::from(format!(
        "{drive}{}",
        dir.strip_prefix(&cwd).unwrap().display()
    ));
    for entry in [&rooted, &drive_relative] {
        assert!(!entry.is_absolute(), "{}", entry.display());
        assert!(entry.join("slicc.exe").is_file(), "{}", entry.display());
        assert!(absolute_path_dirs(entry.as_os_str()).is_empty());
        assert_eq!(windows_slicc_launch(entry.as_os_str()), None);
    }
    let path = std::env::join_paths([rooted.as_path(), drive_relative.as_path(), Path::new(drive)])
        .unwrap();
    assert!(absolute_path_dirs(&path).is_empty());
    assert_eq!(windows_slicc_launch(&path), None);
    assert_eq!(
        windows_slicc_launch(dir.as_os_str()),
        Some(SliccLaunch::Program(dir.join("slicc.exe")))
    );
}

#[cfg(windows)]
#[test]
fn windows_path_quotes_and_unc_shares_parse_as_in_sliccy_browser() {
    let rows: [(&str, &[&str]); 7] = [
        (r#""C:\dir;one";C:\two"#, &[r"C:\dir;one", r"C:\two"]),
        (r#"C:\di"r;o"ne;D:\x"#, &[r"C:\dir;one", r"D:\x"]),
        (r#""C:\open;C:\rest"#, &[r"C:\open;C:\rest"]),
        (
            r"\\server;\\server\;\\server\share;//server/share/bin;\\\server\share;\\server\\share;\\;\\\\",
            &[r"\\server\share", "//server/share/bin"],
        ),
        (
            r#""\\server\share;x";"\\server";\\server\"share""#,
            &[r"\\server\share;x", r"\\server\share"],
        ),
        (r"C:;C:dir;\dir;dir;.;;C:\;c:/x", &[r"C:\", "c:/x"]),
        ("", &[]),
    ];
    for (value, expected) in rows {
        let expected: Vec<PathBuf> = expected.iter().map(PathBuf::from).collect();
        assert_eq!(
            absolute_path_dirs(std::ffi::OsStr::new(value)),
            expected,
            "{value}"
        );
    }
    let scratch = Scratch::new();
    let decoy = scratch.dir(&["one"]);
    scratch.file(&decoy.join("slicc.exe"), b"");
    let quoted = scratch.dir(&["one;two"]);
    let exe = scratch.file(&quoted.join("slicc.exe"), b"");
    let value = format!("\"{}\"", quoted.display());
    assert_eq!(
        windows_slicc_launch(std::ffi::OsStr::new(&value)),
        Some(SliccLaunch::Program(exe))
    );
}

#[cfg(windows)]
struct RestorePath(Option<OsString>);

#[cfg(windows)]
impl Drop for RestorePath {
    fn drop(&mut self) {
        match &self.0 {
            Some(value) => std::env::set_var("PATH", value),
            None => std::env::remove_var("PATH"),
        }
    }
}

#[cfg(windows)]
#[test]
fn a_real_npm_global_install_runs_through_its_shim_without_a_shell() {
    use std::process::{Command, Stdio};
    let scratch = Scratch::new();
    let node = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("node.exe"))
        .find(|node| node.is_file())
        .expect("node.exe on PATH");
    let node_dir = node.parent().unwrap().to_path_buf();
    let npm = node_dir
        .join("node_modules")
        .join("npm")
        .join("bin")
        .join("npm-cli.js");
    assert!(npm.is_file(), "{}", npm.display());
    let package = scratch.dir(&["package"]);
    scratch.file(
        &package.join("package.json"),
        br#"{"name":"@ai-ecoverse/slicc","version":"0.0.0-shim","bin":{"slicc":"bin/slicc.js"}}"#,
    );
    scratch.file(
        &package.join("bin").join("slicc.js"),
        format!(
            "#!/usr/bin/env node\nif (process.argv.slice(2).join(' ') !== 'browsers --json') process.exit(7);\nprocess.stdout.write({});\n",
            serde_json::to_string(&listing(9401)).unwrap()
        )
        .as_bytes(),
    );
    let packs = scratch.dir(&["packs"]);
    let cache = scratch.dir(&["cache"]);
    let prefix = scratch.dir(&["prefix"]);
    let npm_run = |args: &[&std::ffi::OsStr]| {
        let output = Command::new(&node)
            .arg(&npm)
            .args(args)
            .env("npm_config_cache", &cache)
            .env("npm_config_update_notifier", "false")
            .env("npm_config_audit", "false")
            .env("npm_config_fund", "false")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    };
    let packed = npm_run(&[
        std::ffi::OsStr::new("pack"),
        package.as_os_str(),
        std::ffi::OsStr::new("--pack-destination"),
        packs.as_os_str(),
        std::ffi::OsStr::new("--json"),
    ]);
    let listed: Value = serde_json::from_slice(&packed.stdout).unwrap();
    let tarball = packs.join(listed[0]["filename"].as_str().unwrap());
    npm_run(&[
        std::ffi::OsStr::new("install"),
        std::ffi::OsStr::new("--global"),
        std::ffi::OsStr::new("--prefix"),
        prefix.as_os_str(),
        tarball.as_os_str(),
    ]);
    assert_eq!(
        String::from_utf8(std::fs::read(prefix.join("slicc.cmd")).unwrap()).unwrap(),
        GLOBAL_SHIM
    );
    assert!(!prefix.join("slicc.exe").exists());
    let found = search(&[&prefix, &node_dir]);
    assert!(Command::new("slicc")
        .args(["browsers", "--json"])
        .env("PATH", &found)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_err());
    let launch = windows_slicc_launch(&found).unwrap();
    assert_eq!(
        launch,
        SliccLaunch::NpmShim {
            node: node.clone(),
            script: package_script(&prefix, "slicc"),
        }
    );
    assert_eq!(
        run_slicc_launch(&launch, FAKE_SLICC_TIMEOUT, CLI_MAX_STDOUT),
        SliccBrowsersOutcome::Found(version_url(9401))
    );
    let restore = RestorePath(std::env::var_os("PATH"));
    std::env::set_var("PATH", &found);
    let from_path = run_slicc_browsers(None, FAKE_SLICC_TIMEOUT, CLI_MAX_STDOUT);
    drop(restore);
    assert_eq!(from_path, SliccBrowsersOutcome::Found(version_url(9401)));
}
