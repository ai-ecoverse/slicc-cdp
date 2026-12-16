use crate::args::{Invocation, Output};
use crate::browser;
use crate::cdp::{self, Cdp};
use crate::commands::resolve_target;
use crate::sanitize;
use crate::session::Session;
use crate::storage::{self, Json};
use cdp_client::fetch::{self, Decision, ErrorReason, Fulfill, Interception, Overrides, Paused, Pattern};
use cdp_client::protected::Protected;
use cdp_client::shield;
use regex_lite::Regex;
use serde_json::{json, Value};
use std::io::{self, IsTerminal, Read};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const FORMAT: u64 = 1;
const SLICE: Duration = Duration::from_millis(200);
const HINT: Duration = Duration::from_secs(2);
const WAITING: &str = "teleport: waiting for a tab on stdin; pass --no-from to capture this tab instead\n";
const TERMINAL: &str = "teleport: a tab carries session cookies and is not written to a terminal; redirect stdout or pass --force\n";
const COMPLETED: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Teleport completed</title></head><body style=\"font-family:system-ui,sans-serif;margin:4rem auto;max-width:28rem;text-align:center\"><h1>Teleport completed</h1><p>This tab continues in another browser. You can close it.</p></body></html>";

const HYDRATE_SCRIPT: &str = r#"(expected, local, session) => {
  const origin = location.origin;
  if (origin !== expected)
    return { origin };
  for (const { name, value } of local)
    localStorage.setItem(name, value);
  for (const { name, value } of session)
    sessionStorage.setItem(name, value);
  return { origin };
}"#;

static INPUT: Mutex<Option<String>> = Mutex::new(None);

type Pairs = Vec<(String, String)>;

#[derive(Debug)]
struct Tab {
    url: String,
    cookies: Vec<Value>,
    origins: Vec<(String, Pairs, Pairs)>,
}

struct Filter {
    include: Vec<String>,
    exclude: Vec<String>,
}

impl Filter {
    fn from(invocation: &Invocation) -> Self {
        let patterns = |name: &str| invocation.repeated(name).into_iter().map(str::trim).filter(|p| !p.is_empty()).map(str::to_ascii_lowercase).collect();
        Self { include: patterns("cookies"), exclude: patterns("no-cookies") }
    }

    fn admits(&self, domain: &str) -> bool {
        (self.include.is_empty() || self.include.iter().any(|pattern| domain_matches(pattern, domain)))
            && !self.exclude.iter().any(|pattern| domain_matches(pattern, domain))
    }
}

fn domain_matches(pattern: &str, domain: &str) -> bool {
    let domain = domain.trim_start_matches('.').to_ascii_lowercase();
    let pattern = pattern.trim_start_matches('.');
    pattern.strip_prefix("*.").is_some_and(|parent| parent == domain) || glob(pattern.as_bytes(), domain.as_bytes())
}

fn glob(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    let mut resume = None;
    while t < text.len() {
        if p < pattern.len() && pattern[p] == b'*' {
            resume = Some((p, t));
            p += 1;
        } else if p < pattern.len() && pattern[p] == text[t] {
            p += 1;
            t += 1;
        } else if let Some((star, at)) = resume {
            p = star + 1;
            t = at + 1;
            resume = Some((star, at + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|byte| *byte == b'*')
}

fn flag(invocation: &Invocation, name: &str) -> bool {
    invocation.flags.get(name).is_some_and(|value| value != "false")
}

fn pattern(invocation: &Invocation, name: &str) -> Result<Option<Regex>, String> {
    match invocation.flags.get(name) {
        None => Ok(None),
        Some(text) if text.is_empty() => Err(format!("teleport: --{name} needs a regex\n")),
        Some(text) => Regex::new(text).map(Some).map_err(|err| format!("teleport: invalid regex for --{name}: {err}\n")),
    }
}

fn timeout(invocation: &Invocation) -> Result<Option<Duration>, String> {
    match invocation.flags.get("timeout") {
        None => Ok(None),
        Some(text) => match text.parse::<u64>() {
            Ok(0) => Ok(None),
            Ok(ms) => Ok(Some(Duration::from_millis(ms))),
            Err(_) => Err(format!("teleport: --timeout takes milliseconds, not \"{text}\"\n")),
        },
    }
}

pub fn prepare(invocation: &Invocation) -> Result<(), String> {
    let from = invocation.flags.get("from");
    let no_from = flag(invocation, "no-from");
    let start = pattern(invocation, "start")?;
    let back = pattern(invocation, "return")?;
    timeout(invocation)?;
    if from.is_some() && no_from {
        return Err("teleport: --from and --no-from contradict each other\n".into());
    }
    if start.is_some() && back.is_some() {
        return Err("teleport: --start arms the sending browser and --return the receiving one; use one of them\n".into());
    }
    if start.is_some() && from.is_some() {
        return Err("teleport: --start captures a tab and cannot load one; drop --from\n".into());
    }
    if back.is_some() && no_from {
        return Err("teleport: --return loads a tab first; drop --no-from\n".into());
    }
    let input = match from.map(String::as_str) {
        Some("-") => Some(read_stdin(false)?),
        Some("") => return Err("teleport: --from needs - or a file name\n".into()),
        Some(file) => Some(std::fs::read_to_string(file).map_err(|err| format!("teleport: {file}: {err}\n"))?),
        None if no_from || start.is_some() || !stdin_carries_input() => None,
        None => Some(read_stdin(true)?).filter(|text| !text.trim().is_empty()),
    };
    if back.is_some() && input.is_none() {
        return Err("teleport: --return needs a tab on stdin or --from <file>\n".into());
    }
    if (input.is_none() || back.is_some()) && !flag(invocation, "force") && io::stdout().is_terminal() {
        return Err(TERMINAL.into());
    }
    if let Some(text) = &input {
        parse(&Protected::default(), text)?;
    }
    *INPUT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = input;
    Ok(())
}

fn read_stdin(guessed: bool) -> Result<String, String> {
    #[cfg(not(target_os = "wasi"))]
    if guessed {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut text = String::new();
            let read = io::stdin().read_to_string(&mut text).map(|_| text);
            let _ = tx.send(read);
        });
        let read = match rx.recv_timeout(HINT) {
            Ok(read) => read,
            Err(_) => {
                eprint!("{WAITING}");
                rx.recv().map_err(|_| "teleport: stdin closed\n".to_string())?
            }
        };
        return read.map_err(|err| format!("teleport: stdin: {err}\n"));
    }
    #[cfg(target_os = "wasi")]
    if guessed {
        return read_guessed_wasi();
    }
    let _ = guessed;
    let mut text = String::new();
    io::stdin().read_to_string(&mut text).map_err(|err| format!("teleport: stdin: {err}\n"))?;
    Ok(text)
}

#[cfg(target_os = "wasi")]
fn read_guessed_wasi() -> Result<String, String> {
    #[link(wasm_import_module = "wasi_snapshot_preview1")]
    unsafe extern "C" {
        fn fd_fdstat_set_flags(fd: u32, flags: u32) -> u32;
    }
    if unsafe { fd_fdstat_set_flags(0, 4) } != 0 {
        eprint!("{WAITING}");
        let mut text = String::new();
        io::stdin().read_to_string(&mut text).map_err(|err| format!("teleport: stdin: {err}\n"))?;
        return Ok(text);
    }
    let hint_at = Instant::now() + HINT;
    let mut hinted = false;
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    let result = loop {
        match io::stdin().read(&mut chunk) {
            Ok(0) => break Ok(()),
            Ok(length) => bytes.extend_from_slice(&chunk[..length]),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if !hinted && Instant::now() >= hint_at {
                    hinted = true;
                    eprint!("{WAITING}");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => break Err(format!("teleport: stdin: {error}\n")),
        }
    };
    unsafe { fd_fdstat_set_flags(0, 0) };
    result?;
    String::from_utf8(bytes).map_err(|_| "teleport: stdin is not UTF-8\n".to_string())
}

#[cfg(unix)]
fn stdin_carries_input() -> bool {
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(0, &mut stat) } != 0 {
        return false;
    }
    matches!(stat.st_mode & libc::S_IFMT, libc::S_IFIFO | libc::S_IFREG | libc::S_IFSOCK)
}

#[cfg(target_os = "wasi")]
fn stdin_carries_input() -> bool {
    #[repr(C)]
    struct Fdstat {
        filetype: u8,
        flags: u16,
        base: u64,
        inheriting: u64,
    }
    #[link(wasm_import_module = "wasi_snapshot_preview1")]
    unsafe extern "C" {
        fn fd_fdstat_get(fd: u32, stat: *mut Fdstat) -> u32;
    }
    let mut stat = Fdstat { filetype: 0, flags: 0, base: 0, inheriting: 0 };
    if unsafe { fd_fdstat_get(0, &mut stat) } != 0 {
        return false;
    }
    let _ = (stat.flags, stat.base, stat.inheriting);
    matches!(stat.filetype, 0 | 4..=6)
}

#[cfg(not(any(unix, target_os = "wasi")))]
fn stdin_carries_input() -> bool {
    !io::stdin().is_terminal()
}

pub fn run(cdp: &mut Cdp, state: &mut Session, invocation: &Invocation) -> Output {
    match execute(cdp, state, invocation) {
        Ok(text) => Output::ok(text),
        Err(message) => Output::err(message),
    }
}

fn execute(cdp: &mut Cdp, state: &mut Session, invocation: &Invocation) -> Result<String, String> {
    let filter = Filter::from(invocation);
    let wait = timeout(invocation)?;
    let input = INPUT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
    if let Some(text) = input {
        let mut tab = parse(cdp.guard(), &text)?;
        tab.cookies.retain(|cookie| filter.admits(cookie.get("domain").and_then(Value::as_str).unwrap_or("")));
        return load(cdp, state, invocation, &tab, pattern(invocation, "return")?.as_ref(), wait, &filter);
    }
    let target = cookies_target(cdp, invocation, state)?;
    match pattern(invocation, "start")? {
        Some(start) => armed(cdp, &target, &start, wait, None, &filter),
        None => capture(cdp, &target, None, &filter),
    }
}

fn cookies_target(cdp: &mut Cdp, invocation: &Invocation, state: &mut Session) -> Result<String, String> {
    let page = crate::cookies::target(cdp, invocation, state)?;
    cdp.require_content_target(&page.target_id)?;
    Ok(page.target_id)
}

fn not_teleportable(guard: &Protected, url: &str) -> String {
    if guard.url(url) {
        storage::refusal(guard, url)
    } else {
        format!("teleport: {} is not an http or https page\n", sanitize::display_url(url))
    }
}

fn capture(cdp: &mut Cdp, target: &str, teleported: Option<&str>, filter: &Filter) -> Result<String, String> {
    let page = browser::list_pages(cdp)?.into_iter().find(|page| page.target_id == target)
        .ok_or_else(|| "teleport: the tab is gone\n".to_string())?;
    let url = teleported.unwrap_or(&page.url).to_string();
    if storage::web_origin(cdp.guard(), &url).is_none() {
        return Err(not_teleportable(cdp.guard(), &url));
    }
    let origin = storage::web_origin(cdp.guard(), &page.url);
    let session = cdp::attach(cdp, target)?;
    let collected = collect(cdp, &session, &page.url, &url, origin.as_deref(), filter);
    cdp::detach(cdp, &session);
    let (jar, origins) = collected?;
    let document = Json::Object(vec![
        ("teleport", Json::Raw(FORMAT.to_string())),
        ("url", storage::text(&url)),
        ("cookies", Json::Array(jar)),
        ("origins", Json::Array(origins)),
    ]);
    Ok(format!("{}\n", document.pretty()))
}

fn collect(cdp: &mut Cdp, session: &str, page: &str, url: &str, origin: Option<&str>, filter: &Filter) -> Result<(Vec<Json>, Vec<Json>), String> {
    let listed = if filter.include.is_empty() {
        let mut urls = vec![url.to_string()];
        if storage::web_origin(cdp.guard(), page).is_some() && page != url {
            urls.insert(0, page.to_string());
        }
        cdp.call("Network.getCookies", json!({ "urls": urls }), Some(session))?
    } else {
        cdp.call("Network.getAllCookies", json!({}), Some(session))?
    };
    let jar = listed.get("cookies").and_then(Value::as_array).into_iter().flatten()
        .filter(|cookie| filter.admits(cookie.get("domain").and_then(Value::as_str).unwrap_or("")))
        .filter(|cookie| !shield::cookie_protected(cdp.guard(), cookie))
        .map(storage::playwright_cookie)
        .collect();
    let mut origins = Vec::new();
    if let Some(origin) = origin {
        match (area(cdp, session, origin, "local"), area(cdp, session, origin, "session")) {
            (Ok(local), Ok(kept)) => {
                if !local.is_empty() || !kept.is_empty() {
                    origins.push(Json::Object(vec![
                        ("origin", storage::text(origin)),
                        ("localStorage", pairs(local)),
                        ("sessionStorage", pairs(kept)),
                    ]));
                }
            }
            (Err(message), _) | (_, Err(message)) if cdp::transport_error(&message) => return Err(message),
            _ => {}
        }
    }
    Ok((jar, origins))
}

fn pairs(items: Pairs) -> Json {
    Json::Array(items.into_iter().map(|(name, value)| Json::Object(vec![("name", storage::text(&name)), ("value", storage::text(&value))])).collect())
}

fn area(cdp: &mut Cdp, session: &str, origin: &str, kind: &str) -> Result<Pairs, String> {
    let request = json!({ "kind": kind, "op": "list", "expected": origin });
    let result = storage::evaluate(cdp, session, &format!("({})({request})", storage::WEB_SCRIPT))?;
    let result = storage::admitted(cdp.guard(), result, Some(origin))?;
    Ok(storage::items(&result).into_iter().filter(|(name, _)| !name.starts_with(storage::COVERAGE)).collect())
}

fn completed_url() -> String {
    let mut url = String::from("data:text/html;charset=utf-8,");
    for byte in COMPLETED.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            url.push(byte as char);
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

fn gone(cdp: &Cdp, target: &str, session: &str, seen: &mut usize) -> bool {
    let events = cdp.events();
    let closed = events[(*seen).min(events.len())..].iter().any(|event| {
        event["method"] == "Target.targetDestroyed" && event["params"]["targetId"] == target
            || event["method"] == "Target.detachedFromTarget" && event["params"]["sessionId"] == session
    });
    *seen = events.len();
    closed
}

fn armed(cdp: &mut Cdp, target: &str, wanted: &Regex, wait: Option<Duration>, navigate: Option<&str>, filter: &Filter) -> Result<String, String> {
    let deadline = wait.map(|wait| Instant::now() + wait);
    let mut seen = Interception::attach(cdp, target, &[Pattern::request("*").resource_type("Document")])?;
    let session = seen.session_id().to_string();
    seen.call("Page.enable", json!({}), Some(&session))?;
    let tree = seen.call("Page.getFrameTree", json!({}), Some(&session))?;
    let main = tree.pointer("/frameTree/frame/id").and_then(Value::as_str).unwrap_or(target).to_string();
    if let Some(url) = navigate {
        seen.notify("Page.navigate", json!({ "url": url }), Some(&session))?;
    }
    let mut watched = seen.events().len();
    eprintln!("teleport: armed on tab {target}; waiting for a navigation matching {}", wanted.as_str());
    loop {
        if gone(&seen, target, &session, &mut watched) {
            return Err("teleport: the tab closed before it reached a matching URL\n".into());
        }
        if seen.session_blocked(&session) {
            return Err(format!("{}\n", seen.guard().refusal()));
        }
        let slice = match deadline {
            Some(end) => end.saturating_duration_since(Instant::now()).min(SLICE),
            None => SLICE,
        };
        if slice.is_zero() {
            return Err(format!("teleport: no navigation matched within {} ms\n", wait.unwrap_or_default().as_millis()));
        }
        let Some(paused) = seen.next(slice)? else { continue };
        if !matched(&paused, &main, wanted) {
            seen.decide(&paused, &Decision::Continue(Overrides::default()))?;
            continue;
        }
        let url = paused.full_url();
        if fetch::reaches_protected(seen.guard(), &paused) {
            seen.decide(&paused, &Decision::Fail(ErrorReason::BlockedByClient))?;
            return Err(storage::refusal(seen.guard(), &url));
        }
        seen.decide(&paused, &Decision::Fail(ErrorReason::Aborted))?;
        seen.finish();
        let document = capture(cdp, target, Some(&url), filter);
        leave(cdp, target);
        return document;
    }
}

fn leave(cdp: &mut Cdp, target: &str) {
    if let Ok(session) = cdp::attach(cdp, target) {
        let _ = cdp.call("Page.navigate", json!({ "url": completed_url() }), Some(&session));
        cdp::detach(cdp, &session);
    }
}

fn matched(paused: &Paused, main: &str, wanted: &Regex) -> bool {
    paused.frame_id == main && !paused.is_response() && wanted.is_match(&paused.full_url())
}

fn parse(guard: &Protected, text: &str) -> Result<Tab, String> {
    let value: Value = serde_json::from_str(text).map_err(|err| format!("teleport: the tab is not JSON: {err}\n"))?;
    let object = value.as_object().ok_or_else(|| "teleport: the tab is not a JSON object\n".to_string())?;
    if let Some(format) = object.get("teleport").filter(|format| format.as_u64() != Some(FORMAT)) {
        return Err(format!("teleport: tab format {format} is not supported\n"));
    }
    let url = object.get("url").and_then(Value::as_str).filter(|url| !url.is_empty())
        .ok_or_else(|| "teleport: the tab has no url\n".to_string())?;
    if storage::web_origin(guard, url).is_none() {
        return Err(not_teleportable(guard, url));
    }
    let mut cookies = Vec::new();
    for (index, cookie) in storage::list(object.get("cookies"), "tab.cookies")?.iter().enumerate() {
        cookies.push(storage::cookie_params(guard, cookie, &format!("tab.cookies[{index}]"))?);
    }
    let mut origins = Vec::new();
    for (index, entry) in storage::list(object.get("origins"), "tab.origins")?.iter().enumerate() {
        let at = format!("tab.origins[{index}]");
        let origin = entry.get("origin").and_then(Value::as_str)
            .ok_or_else(|| storage::invalid(&format!("{at}.origin: expected string")))?;
        let normalized = storage::web_origin(guard, origin).ok_or_else(|| storage::refusal(guard, origin))?;
        let read = |key: &str| -> Result<Pairs, String> {
            storage::list(entry.get(key), &format!("{at}.{key}"))?.iter().enumerate().map(|(item, pair)| {
                let field = |name: &str| pair.get(name).and_then(Value::as_str).map(str::to_string)
                    .ok_or_else(|| storage::invalid(&format!("{at}.{key}[{item}].{name}: expected string")));
                Ok((field("name")?, field("value")?))
            }).collect()
        };
        origins.push((normalized, read("localStorage")?, read("sessionStorage")?));
    }
    Ok(Tab { url: url.to_string(), cookies, origins })
}

fn load(cdp: &mut Cdp, state: &mut Session, invocation: &Invocation, tab: &Tab, back: Option<&Regex>, wait: Option<Duration>, filter: &Filter) -> Result<String, String> {
    let target = if invocation.flags.contains_key("tab") {
        let pages = browser::list_pages(cdp)?;
        resolve_target(cdp, invocation, state, &pages, false)?
    } else {
        browser::create_target(cdp, state, "about:blank", true)?.id
    };
    let session = cdp::attach(cdp, &target)?;
    let hydrated = hydrate(cdp, &session, tab);
    if cdp.has_decider(&session) {
        fetch::disable(cdp, &session);
    }
    cdp::detach(cdp, &session);
    hydrated?;
    state.current = Some(target.clone());
    state.snapshots.clear();
    match back {
        Some(back) => armed(cdp, &target, back, wait, Some(&tab.url), filter),
        None => {
            browser::navigate(cdp, state, &target, &tab.url)?;
            Ok(format!("Teleported {} into tab [targetId: {target}]\n", sanitize::display_url(&tab.url)))
        }
    }
}

fn hydrate(cdp: &mut Cdp, session: &str, tab: &Tab) -> Result<(), String> {
    for cookie in &tab.cookies {
        let result = cdp.call("Network.setCookie", cookie.clone(), Some(session))?;
        if result.get("success").and_then(Value::as_bool) == Some(false) {
            let name = cookie.get("name").and_then(Value::as_str).unwrap_or("");
            return Err(format!("teleport: the browser refused cookie \"{}\"\n", sanitize::browser_message(name)));
        }
    }
    let origins: Vec<_> = tab.origins.iter().filter(|(_, local, kept)| !local.is_empty() || !kept.is_empty()).collect();
    if origins.is_empty() {
        return Ok(());
    }
    cdp.call("Page.enable", json!({}), Some(session))?;
    let patterns: Vec<Pattern> = origins.iter().map(|(origin, _, _)| Pattern::request(format!("{origin}/*"))).collect();
    fetch::enable(cdp, session, &patterns)?;
    cdp.set_decider(session, Some(Box::new(|_: &Paused| Decision::Fulfill(Fulfill::html(200, storage::BLANK_DOCUMENT)))));
    for (origin, local, kept) in origins {
        let mark = cdp.events().len();
        let navigated = cdp.call("Page.navigate", json!({ "url": origin }), Some(session))?;
        if let Some(error) = navigated.get("errorText").and_then(Value::as_str).filter(|error| !error.is_empty()) {
            return Err(format!("teleport: {origin}: {error}\n"));
        }
        cdp.wait_load_since(session, mark)?;
        let list = |items: &Pairs| Value::Array(items.iter().map(|(name, value)| json!({ "name": name, "value": value })).collect());
        let expression = format!("({HYDRATE_SCRIPT})({}, {}, {})", json!(origin), list(local), list(kept));
        let result = storage::evaluate(cdp, session, &expression)?;
        storage::admitted(cdp.guard(), result, Some(origin))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_patterns_match_domains() {
        assert!(domain_matches("*", "anything.example"));
        assert!(domain_matches("*.example.com", "example.com"));
        assert!(domain_matches("*.example.com", ".example.com"));
        assert!(domain_matches("*.example.com", "login.example.com"));
        assert!(!domain_matches("*.example.com", "badexample.com"));
        assert!(domain_matches("example.com", ".example.com"));
        assert!(!domain_matches("example.com", "login.example.com"));
        assert!(domain_matches("*example.com", "badexample.com"));
        assert!(domain_matches("login.*.com", "login.example.com"));
    }

    #[test]
    fn exclusions_win_over_inclusions() {
        let filter = Filter { include: vec!["*".into()], exclude: vec!["secret.example.com".into()] };
        assert!(filter.admits("app.example.com"));
        assert!(!filter.admits("secret.example.com"));
        assert!(!filter.admits(".secret.example.com"));
        let open = Filter { include: vec![], exclude: vec!["*.tracker.test".into()] };
        assert!(open.admits("app.example.com"));
        assert!(!open.admits("ads.tracker.test"));
    }

    #[test]
    fn a_tab_round_trips_through_parse() {
        let tab = parse(&Protected::default(), r#"{"teleport":1,"url":"https://app.example/cb?code=C","cookies":[{"name":"s","value":"v","domain":"app.example","path":"/","expires":-1,"httpOnly":true,"secure":true,"sameSite":"Lax"}],"origins":[{"origin":"https://app.example","localStorage":[{"name":"a","value":"1"}],"sessionStorage":[{"name":"b","value":"2"}]}]}"#).unwrap();
        assert_eq!(tab.url, "https://app.example/cb?code=C");
        assert_eq!(tab.cookies.len(), 1);
        assert_eq!(tab.cookies[0]["name"], "s");
        assert_eq!(tab.origins, vec![("https://app.example".to_string(), vec![("a".into(), "1".into())], vec![("b".into(), "2".into())])]);
    }

    #[test]
    fn a_tab_is_refused_without_a_web_url_or_in_a_new_format() {
        let guard = Protected::default();
        assert!(parse(&guard, "nope").unwrap_err().starts_with("teleport: the tab is not JSON"));
        assert_eq!(parse(&guard, r#"{"cookies":[]}"#).err().unwrap(), "teleport: the tab has no url\n");
        assert_eq!(parse(&guard, r#"{"url":"ftp://a.example/"}"#).err().unwrap(), "teleport: ftp://a.example/ is not an http or https page\n");
        assert!(parse(&guard, r#"{"url":"file:///etc/passwd"}"#).unwrap_err().starts_with("slicc: refused"));
        assert_eq!(parse(&guard, r#"{"teleport":2,"url":"https://a.example/"}"#).err().unwrap(), "teleport: tab format 2 is not supported\n");
        assert!(parse(&guard, r#"{"url":"https://seven.sliccy.ai/"}"#).unwrap_err().starts_with("slicc: refused"));
    }

    #[test]
    fn the_completed_page_is_a_data_url() {
        let url = completed_url();
        assert!(url.starts_with("data:text/html;charset=utf-8,%3C%21doctype"));
        assert!(!url.contains(' '));
        assert!(!url.contains('#'));
    }
}
