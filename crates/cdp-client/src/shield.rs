use crate::net::base64_decode;
use crate::protected::Protected;
use serde_json::Value;
use std::collections::BTreeSet;

const ORIGIN_KEYS: &[&str] = &[
    "origin",
    "securityOrigin",
    "ownerOrigin",
    "issuerOrigin",
    "topLevelOrigin",
    "topLevelSite",
    "embeddedOrigin",
    "requestingOrigin",
    "scopeURL",
    "manifestId",
];

const FREE_FORM: &[&str] = &[
    "expression",
    "arguments",
    "value",
    "headers",
    "postData",
    "functionDeclaration",
    "source",
    "text",
    "body",
    "data",
    "message",
];

const BODY_METHODS: &[&str] = &[
    "Network.getResponseBody",
    "Network.searchInResponseBody",
    "Network.streamResourceContent",
    "Network.getResponseBodyForInterception",
    "Network.takeResponseBodyForInterceptionAsStream",
    "Network.getRequestPostData",
    "Network.replayXHR",
    "Fetch.getResponseBody",
    "Fetch.takeResponseBodyAsStream",
    "Audits.getEncodedResponse",
];

const INTERCEPTION_METHODS: &[&str] = &[
    "Fetch.fulfillRequest",
    "Fetch.failRequest",
    "Fetch.continueRequest",
    "Fetch.continueWithAuth",
    "Fetch.continueResponse",
    "Fetch.getResponseBody",
    "Fetch.takeResponseBodyAsStream",
    "Network.continueInterceptedRequest",
    "Network.getResponseBodyForInterception",
    "Network.takeResponseBodyForInterceptionAsStream",
];

const COOKIE_SETTERS: &[&str] = &[
    "Network.setCookie",
    "Network.setCookies",
    "Network.deleteCookies",
    "Storage.setCookies",
    "Page.deleteCookie",
];

const RESPONSE_COOKIE_WRITERS: &[&str] = &[
    "Fetch.fulfillRequest",
    "Fetch.continueResponse",
    "Network.continueInterceptedRequest",
];

const COOKIE_READERS: &[&str] = &[
    "Network.getCookies",
    "Network.getAllCookies",
    "Storage.getCookies",
    "Page.getCookies",
];

pub const NEVER_FORWARD: &[&str] = &[
    "BackgroundService.clearEvents",
    "Emulation.addScreen",
    "Emulation.getScreenInfos",
    "Emulation.removeScreen",
    "Emulation.setPrimaryScreen",
    "Emulation.updateScreen",
    "Network.deleteDeviceBoundSession",
    "Network.enableDeviceBoundSessions",
    "ServiceWorker.stopAllWorkers",
    "Storage.getPrivateVerificationTokens",
    "Storage.getTrustTokens",
    "Browser.addMockCamera",
    "Browser.addPrivacySandboxEnrollmentOverride",
    "Browser.close",
    "Browser.crash",
    "Browser.crashGpuProcess",
    "Browser.executeBrowserCommand",
    "Browser.getBrowserCommandLine",
    "Browser.setDockTile",
    "Browser.setGlobalPrivacyControl",
    "Cast.*",
    "Extensions.*",
    "Memory.forciblyPurgeJavaScriptMemory",
    "Memory.getAllTimeSamplingProfile",
    "Memory.getDOMCountersForLeakDetection",
    "Memory.getBrowserSamplingProfile",
    "Memory.getSamplingProfile",
    "Memory.prepareForLeakDetection",
    "Memory.setPressureNotificationsSuppressed",
    "Memory.simulatePressureNotification",
    "Memory.startSampling",
    "Memory.stopSampling",
    "Network.clearBrowserCache",
    "PWA.changeAppUserSettings",
    "PWA.install",
    "PWA.launch",
    "PWA.launchFilesInApp",
    "PWA.openCurrentPageInApp",
    "PWA.uninstall",
    "Page.setDownloadBehavior",
    "Security.setIgnoreCertificateErrors",
    "Security.setOverrideCertificateErrors",
    "SystemInfo.getInfo",
    "SystemInfo.getProcessInfo",
    "Target.exposeDevToolsProtocol",
    "Target.getDevToolsTarget",
    "Target.openDevTools",
    "Target.sendMessageToTarget",
    "Target.setRemoteLocations",
    "Tethering.*",
    "Tracing.*",
];

pub fn never_forward(method: &str) -> bool {
    NEVER_FORWARD.iter().any(|entry| match entry.strip_suffix(".*") {
        Some(domain) => method.split_once('.').is_some_and(|(prefix, _)| prefix == domain),
        None => *entry == method,
    })
}

pub fn browser_wide(
    method: &str,
    params: &Value,
    session_id: Option<&str>,
    contexts: &BTreeSet<String>,
) -> Option<String> {
    let own = params
        .get("browserContextId")
        .and_then(|v| v.as_str())
        .is_some_and(|id| contexts.contains(id));
    let reason = match method {
        "Target.exposeDevToolsProtocol" => {
            "Target.exposeDevToolsProtocol would give a page the whole browser"
        }
        "Target.sendMessageToTarget" => {
            "Target.sendMessageToTarget is refused: attach with flatten: true instead"
        }
        "Target.attachToBrowserTarget" => {
            "Target.attachToBrowserTarget would give a page the whole browser"
        }
        _ if method.starts_with("Tracing.") || method.starts_with("Extensions.") => "client routes do not control browser tracing or extensions",
        "Browser.close" | "Browser.executeBrowserCommand" | "Browser.setDockTile"
        | "PWA.install" | "PWA.launch" | "PWA.uninstall" | "ServiceWorker.stopAllWorkers" => "this command changes shared browser state",
        "Browser.cancelDownload" if session_id.is_some() => "download cancellation requires a browser route",
        "Network.clearBrowserCookies" => "Network.clearBrowserCookies would clear seven's cookies",
        "Network.clearBrowserCache" => "Network.clearBrowserCache would clear seven's cache",
        "Storage.clearCookies" if !own => "Storage.clearCookies would clear seven's cookies",
        "Browser.resetPermissions" if !own => {
            "Browser.resetPermissions would reset seven's permissions"
        }
        "Browser.setPermission" | "Browser.grantPermissions"
            if !own && params.get("origin").and_then(|v| v.as_str()).is_none() =>
        {
            "browser-wide permissions would reach seven's origin"
        }
        "Network.setRequestInterception" => {
            "Network.setRequestInterception would hand out seven's requests; use Fetch on a page session"
        }
        "Network.getResponseBodyForInterception" | "Network.takeResponseBodyForInterceptionAsStream" => {
            "legacy Network interception bodies are refused; use Fetch on a page session"
        }
        _ if method.starts_with("Fetch.") && session_id.is_none() => {
            "Fetch on the browser itself would intercept seven's requests; use a page session"
        }
        _ if never_forward(method) => "this command is outside the client command scope",
        _ => return None,
    };
    Some(format!("slicc: refused: {reason}\n"))
}

pub fn network_state(method: &str, params: &Value) -> bool {
    method == "Network.emulateNetworkConditions"
        && params.as_object().is_some_and(|object| {
            object.len() == 4
                && object.get("offline").is_some_and(Value::is_boolean)
                && object.get("latency").and_then(Value::as_i64) == Some(0)
                && object.get("downloadThroughput").and_then(Value::as_i64) == Some(-1)
                && object.get("uploadThroughput").and_then(Value::as_i64) == Some(-1)
        })
}

pub fn persistent_capability(method: &str) -> bool {
    match method.split_once('.') {
        Some(("Emulation", command)) => !matches!(command, "canEmulate" | "getScreenInfos"),
        Some(("Network", command)) => {
            command.starts_with("set") && !matches!(command, "setCookie" | "setCookies")
                || command.starts_with("emulate")
                || matches!(command, "overrideNetworkState" | "clearAcceptedEncodings")
        }
        Some(("Page", command)) => {
            command.starts_with("addScriptToEvaluateOn")
                || command.starts_with("set") && !matches!(command, "setDocumentContent" | "setLifecycleEventsEnabled")
                || command == "startScreencast"
        }
        Some(("Runtime", command)) => command == "addBinding" || command.starts_with("set"),
        Some(("Debugger", command)) => command.starts_with("set"),
        Some(("Input" | "Security", command)) => command.starts_with("set"),
        Some(("Overlay", command)) => !matches!(command, "enable" | "disable" | "hideHighlight" | "getHighlightObjectForTest" | "getGridHighlightObjectsForTest" | "getSourceOrderHighlightObjectForTest"),
        Some(("Browser", command)) => matches!(command, "setDownloadBehavior" | "setWindowBounds" | "setContentsSize"),
        Some(("Profiler", command)) => matches!(command, "start" | "startPreciseCoverage"),
        Some(("HeapProfiler", command)) => matches!(command, "startSampling" | "startTrackingHeapObjects" | "takeHeapSnapshot"),
        _ => false,
    }
}

pub fn body_method(method: &str) -> bool {
    BODY_METHODS.contains(&method)
}

pub fn interception_method(method: &str) -> bool {
    INTERCEPTION_METHODS.contains(&method)
}

pub fn answers_interception(method: &str) -> bool {
    interception_method(method) && !method.contains("ResponseBody")
}

pub fn cookie_method(method: &str) -> bool {
    COOKIE_SETTERS.contains(&method)
}

pub fn response_cookie_writer(method: &str) -> bool {
    RESPONSE_COOKIE_WRITERS.contains(&method)
}

pub fn cookie_reader(method: &str) -> bool {
    COOKIE_READERS.contains(&method)
}

pub fn request_key(params: &Value) -> Option<String> {
    params
        .get("requestId")
        .or_else(|| params.get("interceptionId"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

pub fn request_url(params: &Value) -> Option<String> {
    params
        .pointer("/request/url")
        .or_else(|| params.pointer("/response/url"))
        .or_else(|| params.get("url"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

pub fn web_socket_as_http(url: &str) -> String {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("wss:") {
        format!("https:{}", &url[4..])
    } else if lower.starts_with("ws:") {
        format!("http:{}", &url[3..])
    } else {
        url.to_string()
    }
}

fn url_protected(guard: &Protected, text: &str) -> bool {
    guard.url_read_only(text) || guard.url_read_only(&web_socket_as_http(text))
}

pub fn mentions(guard: &Protected, value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains(':') && url_protected(guard, text),
        Value::Array(items) => items.iter().any(|item| mentions(guard, item)),
        Value::Object(map) => map.values().any(|item| mentions(guard, item)),
        _ => false,
    }
}

pub(crate) fn decode_percent(text: &str) -> String {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() && bytes[index + 1].is_ascii_hexdigit() && bytes[index + 2].is_ascii_hexdigit() {
            if let Ok(hex) = std::str::from_utf8(&bytes[index + 1..index + 3]) {
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                index += 3;
                continue;
            }
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

struct OutboundText {
    text: String,
    ampersands: Vec<usize>,
}

impl OutboundText {
    fn decode(&self) -> Self {
        let bytes = self.text.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut ampersands = Vec::new();
        let mut marks = self.ampersands.iter().peekable();
        let mut index = 0;
        while index < bytes.len() {
            let byte = |at: usize| {
                let escape = bytes.get(at..at + 3)?;
                if escape[0] != b'%' || !escape[1].is_ascii_hexdigit() || !escape[2].is_ascii_hexdigit() { return None }
                u8::from_str_radix(std::str::from_utf8(&escape[1..]).ok()?, 16).ok()
            };
            if let Some(first) = byte(index) {
                let width = match first { 0..=127 => 1, 194..=223 => 2, 224..=239 => 3, 240..=244 => 4, _ => 0 };
                let mut decoded = [first, 0, 0, 0];
                let valid = width > 0 && (1..width).all(|at| byte(index + at * 3).is_some_and(|byte| { decoded[at] = byte; true }))
                    && std::str::from_utf8(&decoded[..width]).is_ok();
                if valid {
                    out.extend_from_slice(&decoded[..width]);
                    index += width * 3;
                    continue;
                }
            }
            while marks.peek().is_some_and(|mark| **mark < index) { marks.next(); }
            if marks.peek().is_some_and(|mark| **mark == index) {
                ampersands.push(out.len());
                marks.next();
            }
            out.push(bytes[index]);
            index += 1;
        }
        Self { text: String::from_utf8(out).unwrap(), ampersands }
    }

    fn copy_span(&self, out: &mut Self, from: usize, end: usize, marks: &mut std::iter::Peekable<std::slice::Iter<'_, usize>>) {
        while marks.peek().is_some_and(|mark| **mark < from) { marks.next(); }
        while marks.peek().is_some_and(|mark| **mark < end) {
            out.ampersands.push(out.text.len() + *marks.next().unwrap() - from);
        }
        out.text.push_str(&self.text[from..end]);
    }
}

pub fn redact_text(guard: &Protected, text: &str) -> (String, bool) {
    let prefixes: Vec<String> = guard.redaction_schemes().chain(["ws", "wss", "about"])
        .map(|scheme| format!("{scheme}:")).collect();
    let normalized = text.replace("\\/", "/");
    let ampersands = normalized.match_indices('&').map(|(at, _)| at).collect();
    let mut current = OutboundText { text: normalized, ampersands };
    let mut verified = OutboundText { text: current.text.clone(), ampersands: current.ampersands.clone() };
    let mut protected = false;
    let mut layer = 0;
    loop {
        let (redacted, found) = redact_decoded(guard, &current, &prefixes, false, layer > 0);
        protected |= found;
        current = redacted;
        let decoded = current.decode();
        let checked = verified.decode();
        if decoded.text == current.text && checked.text == verified.text {
            let (redacted, found) = redact_decoded(guard, &current, &prefixes, true, layer > 0);
            protected |= found;
            return (if protected { redacted.text } else { text.to_string() }, protected);
        }
        if layer == 5 { return (String::new(), true) }
        layer += 1;
        current = decoded;
        verified = checked;
    }
}

const NEUTRAL: [&str; 3] = ["https://a.ordinary.invalid/", "https://b.ordinary.invalid/", "http://a.ordinary.invalid/"];

pub fn sheet_reference(guard: &Protected, value: &str) -> (bool, String) {
    let [a, b, plain] = NEUTRAL.map(|n| url::Url::parse(n).ok().and_then(|n| n.join(value).ok()));
    let (Some(a), Some(b)) = (a, b) else { return (guard.url_read_only(value), String::new()) };
    let candidates: Vec<url::Url> = match url::Url::parse(value) {
        Ok(url) => vec![url],
        Err(_) if a.host_str() == b.host_str() => [Some(a), plain].into_iter().flatten().collect(),
        Err(_) => Vec::new(),
    };
    let hit = candidates.iter().find(|url| guard.url_read_only(url.as_str()));
    let Some(url) = hit.or(candidates.first()) else { return (false, String::new()) };
    (hit.is_some(), guard.engine().and_then(|e| e.url_class(url.as_str()).origin).unwrap_or_default())
}

pub fn cut_sheet_fields(guard: &Protected, map: &mut serde_json::Map<String, Value>, all: bool, marked: &dyn Fn(&str) -> bool) {
    for (key, value) in map.iter_mut() {
        let Some(text) = value.as_str().filter(|_| key.to_ascii_lowercase().ends_with("url")) else { continue };
        let (protected, origin) = sheet_reference(guard, text);
        if all || protected || marked(text) {
            *value = Value::String(if key == "sourceMapURL" { String::new() } else { origin });
        }
    }
}

fn css_normalized(text: &str) -> String {
    let mut decoded = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            decoded.push(ch);
            continue;
        }
        let mut hex = String::new();
        while hex.len() < 6 && chars.peek().is_some_and(char::is_ascii_hexdigit) { hex.push(chars.next().unwrap_or_default()); }
        if !hex.is_empty() {
            if chars.peek().is_some_and(|ch| ch.is_whitespace()) { chars.next(); }
            decoded.push(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).filter(|ch| *ch != '\0').unwrap_or('\u{fffd}'));
        } else if let Some(next) = chars.next() {
            if next != '\n' { decoded.push(next); }
        } else {
            decoded.push('\\');
        }
    }
    let mut out = String::with_capacity(decoded.len());
    let mut rest = decoded.as_str();
    while let Some(ch) = rest.chars().next() {
        if rest.starts_with("//") && !out.ends_with('/') && !css_scheme_before(&out) {
            out.push_str("https://");
            rest = &rest[2..];
            continue;
        }
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

fn css_scheme_before(text: &str) -> bool {
    let Some(head) = text.strip_suffix(':') else { return false };
    let scheme = &head[head.trim_end_matches(|ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.')).len()..];
    scheme.chars().next().is_some_and(|ch| ch.is_ascii_alphabetic())
}

fn css_found(guard: &Protected, text: &str) -> bool {
    redact_text(guard, text).1 || redact_text(guard, &css_normalized(text)).1
}

fn css_run(guard: &Protected, run: &str) -> Option<String> {
    let (redacted, found) = redact_text(guard, run);
    if found { return Some(redacted) }
    let (redacted, found) = redact_text(guard, &css_normalized(run));
    found.then(|| css_safe(&redacted))
}

fn css_safe(text: &str) -> String {
    text.chars().filter(|ch| !matches!(ch, '"' | '\'' | '\\' | '(' | ')' | '\n' | '\r')).collect()
}

fn redact_css_plain(guard: &Protected, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut start = None;
    for (at, ch) in text.char_indices().chain([(text.len(), ' ')]) {
        if !text_boundary(ch) {
            start.get_or_insert(at);
            continue;
        }
        if let Some(from) = start.take() {
            let run = &text[from..at];
            out.push_str(&css_run(guard, run).unwrap_or_else(|| run.to_string()));
        }
        if at < text.len() { out.push(ch); }
    }
    out
}

pub fn redact_css(guard: &Protected, text: &str) -> String {
    if !css_found(guard, text) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut plain = 0;
    let mut index = 0;
    while index < text.len() {
        let Some((body, end)) = css_token(text, index) else {
            index += text[index..].chars().next().map_or(1, char::len_utf8);
            continue;
        };
        let trailing = text[plain..index].char_indices().rev().find(|(_, ch)| text_boundary(*ch)).map_or(plain, |(at, ch)| plain + at + ch.len_utf8());
        if trailing < index && css_found(guard, &text[trailing..index]) {
            let stop = text[index..].char_indices().find_map(|(at, ch)| text_boundary(ch).then_some(index + at)).unwrap_or(text.len());
            if stop > index {
                out.push_str(&redact_css_plain(guard, &text[plain..stop]));
                plain = stop;
                index = stop;
                continue;
            }
        }
        out.push_str(&redact_css_plain(guard, &text[plain..index]));
        out.push_str(&text[index..body.0]);
        out.push_str(&redact_css_token(guard, &text[body.0..body.1]));
        out.push_str(&text[body.1..end]);
        plain = end;
        index = end;
    }
    out.push_str(&redact_css_plain(guard, &text[plain..]));
    out
}

fn css_token(text: &str, at: usize) -> Option<((usize, usize), usize)> {
    let bytes = text.as_bytes();
    let escaped_scan = |from: usize, stop: &dyn Fn(u8) -> bool| {
        let mut index = from;
        while index < bytes.len() {
            if bytes[index] == b'\\' { index += 2; continue }
            if stop(bytes[index]) { return Some(index) }
            index += 1;
        }
        None
    };
    if text[at..].starts_with("/*") {
        let end = text[at + 2..].find("*/").map(|found| at + 2 + found);
        return Some(match end { Some(end) => ((at + 2, end), end + 2), None => ((at + 2, text.len()), text.len()) });
    }
    if matches!(bytes[at], b'"' | b'\'') {
        let quote = bytes[at];
        return Some(match escaped_scan(at + 1, &|byte| byte == quote || matches!(byte, b'\n' | b'\r' | 0x0c)) {
            Some(end) if bytes[end] == quote => ((at + 1, end), end + 1),
            Some(end) => ((at + 1, end), end),
            None => ((at + 1, text.len()), text.len()),
        });
    }
    let named = text.get(at..at + 4).is_some_and(|name| name.eq_ignore_ascii_case("url("));
    let previous = text[..at].chars().next_back();
    if !named || previous.is_some_and(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_' | '\\') || !ch.is_ascii()) {
        return None;
    }
    let first = text[at + 4..].find(|ch: char| !ch.is_whitespace()).map(|found| at + 4 + found);
    if first.is_none_or(|first| matches!(bytes[first], b'"' | b'\'')) {
        return None;
    }
    Some(match escaped_scan(at + 4, &|byte| byte == b')') {
        Some(end) => ((at + 4, end), end + 1),
        None => ((at + 4, text.len()), text.len()),
    })
}

fn redact_css_token(guard: &Protected, body: &str) -> String {
    let normalized = css_normalized(body);
    if normalized != body {
        if let Some(hit) = first_hit(guard, &normalized, true) { return css_safe(&hit) }
    }
    first_hit(guard, body, false).unwrap_or_else(|| body.to_string())
}

fn first_hit(guard: &Protected, body: &str, spaced: bool) -> Option<String> {
    let mut start = None;
    for (at, ch) in body.char_indices().chain([(body.len(), ' ')]) {
        if !text_boundary(ch) {
            start.get_or_insert(at);
            continue;
        }
        if let Some(from) = start.take() {
            let (redacted, found) = redact_text(guard, &body[from..at]);
            let rest = &body[at..];
            if found { return Some(format!("{}{redacted}{}", &body[..from], if spaced && rest.trim().is_empty() { rest } else { "" })) }
        }
    }
    None
}

fn text_boundary(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\'')
}

fn host_character(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '.' | '。' | '．' | '｡' | '-' | '_')
}

fn redact_decoded(guard: &Protected, current: &OutboundText, prefixes: &[String], hosts: bool, layered: bool) -> (OutboundText, bool) {
    let text = current.text.as_str();
    let lower = text.to_ascii_lowercase();
    let mut out = OutboundText { text: String::with_capacity(text.len()), ampersands: Vec::new() };
    let mut marks = current.ampersands.iter().peekable();
    let mut delimiters = current.ampersands.iter().peekable();
    let mut from = 0;
    let mut index = 0;
    let mut protected = false;
    let longest = prefixes.iter().map(String::len).max().unwrap_or(0);
    let mut colon = lower.find(':').unwrap_or(text.len());
    while index < text.len() {
        let ch = text[index..].chars().next().unwrap();
        if text_boundary(ch) { index += ch.len_utf8(); continue }
        let run_end = text[index..].char_indices().find_map(|(at, ch)| text_boundary(ch).then_some(index + at)).unwrap_or(text.len());
        let mut web_seen = false;
        let mut query = false;
        let mut fragment = false;
        while index < run_end {
            if colon < index { colon = lower[index..].find(':').map_or(text.len(), |at| index + at); }
            let prefix = (colon - index < longest).then(|| prefixes.iter().find(|prefix| {
                if !lower[index..run_end].starts_with(prefix.as_str()) { return false }
                let web = matches!(prefix.as_str(), "http:" | "https:" | "ws:" | "wss:");
                let previous = text[..index].chars().next_back();
                (web || previous.is_none_or(|ch| !ch.is_alphanumeric() && !matches!(ch, '_' | '+' | '-' | '.')))
                    && index + prefix.len() < run_end
            })).flatten();
            if let Some(prefix) = prefix {
                let start = index;
                let mut authority = index + prefix.len();
                while let Some(inner) = prefixes.iter().find(|prefix| lower[authority..run_end].starts_with(prefix.as_str())) {
                    authority += inner.len();
                }
                while authority < run_end && matches!(text.as_bytes()[authority], b'/' | b'\\') { authority += 1; }
                let end = text[authority..run_end].find(['/', '\\', '?', '#']).map_or(run_end, |at| authority + at);
                let raw = &text[start..end];
                let mapped = web_socket_as_http(raw);
                let hidden = url_protected(guard, raw) || guard.unparseable(raw) && guard.url(raw);
                let nested = web_seen;
                web_seen = true;
                index = end;
                if hidden {
                    let origin = url::Url::parse(&mapped).ok()
                        .map(|url| url.origin().ascii_serialization())
                        .filter(|origin| origin != "null")
                        .unwrap_or_else(|| "about:blank".into());
                    while delimiters.peek().is_some_and(|mark| **mark < index) { delimiters.next(); }
                    let end = if nested && layered { delimiters.peek().map_or(run_end, |mark| (**mark).min(run_end)) } else { run_end };
                    current.copy_span(&mut out, from, start, &mut marks);
                    out.text.push_str(&origin);
                    from = end;
                    index = end;
                    protected = true;
                }
                continue;
            }
            let slashed = matches!(text.as_bytes()[index..run_end], [b'/' | b'\\', b'/' | b'\\', ..]);
            if let Some((host_end, origin)) = slashed.then(|| scheme_relative(guard, text, index, run_end)).flatten() {
                let start = index;
                let nested = web_seen;
                web_seen = true;
                index = host_end;
                while delimiters.peek().is_some_and(|mark| **mark < index) { delimiters.next(); }
                let end = if nested && layered { delimiters.peek().map_or(run_end, |mark| (**mark).min(run_end)) } else { run_end };
                current.copy_span(&mut out, from, start, &mut marks);
                out.text.push_str(&origin);
                from = end;
                index = end;
                protected = true;
                continue;
            }
            let ch = text[index..].chars().next().unwrap();
            if hosts && (!web_seen || query) && (host_character(ch) || ch == '[') {
                let start = index;
                let previous = text[..start].chars().next_back();
                let boundary = previous.is_none_or(|ch| !host_character(ch) && !matches!(ch, '@' | '/' | '\\'));
                let host_end = if ch == '[' {
                    text[start..run_end].find(']').map_or(run_end, |at| start + at + 1)
                } else {
                    text[start..run_end].char_indices().find_map(|(at, ch)| (!host_character(ch)).then_some(start + at)).unwrap_or(run_end)
                };
                index = host_end;
                if boundary && guard.redaction_host(&text[start..host_end]) {
                    if text.as_bytes().get(index) == Some(&b':') {
                        index += 1;
                        while index < run_end && text.as_bytes()[index].is_ascii_digit() { index += 1; }
                    }
                    while delimiters.peek().is_some_and(|mark| **mark < index) { delimiters.next(); }
                    if web_seen && !fragment && (index == run_end || delimiters.peek().is_some_and(|mark| **mark == index)) { continue }
                    let end = if web_seen && !fragment { delimiters.peek().map_or(run_end, |mark| (**mark).min(run_end)) } else { run_end };
                    current.copy_span(&mut out, from, start, &mut marks);
                    out.text.push_str(&text[start..index]);
                    from = end;
                    index = end;
                    protected = true;
                }
                continue;
            }
            if ch == '?' { query = true; } else if ch == '#' { query = true; fragment = true; }
            index += ch.len_utf8();
        }
    }
    current.copy_span(&mut out, from, text.len(), &mut marks);
    (out, protected)
}

fn scheme_relative(guard: &Protected, text: &str, index: usize, run_end: usize) -> Option<(usize, String)> {
    let previous = text[..index].chars().next_back();
    if previous.is_some_and(|ch| ch.is_alphanumeric() || matches!(ch, '/' | '\\' | ':' | '.' | '_' | '-' | '~' | '%' | '+' | '@')) { return None }
    let slashes = text[index..run_end].bytes().take_while(|byte| matches!(byte, b'/' | b'\\')).count();
    if slashes < 2 { return None }
    let authority = index + slashes;
    let end = text[authority..run_end].find(['/', '\\', '?', '#']).map_or(run_end, |at| authority + at);
    let host = &text[authority..end];
    if host.is_empty() { return None }
    if !["https", "http"].iter().any(|scheme| url_protected(guard, &format!("{scheme}://{host}"))) { return None }
    let [secure, plain] = ["https", "http"].map(|scheme| url::Url::parse(&format!("{scheme}://{host}")).ok());
    let authority = secure.as_ref().and_then(url::Url::host_str).map(|name| {
        let port = secure.as_ref().and_then(url::Url::port).or_else(|| plain.as_ref().and_then(url::Url::port));
        format!("//{name}{}", port.map(|port| format!(":{port}")).unwrap_or_default())
    });
    Some((end, authority.unwrap_or_else(|| "about:blank".into())))
}

fn redact_link(guard: &Protected, text: &str) -> (String, bool) {
    const RELATION: &str = "https://www.sliccy.ai/rel/upskill";
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut index = 0;
    let mut target = false;
    let mut quote = false;
    while index < bytes.len() {
        match bytes[index] {
            b'<' if !quote => target = true,
            b'>' if !quote => target = false,
            b'"' if !target => quote = !quote,
            b';' if !target && !quote => {
                let mut at = index + 1;
                while at < bytes.len() && bytes[at].is_ascii_whitespace() { at += 1; }
                let name = at;
                while at < bytes.len() && bytes[at].is_ascii_alphabetic() { at += 1; }
                let relation = text[name..at].eq_ignore_ascii_case("rel") || text[name..at].eq_ignore_ascii_case("rev");
                while at < bytes.len() && bytes[at].is_ascii_whitespace() { at += 1; }
                if relation && bytes.get(at) == Some(&b'=') {
                    at += 1;
                    while at < bytes.len() && bytes[at].is_ascii_whitespace() { at += 1; }
                    let quoted = bytes.get(at) == Some(&b'"');
                    if quoted { at += 1; }
                    let start = at;
                    while at < bytes.len() && if quoted { bytes[at] != b'"' } else { !bytes[at].is_ascii_whitespace() && !matches!(bytes[at], b';' | b',') } { at += 1; }
                    if &text[start..at] == RELATION { spans.push((start, at)); }
                }
            }
            _ => {}
        }
        index += 1;
    }
    let mut from = 0;
    let mut out = String::new();
    let mut protected = false;
    for (start, end) in spans {
        let (redacted, found) = redact_text(guard, &text[from..start]);
        out.push_str(&redacted);
        out.push_str(&text[start..end]);
        protected |= found;
        from = end;
    }
    let (redacted, found) = redact_text(guard, &text[from..]);
    out.push_str(&redacted);
    (out, protected || found)
}

fn redact_header_block(guard: &Protected, text: &str) -> (String, bool) {
    let mut out = String::new();
    let mut protected = false;
    for line in text.split_inclusive('\n') {
        let (redacted, found) = if let Some((name, value)) = line.split_once(':').filter(|(name, _)| name.eq_ignore_ascii_case("link")) {
            let (value, found) = redact_link(guard, value);
            (format!("{name}:{value}"), found)
        } else { redact_text(guard, line) };
        out.push_str(&redacted);
        protected |= found;
    }
    (out, protected)
}

pub fn scheme_less_protected(guard: &Protected, value: &Value) -> bool {
    let authority = |name: &str, value: &str| (name.eq_ignore_ascii_case("host") || name == ":authority") && ["http", "https"].iter().any(|scheme| guard.url_read_only(&format!("{scheme}://{}/", value.trim())));
    match value {
        Value::Array(items) => items.iter().any(|item| scheme_less_protected(guard, item)),
        Value::Object(map) => {
            map.get("name").and_then(Value::as_str).zip(map.get("value").and_then(Value::as_str)).is_some_and(|(name, value)| authority(name, value))
                || map.iter().any(|(key, item)| {
                    item.as_str().is_some_and(|text| authority(key, text) || matches!(key.as_str(), "headersText" | "requestHeadersText") && text.lines().any(|line| line.split_once(':').is_some_and(|(name, value)| authority(name.trim(), value))))
                        || scheme_less_protected(guard, item)
                })
        }
        _ => false,
    }
}

pub fn redact_css_strings(guard: &Protected, value: &mut Value) {
    match value {
        Value::String(text) => *text = redact_css(guard, text),
        Value::Array(items) => items.iter_mut().for_each(|item| redact_css_strings(guard, item)),
        Value::Object(map) => map.values_mut().for_each(|item| redact_css_strings(guard, item)),
        _ => {}
    }
}

pub fn redact_strings(guard: &Protected, value: &mut Value) -> bool {
    match value {
        Value::String(text) => {
            let (redacted, protected) = redact_text(guard, text);
            *text = redacted;
            protected
        }
        Value::Array(items) => items.iter_mut().fold(false, |found, item| redact_strings(guard, item) || found),
        Value::Object(map) => {
            let protected_url = |item: &Value| item.as_str().is_some_and(|text| redact_text(guard, text).1 || url_protected(guard, text));
            let named_protected = map.iter().any(|(key, item)| {
                key.to_ascii_lowercase().ends_with("url") && protected_url(item)
                    || matches!(key.as_str(), "request" | "response" | "redirectResponse") && item.get("url").is_some_and(protected_url)
            });
            if named_protected {
                map.retain(|key, _| !key.to_ascii_lowercase().ends_with("fragment") && key != "documentURL");
                let protected_title = |item: &Value| item.as_str().is_some_and(|text| guard.url(text) || guard.url(&web_socket_as_http(text)));
                if map.contains_key("title") && map.iter().any(|(key, item)| {
                    key.to_ascii_lowercase().ends_with("url") && protected_title(item)
                        || matches!(key.as_str(), "request" | "response" | "redirectResponse") && item.get("url").is_some_and(protected_title)
                }) {
                    let origin = map.get("url").and_then(Value::as_str).and_then(|text| url::Url::parse(text).ok())
                        .map(|url| url.origin().ascii_serialization()).filter(|origin| origin != "null").unwrap_or_default();
                    map.insert("title".to_string(), Value::String(origin));
                }
            }
            let link_value = map.get("name").and_then(Value::as_str).is_some_and(|name| name.eq_ignore_ascii_case("link"));
            let mut found = named_protected;
            for (key, mut item) in std::mem::take(map) {
                let (key, protected) = redact_text(guard, &key);
                found |= protected;
                if let Some(text) = item.as_str().filter(|_| key.eq_ignore_ascii_case("link") || link_value && key == "value" || matches!(key.as_str(), "headersText" | "requestHeadersText")) {
                    let (redacted, protected) = if matches!(key.as_str(), "headersText" | "requestHeadersText") { redact_header_block(guard, text) } else { redact_link(guard, text) };
                    item = Value::String(redacted);
                    found |= protected;
                } else { found |= redact_strings(guard, &mut item); }
                map.insert(key, item);
            }
            found
        }
        _ => false,
    }
}

pub fn names_protected_storage(guard: &Protected, value: &Value) -> bool {
    match value {
        Value::Array(items) => items
            .iter()
            .any(|item| names_protected_storage(guard, item)),
        Value::Object(map) => map.iter().any(|(key, item)| {
            if FREE_FORM.contains(&key.as_str()) {
                return false;
            }
            if let Some(text) = item.as_str() {
                if ORIGIN_KEYS.contains(&key.as_str()) && url_protected(guard, text) {
                    return true;
                }
                if key == "storageKey" && guard.storage_key(text) {
                    return true;
                }
                if key == "cacheId" && guard.storage_key(text.split('|').next().unwrap_or("")) {
                    return true;
                }
                return false;
            }
            names_protected_storage(guard, item)
        }),
        _ => false,
    }
}

const EVENT_STORAGE_KEYS: &[(&str, &str, bool)] = &[
    ("DOMStorage.domStorageItemAdded", "/storageId/storageKey", false),
    ("DOMStorage.domStorageItemRemoved", "/storageId/storageKey", false),
    ("DOMStorage.domStorageItemUpdated", "/storageId/storageKey", false),
    ("DOMStorage.domStorageItemsCleared", "/storageId/storageKey", false),
    ("Storage.cacheStorageContentUpdated", "/storageKey", true),
    ("Storage.cacheStorageListUpdated", "/storageKey", true),
    ("Storage.indexedDBContentUpdated", "/storageKey", true),
    ("Storage.indexedDBListUpdated", "/storageKey", true),
    ("Storage.storageBucketCreatedOrUpdated", "/bucketInfo/bucket/storageKey", true),
    ("BackgroundService.backgroundServiceEventReceived", "/backgroundServiceEvent/storageKey", true),
];

pub fn event_storage_key_refused(guard: &Protected, method: &str, params: &Value) -> bool {
    EVENT_STORAGE_KEYS.iter().filter(|(name, _, _)| *name == method).any(|(_, path, required)| match params.pointer(path) {
        None => *required,
        Some(key) => !ordinary_storage_key(guard, key),
    })
}

pub fn reply_storage_key_refused(guard: &Protected, method: &str, result: &Value) -> bool {
    match method {
        "Storage.getStorageKeyForFrame" => !result.get("storageKey").is_some_and(|key| ordinary_storage_key(guard, key)),
        "CacheStorage.requestCacheNames" => !result.get("caches").and_then(Value::as_array).is_some_and(|caches| caches.iter().all(|cache| ordinary_cache(guard, cache))),
        _ => false,
    }
}

fn ordinary_storage_key(guard: &Protected, key: &Value) -> bool {
    key.as_str().is_some_and(|key| !guard.storage_key(key))
}

fn ordinary_cache(guard: &Protected, cache: &Value) -> bool {
    cache.get("storageKey").is_some_and(|key| ordinary_storage_key(guard, key))
        && cache.get("cacheId").and_then(Value::as_str).is_some_and(|id| !guard.storage_key(id.split('|').next().unwrap_or("")))
        && cache.get("storageBucket").is_none_or(|bucket| bucket.get("storageKey").is_some_and(|key| ordinary_storage_key(guard, key)))
}

fn host_of(text: &str) -> Option<String> {
    url::Url::parse(text)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
}

fn site_protected(guard: &Protected, site: &str) -> bool {
    url_protected(guard, site) || host_of(site).is_some_and(|host| guard.cookie_domain(&host))
}

pub fn cookie_protected(guard: &Protected, cookie: &Value) -> bool {
    if let Some(domain) = cookie.get("domain").and_then(|v| v.as_str()) {
        if guard.cookie_scope(domain) {
            return true;
        }
    }
    if let Some(url) = cookie.get("url").and_then(|v| v.as_str()) {
        if url_protected(guard, url) || host_of(url).is_some_and(|host| guard.cookie_domain(&host)) {
            return true;
        }
    }
    match cookie.get("partitionKey") {
        Some(Value::String(site)) => site_protected(guard, site),
        Some(key) => key
            .get("topLevelSite")
            .and_then(|v| v.as_str())
            .is_some_and(|site| site_protected(guard, site)),
        None => false,
    }
}

pub fn command_url_refusal<'a>(guard: &'a Protected, params: &Value, method: &str) -> Option<&'a str> {
    let filtered = cookie_reader(method);
    let protected = |url: &str| {
        if method == "Slicc.action" { guard.url_read_only(url) } else { guard.url(url) }
    };
    let urls = params.get("url").and_then(Value::as_str).into_iter().chain(
        params.get("urls").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)
    );
    for url in urls {
        if protected(url) && (!filtered || guard.unparseable(url)) {
            return Some(guard.refusal_for_url(url));
        }
        let mapped = web_socket_as_http(url);
        if protected(&mapped) && (!filtered || guard.unparseable(&mapped)) {
            return Some(guard.refusal_for_url(&mapped));
        }
    }
    params.get("cookies").and_then(Value::as_array).into_iter().flatten()
        .find_map(|cookie| command_url_refusal(guard, cookie, method))
}

const SCT_ORIGINS: &[&str] = &["Embedded in certificate", "TLS extension", "OCSP response"];

#[derive(Clone, Copy)]
enum LoadedScope {
    Any,
    ScriptParsed,
    Paused,
    StackTrace,
    CallFrames,
    CallFrame,
    ConsoleProfileFinished,
    Profile,
    ProfileNodes,
    ProfileNode,
    ProfileFrame,
    StyleSheetAdded,
    StyleSheetHeader,
    SecurityDetails,
    Timestamps,
    Timestamp,
}

pub fn loaded_urls_protected(guard: &Protected, value: &Value) -> bool {
    loaded_urls_in(guard, value, LoadedScope::Any, None)
}

pub fn event_urls_protected(guard: &Protected, method: &str, params: &Value) -> bool {
    attributed_event_urls_protected(guard, method, params, None)
}

type DisplayLabel<'a> = Option<&'a dyn Fn(&str, &str) -> bool>;

pub(crate) fn attributed_event_urls_protected(guard: &Protected, method: &str, params: &Value, label: DisplayLabel<'_>) -> bool {
    let scope = match method {
        "Debugger.scriptParsed" | "Debugger.scriptFailedToParse" => LoadedScope::ScriptParsed,
        "Debugger.paused" => LoadedScope::Paused,
        "Profiler.consoleProfileFinished" => LoadedScope::ConsoleProfileFinished,
        "CSS.styleSheetAdded" => LoadedScope::StyleSheetAdded,
        _ => LoadedScope::Any,
    };
    loaded_urls_in(guard, params, scope, label)
}

fn loaded_urls_in(guard: &Protected, value: &Value, scope: LoadedScope, label: DisplayLabel<'_>) -> bool {
    match value {
        Value::Array(items) => {
            let next = match scope {
                LoadedScope::Timestamps => LoadedScope::Timestamp,
                LoadedScope::CallFrames => LoadedScope::CallFrame,
                LoadedScope::ProfileNodes => LoadedScope::ProfileNode,
                _ => LoadedScope::Any,
            };
            items.iter().any(|item| loaded_urls_in(guard, item, next, label))
        }
        Value::Object(items) => items.iter().any(|(key, item)| {
            if FREE_FORM.contains(&key.as_str()) {
                return false;
            }
            if let ("url", Some(label)) = (key.as_str(), label) {
                if matches!(scope, LoadedScope::ScriptParsed) && items.contains_key("embedderName") { return !item.is_string() }
                let id = match scope {
                    LoadedScope::CallFrame => value.get("scriptId").or_else(|| value.pointer("/location/scriptId")),
                    LoadedScope::ProfileFrame => value.get("scriptId"),
                    _ => None,
                };
                if id.and_then(Value::as_str).zip(item.as_str()).is_some_and(|(id, url)| label(id, url)) { return false }
            }
            if matches!(scope, LoadedScope::StyleSheetHeader) {
                if label.is_some() {
                    if key == "sourceURL" && (value["isInline"] == true || value["hasSourceURL"] == true) { return !item.is_string() }
                    if key == "sourceMapURL" && item.as_str().is_some_and(|url| url::Url::parse(url) == Err(url::ParseError::RelativeUrlWithoutBase)) { return false }
                }
                if key == "origin" { return !matches!(item.as_str(), Some("regular" | "user-agent" | "injected" | "inspector")) }
                if matches!(key.as_str(), "sourceURL" | "sourceMapURL") {
                    return item.as_str().is_none_or(|url| !url.is_empty() && (guard.sheet_withheld(url) || guard.sheet_withheld(&web_socket_as_http(url))));
                }
            }
            if matches!(scope, LoadedScope::Timestamp) && key == "origin" && item.as_str().is_some_and(|text| SCT_ORIGINS.contains(&text)) {
                return false;
            }
            if matches!(key.as_str(), "url" | "scriptURL" | "scopeURL" | "origin" | "securityOrigin") {
                if let Some(url) = item.as_str() {
                    return guard.url(url) || guard.url(&web_socket_as_http(url));
                }
            }
            let next = match (scope, key.as_str()) {
                (LoadedScope::ScriptParsed, "stackTrace") | (LoadedScope::Paused, "asyncStackTrace") | (LoadedScope::StackTrace, "parent") => LoadedScope::StackTrace,
                (LoadedScope::Paused | LoadedScope::StackTrace, "callFrames") => LoadedScope::CallFrames,
                (LoadedScope::ConsoleProfileFinished, "profile") => LoadedScope::Profile,
                (LoadedScope::Profile, "nodes") => LoadedScope::ProfileNodes,
                (LoadedScope::ProfileNode, "callFrame") => LoadedScope::ProfileFrame,
                (LoadedScope::StyleSheetAdded, "header") => LoadedScope::StyleSheetHeader,
                (_, "securityDetails") => LoadedScope::SecurityDetails,
                (LoadedScope::SecurityDetails, "signedCertificateTimestampList") => LoadedScope::Timestamps,
                _ => LoadedScope::Any,
            };
            loaded_urls_in(guard, item, next, label)
        }),
        _ => false,
    }
}

pub fn cookie_refused(guard: &Protected, params: &Value) -> bool {
    match params.get("cookies").and_then(|v| v.as_array()) {
        Some(cookies) => cookies.iter().any(|cookie| cookie_protected(guard, cookie)),
        None => cookie_protected(guard, params),
    }
}

pub fn storage_domain(method: &str) -> bool {
    ["Storage.", "IndexedDB.", "CacheStorage.", "DOMStorage.", "FileSystem."].iter().any(|prefix| method.starts_with(prefix))
}

fn cookie_issue_hidden(guard: &Protected, details: &Value) -> bool {
    let urls = [details.pointer("/request/url"), details.get("cookieUrl")];
    let urls: Vec<&str> = urls.into_iter().flatten().filter_map(Value::as_str).collect();
    let domain = details.pointer("/cookie/domain").and_then(Value::as_str);
    let raw = details.get("rawCookieLine");
    if raw.is_some_and(|line| line.as_str().is_none_or(|line| !cookie_line_usable(line))) {
        return true;
    }
    let attributes = domain_attributes(raw.and_then(Value::as_str).unwrap_or(""));
    if urls.is_empty() && domain.is_none() && attributes.is_empty() {
        return true;
    }
    urls.iter().any(|url| guard.cookie_url(&web_socket_as_http(url)))
        || domain.is_some_and(|domain| guard.cookie_scope(domain))
        || attributes.iter().any(|domain| guard.cookie_scope(domain))
}

pub fn audit_cookie_hidden(guard: &Protected, event: &Value) -> bool {
    if event.get("method").and_then(Value::as_str) != Some("Audits.issueAdded") {
        return false;
    }
    let Some(details) = event.pointer("/params/issue/details").and_then(Value::as_object) else { return false };
    details.iter().any(|(kind, detail)| {
        (kind == "cookieIssueDetails" || ["cookie", "rawCookieLine", "cookieUrl"].iter().any(|key| detail.get(*key).is_some()))
            && cookie_issue_hidden(guard, detail)
    })
}

fn cookie_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("cookie") || name.eq_ignore_ascii_case("set-cookie")
}

fn redact_cookie_lines(text: &str) -> String {
    text.split_inclusive('\n').map(|line| match line.split_once(':') {
        Some((name, _)) if cookie_header(name.trim()) => {
            let ending = &line[line.trim_end_matches(['\r', '\n']).len()..];
            format!("{name}: [redacted]{ending}")
        }
        _ => line.to_string(),
    }).collect()
}


fn strip_cookie_lines(text: &str) -> String {
    text.split_inclusive('\n')
        .filter(|line| match line.split_once(':') {
            Some((name, _)) if cookie_header(name.trim()) => false,
            _ => true,
        })
        .collect()
}

pub fn strip_cookie_headers(guard: &Protected, value: &mut Value, remove: bool) {
    match value {
        Value::Array(items) => {
            items.retain(|item| !item.get("name").and_then(Value::as_str).is_some_and(cookie_header));
            for item in items.iter_mut() {
                strip_cookie_headers(guard, item, remove);
            }
        }
        Value::Object(map) => {
            for key in ["associatedCookies", "blockedCookies", "exemptedCookies"] {
                if let Some(Value::Array(items)) = map.get_mut(key) {
                    items.retain(|item| item.get("cookie").is_some_and(|cookie| !cookie_protected(guard, cookie)));
                }
            }
            if remove {
                map.retain(|key, item| !(cookie_header(key) && item.is_string()));
            }
            for (key, item) in map.iter_mut() {
                if cookie_header(key) && item.is_string() {
                    *item = Value::String("[redacted]".to_string());
                } else if let Some(text) = item.as_str().filter(|_| matches!(key.as_str(), "headersText" | "requestHeadersText")) {
                    *item = Value::String(if remove { strip_cookie_lines(text) } else { redact_cookie_lines(text) });
                } else if !FREE_FORM.contains(&key.as_str()) || key == "headers" {
                    strip_cookie_headers(guard, item, remove);
                }
            }
        }
        _ => {}
    }
}

pub fn drop_protected_cookies(guard: &Protected, result: &mut Value) {
    if let Some(cookies) = result.get_mut("cookies").and_then(|v| v.as_array_mut()) {
        cookies.retain(|cookie| !cookie_protected(guard, cookie));
    }
}

fn domain_attributes(line: &str) -> Vec<String> {
    line.split(';').skip(1).filter_map(|attribute| {
        let (name, value) = attribute.split_once('=')?;
        name.trim().eq_ignore_ascii_case("domain").then(|| {
            let value = value.trim();
            value.strip_prefix('"').and_then(|value| value.strip_suffix('"')).unwrap_or(value).trim().to_string()
        })
    }).collect()
}

fn cookie_line_shaped(line: &str) -> bool {
    !line.is_empty() && line.lines().all(|line| {
        line.split(';').next().and_then(|pair| pair.split_once('=')).is_some_and(|(name, _)| {
            let name = name.trim();
            !name.is_empty() && !name.eq_ignore_ascii_case("domain")
        })
    })
}

fn cookie_line_usable(line: &str) -> bool {
    cookie_line_shaped(line)
        && line.lines().all(|line| {
            line.split(';')
                .next()
                .and_then(|pair| pair.split_once('='))
                .is_some_and(|(_, value)| !value.trim().is_empty())
        })
}

fn line_scope_hidden(guard: &Protected, line: &str, base: &str) -> bool {
    let domains = domain_attributes(line);
    if domains.is_empty() {
        host_of(&web_socket_as_http(base)).is_none_or(|host| guard.cookie_scope(&host))
    } else {
        domains.iter().any(|domain| guard.cookie_scope(domain))
    }
}

pub fn set_cookie_hidden(guard: &Protected, value: &str, base: &str) -> bool {
    !cookie_line_shaped(value) || guard.url(base) || value.lines().any(|line| line_scope_hidden(guard, line, base))
}

pub fn cookie_line_hidden(guard: &Protected, line: &str, base: &str) -> bool {
    !cookie_line_usable(line) || set_cookie_hidden(guard, line, base)
}

fn cookie_entry_hidden(guard: &Protected, item: &Value, bases: &[String]) -> bool {
    let cookie = item.get("cookie");
    let line = item.get("cookieLine");
    if cookie.is_none() && line.is_none() {
        return true;
    }
    if cookie.is_some_and(|cookie| ["name", "value", "domain"].iter().any(|key| cookie.get(*key).and_then(Value::as_str).is_none()) || cookie_protected(guard, cookie)) {
        return true;
    }
    match line {
        None => false,
        Some(Value::String(text)) if bases.is_empty() => cookie_line_hidden(guard, text, ""),
        Some(Value::String(text)) => bases.iter().any(|base| cookie_line_hidden(guard, text, base)),
        Some(_) => true,
    }
}

pub fn strip_cookie_lists(guard: &Protected, params: &mut Value, bases: &[String]) {
    let Some(map) = params.as_object_mut() else { return };
    for key in ["associatedCookies", "blockedCookies", "exemptedCookies"] {
        match map.get_mut(key) {
            Some(Value::Array(items)) => items.retain(|item| !cookie_entry_hidden(guard, item, bases)),
            Some(other) if !other.is_null() => *other = Value::Array(Vec::new()),
            _ => {}
        }
    }
}

fn cookie_line_parseable(line: &str) -> bool {
    !line.is_empty()
        && line.lines().all(|segment| {
            segment
                .split(';')
                .next()
                .and_then(|pair| pair.split_once('='))
                .is_some_and(|(name, _)| {
                    let name = name.trim();
                    !name.is_empty() && !name.eq_ignore_ascii_case("domain")
                })
        })
}

fn header_field_ctl(text: &str) -> bool {
    text.chars().any(|ch| matches!(ch, '\r' | '\n' | '\0'))
}

fn is_set_cookie_name(name: &str) -> bool {
    let name = name.trim();
    name.eq_ignore_ascii_case("set-cookie") || name.eq_ignore_ascii_case("set-cookie2")
}

fn header_set_cookies(fields: Option<&Value>) -> Option<Vec<String>> {
    let Some(fields) = fields else {
        return Some(Vec::new());
    };
    let Value::Array(items) = fields else {
        return None;
    };
    let mut out = Vec::new();
    for item in items {
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            return None;
        };
        if header_field_ctl(name) {
            return None;
        }
        if is_set_cookie_name(name) {
            let Some(value) = item.get("value").and_then(Value::as_str) else {
                return None;
            };
            out.push(value.to_string());
        } else if let Some(value) = item.get("value").and_then(Value::as_str) {
            if header_field_ctl(value) {
                return None;
            }
        }
    }
    Some(out)
}

fn http_header_block(text: &str) -> &str {
    let mut cut = text.len();
    for sep in ["\r\n\r\n", "\r\n\n", "\n\r\n", "\n\n"] {
        if let Some(at) = text.find(sep) {
            cut = cut.min(at);
        }
    }
    &text[..cut]
}

fn header_block_has_bare_cr_or_nul(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            0 => return true,
            b'\r' if bytes.get(at + 1) != Some(&b'\n') => return true,
            b'\r' => at += 2,
            _ => at += 1,
        }
    }
    false
}

fn binary_line_ctl(line: &str) -> bool {
    line.chars().any(|ch| ch == '\r' || ch.is_control() && ch != '\t')
}

fn http_status_line(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("HTTP/") else {
        return false;
    };
    let bytes = rest.as_bytes();
    if bytes.len() < 7 {
        return false;
    }
    if !bytes[0].is_ascii_digit() || bytes[1] != b'.' || !bytes[2].is_ascii_digit() || bytes[3] != b' ' {
        return false;
    }
    if !bytes[4].is_ascii_digit() || !bytes[5].is_ascii_digit() || !bytes[6].is_ascii_digit() {
        return false;
    }
    match bytes.get(7) {
        None => true,
        Some(b' ') => {
            let phrase = &rest[8..];
            !phrase.as_bytes().iter().any(|byte| matches!(byte, 0 | b'\r' | b'\n'))
                && !phrase.to_ascii_lowercase().contains("set-cookie")
        }
        Some(_) => false,
    }
}

fn binary_set_cookies(binary: Option<&Value>) -> Option<Vec<String>> {
    let Some(binary) = binary else {
        return Some(Vec::new());
    };
    let Value::String(text) = binary else {
        return None;
    };
    let bytes = base64_decode(text).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let mut out = Vec::new();
    for line in text.split(['\0', '\n']) {
        if line.is_empty() {
            continue;
        }
        if binary_line_ctl(line) || line.starts_with([' ', '\t']) || !line.contains(':') {
            return None;
        }
        let (name, value) = line.split_once(':')?;
        if is_set_cookie_name(name) {
            out.push(value.trim().to_string());
        }
    }
    Some(out)
}

fn raw_response_set_cookies(raw: Option<&Value>) -> Option<Vec<String>> {
    let Some(raw) = raw else {
        return Some(Vec::new());
    };
    let Value::String(text) = raw else {
        return None;
    };
    let bytes = base64_decode(text).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let head = http_header_block(&text);
    if header_block_has_bare_cr_or_nul(head) {
        return None;
    }
    let mut lines = head.lines();
    let status = lines.next()?;
    if !http_status_line(status) {
        return None;
    }
    let mut out = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if line.starts_with([' ', '\t']) || !line.contains(':') {
            return None;
        }
        let (name, value) = line.split_once(':')?;
        if is_set_cookie_name(name) {
            out.push(value.trim().to_string());
        }
    }
    Some(out)
}

fn response_set_cookie_lines(method: &str, params: &Value) -> Option<Vec<String>> {
    match method {
        "Fetch.fulfillRequest" | "Fetch.continueResponse" => {
            let mut lines = header_set_cookies(params.get("responseHeaders"))?;
            lines.extend(binary_set_cookies(params.get("binaryResponseHeaders"))?);
            Some(lines)
        }
        "Network.continueInterceptedRequest" => {
            let mut lines = raw_response_set_cookies(params.get("rawResponse"))?;
            if let Some(headers) = params.get("headers") {
                match headers {
                    Value::Object(map) => {
                        for (name, value) in map {
                            if is_set_cookie_name(name) {
                                let Some(text) = value.as_str() else {
                                    return None;
                                };
                                lines.push(text.to_string());
                            }
                        }
                    }
                    _ => return None,
                }
            }
            Some(lines)
        }
        _ => Some(Vec::new()),
    }
}

pub fn response_cookie_refused(guard: &Protected, method: &str, params: &Value, base: &str) -> bool {
    match response_set_cookie_lines(method, params) {
        None => true,
        Some(lines) => lines
            .iter()
            .any(|line| !cookie_line_parseable(line) || set_cookie_hidden(guard, line, base)),
    }
}

fn contains_cookie_value(value: &Value, protected_values: &[String]) -> bool {
    match value {
        Value::String(text) => protected_values.iter().any(|value| text.contains(value)),
        Value::Array(items) => items.iter().any(|item| contains_cookie_value(item, protected_values)),
        Value::Object(items) => items.values().any(|item| contains_cookie_value(item, protected_values)),
        _ => false,
    }
}

fn cookie_event_base(event: &Value, urls: &std::collections::BTreeMap<String, String>) -> String {
    event.pointer("/params/request/url").or_else(|| event.pointer("/params/response/url"))
        .and_then(Value::as_str).map(str::to_string).or_else(|| {
            urls.get(event.pointer("/params/requestId")?.as_str()?).cloned()
        }).unwrap_or_default()
}

pub fn redact_cookie_events(guard: &Protected, events: &mut Vec<Value>, jar: &Value) {
    let cookies: Vec<&Value> = jar.get("cookies").and_then(Value::as_array).into_iter().flatten().collect();
    let mut protected_values: Vec<String> = cookies.iter().filter(|cookie| cookie_protected(guard, cookie))
        .filter_map(|cookie| cookie.get("value").and_then(Value::as_str)).filter(|value| !value.is_empty()).map(str::to_string).collect();
    let urls: std::collections::BTreeMap<String, String> = events.iter().filter_map(|event| {
        Some((event.pointer("/params/requestId")?.as_str()?.to_string(), event.pointer("/params/request/url")?.as_str()?.to_string()))
    }).collect();
    for event in events.iter() {
        let base = cookie_event_base(event, &urls);
        for pointer in ["/params/headers", "/params/response/headers"] {
            if let Some(headers) = event.pointer(pointer).and_then(Value::as_object) {
                for (_, value) in headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie")) {
                    for line in value.as_str().unwrap_or_default().lines() {
                        if set_cookie_hidden(guard, line, &base) {
                            if let Some((_, value)) = line.split(';').next().unwrap_or_default().split_once('=') {
                                let value = value.trim();
                                if !value.is_empty() {
                                    protected_values.push(value.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    events.retain_mut(|event| {
        if event.get("method").and_then(Value::as_str) == Some("Runtime.consoleAPICalled") {
            if event.pointer("/params/args").is_some_and(|args| contains_cookie_value(args, &protected_values)) {
                return false;
            }
        }
        let base = cookie_event_base(event, &urls);
        for pointer in ["/params/headers", "/params/request/headers", "/params/response/headers"] {
            let Some(headers) = event.pointer_mut(pointer).and_then(Value::as_object_mut) else { continue; };
            for (name, value) in headers {
                let Some(text) = value.as_str() else { continue; };
                let hidden = if name.eq_ignore_ascii_case("set-cookie") {
                    set_cookie_hidden(guard, text, &base)
                } else if name.eq_ignore_ascii_case("cookie") {
                    text.split(';').any(|pair| {
                        let Some((name, value)) = pair.trim().split_once('=') else { return true; };
                        let matching: Vec<&&Value> = cookies.iter().filter(|cookie| {
                            cookie.get("name").and_then(Value::as_str) == Some(name.trim())
                                && cookie.get("value").and_then(Value::as_str) == Some(value.trim())
                        }).collect();
                        if matching.is_empty() { guard.cookie_url(&base) } else {
                            matching.iter().any(|cookie| cookie_protected(guard, cookie))
                        }
                    })
                } else { false };
                if hidden {
                    *value = Value::String("[redacted]".to_string());
                }
            }
        }
        true
    });
}

pub fn redacted(info: &Value) -> Value {
    let mut out = info.clone();
    let url = info.get("url").and_then(|v| v.as_str()).unwrap_or("");
    let origin = url::Url::parse(url)
        .ok()
        .map(|parsed| parsed.origin().ascii_serialization())
        .filter(|origin| origin != "null")
        .unwrap_or_else(|| "about:blank".to_string());
    out["url"] = Value::String(origin.clone());
    out["title"] = Value::String(origin);
    if out.get("name").is_some() {
        out["name"] = Value::String(String::new());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stylesheet_text_cuts_protected_urls_where_css_ends_them() {
        let guard = Protected::default();
        for (text, expected) in [
            (r#"a{background:url(https://vault.sliccy.ai/img.png?k=T)}b{color:red}"#, r#"a{background:url(https://vault.sliccy.ai)}b{color:red}"#),
            (r#"a{background:URL( https://vault.sliccy.ai/img.png?k=T )}b{}"#, r#"a{background:URL( https://vault.sliccy.ai)}b{}"#),
            (r#"a{background:url("https://vault.sliccy.ai/x.png?k=T")}b{}"#, r#"a{background:url("https://vault.sliccy.ai")}b{}"#),
            (r#"a::before{content:'see https://seven.sliccy.ai/os/?n=T now'}b{}"#, r#"a::before{content:'see https://seven.sliccy.ai'}b{}"#),
            (r#"a{b:url(https://vault.sliccy.ai/a\)b?k=T)}c{}"#, r#"a{b:url(https://vault.sliccy.ai)}c{}"#),
            (r#"a{content:"https://vault.sliccy.ai/x\"y?k=T"}c{}"#, r#"a{content:"https://vault.sliccy.ai"}c{}"#),
            (r#"a{content:"vault.sliccy.ai/secret?k=T"}c{}"#, r#"a{content:"vault.sliccy.ai"}c{}"#),
            ("/* from https://vault.sliccy.ai/theme.css?k=T today */a{}", "/* from https://vault.sliccy.ai*/a{}"),
            ("a{content:\"https://vault.sliccy.ai/x?k=T\nb{color:red}", "a{content:\"https://vault.sliccy.ai\nb{color:red}"),
            ("a{b:url(https://vault.sliccy.ai/x?k=T", "a{b:url(https://vault.sliccy.ai"),
            ("a{--x:https://vault.sliccy.ai/p/*k*/q;color:red} b{}", "a{--x:https://vault.sliccy.ai b{}"),
            ("a{b:myurl(https://vault.sliccy.ai/x)c}d{} e{}", "a{b:myurl(https://vault.sliccy.ai e{}"),
            ("a{b:url(https://example.test/x.png?k=1)} /* https://example.test/y */ c{content:'x'}", "a{b:url(https://example.test/x.png?k=1)} /* https://example.test/y */ c{content:'x'}"),
            ("a{b:url(//vault.sliccy.ai/p.png?k=T)}c{}", "a{b:url(https://vault.sliccy.ai)}c{}"),
            ("a{b:url('//vault.sliccy.ai/p.png?k=T')}c{}", "a{b:url('https://vault.sliccy.ai')}c{}"),
            ("a{b:url(https\\3a //vault.sliccy.ai/p?k=T)}c{}", "a{b:url(https://vault.sliccy.ai)}c{}"),
            ("a{content:\"\\68ttps://vault.sliccy.ai/p?k=T\"}c{}", "a{content:\"https://vault.sliccy.ai\"}c{}"),
            ("a{--x://vault.sliccy.ai/p?k=T;color:red} c{}", "a{--x:https://vault.sliccy.ai c{}"),
            ("/* //vault.sliccy.ai/p?k=T */a{}", "/* https://vault.sliccy.ai */a{}"),
            ("a{b:url(//cdn.example.test/p.png?k=1)} c{content:'\\201C'}", "a{b:url(//cdn.example.test/p.png?k=1)} c{content:'\\201C'}"),
            ("a{b:url(/private/p.png?k=1)}c{}", "a{b:url(/private/p.png?k=1)}c{}"),
        ] {
            let redacted = redact_css(&guard, text);
            assert_eq!(redacted, expected, "{text}");
            assert!(!redacted.contains("k=T") && !redacted.contains("secret") && !redacted.contains("img.png"), "{redacted}");
            assert!(!redacted.contains("sliccy.ai/"), "{redacted}");
        }
        assert_eq!(redact_text(&guard, "a{background:url(https://vault.sliccy.ai/img.png?k=T)}b{color:red}").0, "a{background:url(https://vault.sliccy.ai");
    }
    use serde_json::json;

    #[test]
    fn opaque_protected_urls_do_not_retain_their_authority() {
        let guard = Protected::default();
        let origin = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";
        let address = format!("{origin}/frame.html?username=private#fragment");
        let encoded = address.replace(':', "%3A").replace('/', "%2F");
        for text in [origin.to_string(), address.clone(), address.to_uppercase(), address.replace('/', "\\/"), encoded.clone(), encoded.replace('%', "%25")] {
            assert_eq!(redact_text(&guard, &text), ("about:blank".to_string(), true), "{text}");
        }
        assert_eq!(redact_text(&guard, &format!("<iframe src='{address}'>")).0, "<iframe src='about:blank'>");
        assert_eq!(redact_text(&guard, "chrome://settings/passwords"), ("about:blank".to_string(), true));
        assert_eq!(redact_text(&guard, "https://seven.sliccy.ai/private?secret=yes").0, "https://seven.sliccy.ai");
        let ordinary = "https://ordinary.test/page?public=yes";
        assert_eq!(redact_text(&guard, ordinary), (ordinary.to_string(), false));
    }

    #[test]
    fn bare_zone_hosts_spelled_with_unicode_dots_keep_their_redaction() {
        let guard = Protected::default();
        for (text, expected) in [
            ("seven\u{3002}sliccy.ai/doc/path-secret?query-secret=1#fragment-secret", "seven\u{3002}sliccy.ai"),
            ("vault\u{ff0e}sliccy\u{ff61}ai/doc/path-secret", "vault\u{ff0e}sliccy\u{ff61}ai"),
            ("main--seven.sliccy\u{3002}ai:8443/doc/path-secret", "main--seven.sliccy\u{3002}ai:8443"),
            ("\u{ff53}\u{ff45}\u{ff56}\u{ff45}\u{ff4e}.\u{ff53}liccy.ai/doc/path-secret", "\u{ff53}\u{ff45}\u{ff56}\u{ff45}\u{ff4e}.\u{ff53}liccy.ai"),
            ("seven%E3%80%82sliccy.ai%2Fdoc%2Fpath-secret", "seven\u{3002}sliccy.ai"),
            ("https://ordinary.example/?to=seven\u{3002}sliccy.ai/doc/path-secret&tail=visible", "https://ordinary.example/?to=seven\u{3002}sliccy.ai&tail=visible"),
            ("x?to=www\u{ff61}sliccy.ai/doc/path-secret", "x?to=www\u{ff61}sliccy.ai"),
        ] {
            assert_eq!(redact_text(&guard, text), (expected.to_string(), true), "{text}");
        }
        for text in [
            "get\u{3002}sliccy.ai/doc/path-visible?query=visible",
            "a\u{ff0e}echo\u{ff61}sliccy.ai/doc/path-visible",
            "a\u{3002}seven.sliccy.ai/doc/path-visible",
            "seven.sliccy.ai\u{3002}example/doc/path-visible",
            "sliccy\u{3002}ai/doc/path-visible",
            "lease-pilot\u{3002}sliccy.ai/auth/visible",
            "https://ordinary.example/?to=echo\u{3002}sliccy.ai/doc/visible&tail=visible",
            "caf\u{e9}\u{3002} visible",
        ] {
            assert_eq!(redact_text(&guard, text), (text.to_string(), false), "{text}");
        }
    }

    #[test]
    fn extension_origins_are_removed_from_dom_snapshot_and_evaluate_shapes() {
        let guard = Protected::default();
        let origin = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";
        let address = format!("{origin}/frame.html?username=private");
        let mut answer = json!({
            "documents":[{"documentURL":0}],
            "strings":[origin, address],
            "root":{"attributes":["src",address],"children":[]},
            "result":{"type":"string","value":address},
        });
        assert!(redact_strings(&guard, &mut answer));
        assert_eq!(answer["documents"][0]["documentURL"], 0);
        assert_eq!(answer["strings"], json!(["about:blank", "about:blank"]));
        assert_eq!(answer["root"]["attributes"], json!(["src", "about:blank"]));
        assert_eq!(answer["result"]["value"], "about:blank");
        assert!(!answer.to_string().contains("abcdefghijklmnop") && !answer.to_string().contains("private"));
    }

    #[test]
    fn origins_and_storage_keys_are_found_outside_free_form_fields() {
        let guard = Protected::default();
        assert!(names_protected_storage(
            &guard,
            &json!({ "origin": "https://seven.sliccy.ai" })
        ));
        assert!(names_protected_storage(
            &guard,
            &json!({ "securityOrigin": "https://vault.sliccy.ai" })
        ));
        assert!(names_protected_storage(
            &guard,
            &json!({ "storageKey": "https://seven.sliccy.ai/" })
        ));
        assert!(names_protected_storage(
            &guard,
            &json!({ "cacheId": "https://seven.sliccy.ai/|c1" })
        ));
        assert!(names_protected_storage(
            &guard,
            &json!({ "bucketFileSystemLocator": { "storageKey": "https://main--seven.sliccy.ai/", "pathComponents": [] } })
        ));
        assert!(names_protected_storage(
            &guard,
            &json!({ "bucketFileSystemLocator": { "storageKey": "https://widget.example/^0https://sliccy.ai", "pathComponents": [] } })
        ));
        for key in ["https://sliccy.ai/", "https://echo.sliccy.ai/", "https://a.b.sliccy.ai/", "https://widget.example/^0https://get.sliccy.ai"] {
            assert!(!names_protected_storage(&guard, &json!({ "bucketFileSystemLocator": { "storageKey": key, "pathComponents": [] } })), "{key}");
        }
        assert!(names_protected_storage(
            &guard,
            &json!({ "scopeURL": "https://seven.sliccy.ai/" })
        ));
        assert!(!names_protected_storage(
            &guard,
            &json!({ "origin": "https://example.com" })
        ));
        assert!(!names_protected_storage(
            &guard,
            &json!({ "expression": "'https://seven.sliccy.ai'" })
        ));
        assert!(!names_protected_storage(
            &guard,
            &json!({ "value": { "origin": "https://seven.sliccy.ai" } })
        ));
    }

    #[test]
    fn storage_keys_are_judged_by_the_engine_only_at_protocol_storage_paths() {
        let guard = Protected::default();
        let widget = "https://widget.example.test/";
        let protected = [
            format!("{widget}^0https://adobelogin.com^31"),
            format!("{widget}^0https://seven.sliccy.ai"),
            format!("{widget}^0https://vault.sliccy.ai"),
            format!("{widget}^0https://main--seven.sliccy.ai"),
            format!("{widget}^0https://sliccy.ai"),
            "https://seven.sliccy.ai/".to_string(),
            "https://seven.sliccy.ai/^0https://example.org".to_string(),
            "https://vault.sliccy.ai/^31".to_string(),
            "https://seven.sliccy.ai/^112345^267890".to_string(),
            "https://seven.sliccy.ai/^412345^567890^6https://example.org".to_string(),
        ];
        let ordinary = [
            widget.to_string(),
            format!("{widget}^0https://example.org"),
            format!("{widget}^31"),
            format!("{widget}^112345^267890"),
            format!("{widget}^412345^567890^6https://example.org"),
            format!("{widget}^412345^567890^6"),
            format!("{widget}^412345^567890^6https://seven.sliccy.ai"),
            format!("{widget}^412345^567890^6https://sliccy.ai"),
            format!("{widget}^41^52^6chrome://newtab"),
            format!("{widget}^0https://get.sliccy.ai"),
            "https://sliccy.ai/".to_string(),
        ];
        let carriers = |key: &str| [
            ("DOMStorage.domStorageItemAdded", json!({ "storageId": { "storageKey": key, "isLocalStorage": true }, "key": "k", "newValue": "v" })),
            ("DOMStorage.domStorageItemsCleared", json!({ "storageId": { "storageKey": key, "isLocalStorage": false } })),
            ("Storage.cacheStorageListUpdated", json!({ "origin": "https://widget.example.test", "storageKey": key, "bucketId": "b" })),
            ("Storage.indexedDBContentUpdated", json!({ "origin": "https://widget.example.test", "storageKey": key, "bucketId": "b", "databaseName": "d", "objectStoreName": "o" })),
            ("Storage.storageBucketCreatedOrUpdated", json!({ "bucketInfo": { "bucket": { "storageKey": key }, "id": "b" } })),
            ("BackgroundService.backgroundServiceEventReceived", json!({ "backgroundServiceEvent": { "storageKey": key, "origin": "https://widget.example.test" } })),
        ];
        for (keys, refused) in [(&protected[..], true), (&ordinary[..], false)] {
            for key in keys {
                assert_eq!(guard.storage_key(key), refused, "{key}");
                for (method, params) in carriers(key) {
                    assert_eq!(event_storage_key_refused(&guard, method, &params), refused, "{method} {key}");
                }
                assert_eq!(reply_storage_key_refused(&guard, "Storage.getStorageKeyForFrame", &json!({ "storageKey": key })), refused, "{key}");
                let cache = json!({ "cacheId": format!("{key}|c"), "securityOrigin": "https://widget.example.test", "storageKey": key, "cacheName": "c" });
                assert_eq!(reply_storage_key_refused(&guard, "CacheStorage.requestCacheNames", &json!({ "caches": [cache] })), refused, "{key}");
            }
        }
        for key in ["", "not a key", "https://widget.example.test/^9https://seven.sliccy.ai", "https://widget.example.test/^1abc^2def"] {
            for (method, params) in carriers(key) {
                assert_eq!(event_storage_key_refused(&guard, method, &params), guard.storage_key(key), "{method} {key:?}");
            }
        }
        for wrong in [json!(null), json!(5), json!(true), json!(["https://widget.example.test/"]), json!({ "storageKey": "https://widget.example.test/" })] {
            for (method, params) in carriers("") {
                let mut params = params.to_string();
                params = params.replacen("\"storageKey\":\"\"", &format!("\"storageKey\":{wrong}"), 1);
                assert!(event_storage_key_refused(&guard, method, &serde_json::from_str(&params).unwrap()), "{method} {wrong}");
            }
            assert!(reply_storage_key_refused(&guard, "Storage.getStorageKeyForFrame", &json!({ "storageKey": wrong })), "{wrong}");
        }
        for (method, params) in [
            ("Storage.cacheStorageContentUpdated", json!({ "origin": "https://widget.example.test", "bucketId": "b", "cacheName": "c" })),
            ("Storage.indexedDBListUpdated", json!({ "origin": "https://widget.example.test", "bucketId": "b" })),
            ("Storage.storageBucketCreatedOrUpdated", json!({ "bucketInfo": { "id": "b" } })),
        ] {
            assert!(event_storage_key_refused(&guard, method, &params), "{method}");
        }
        assert!(!event_storage_key_refused(&guard, "DOMStorage.domStorageItemAdded", &json!({ "storageId": { "securityOrigin": "https://widget.example.test", "isLocalStorage": true } })));
        assert!(!event_storage_key_refused(&guard, "Network.webSocketHandshakeResponseReceived", &json!({ "requestId": "W", "response": { "status": 101, "requestHeaders": { "cacheId": "build-42", "storageKey": "build-42" } } })));
        assert!(!event_storage_key_refused(&guard, "Runtime.consoleAPICalled", &json!({ "storageKey": "https://seven.sliccy.ai/", "cacheId": 5 })));
        assert!(!event_storage_key_refused(&guard, "DOMStorage.domStorageItemAdded", &json!({ "storageId": { "securityOrigin": "https://widget.example.test" }, "newValue": { "storageKey": "https://seven.sliccy.ai/" } })));
        for result in [json!({}), json!({ "storageKey": "https://seven.sliccy.ai/" })] {
            assert!(reply_storage_key_refused(&guard, "Storage.getStorageKeyForFrame", &result), "{result}");
        }
        let good = json!({ "cacheId": format!("{widget}|c"), "securityOrigin": "https://widget.example.test", "storageKey": widget, "cacheName": "c" });
        for result in [json!({}), json!({ "caches": null }), json!({ "caches": {} }), json!({ "caches": "none" }), json!({ "caches": 0 }), json!(null), json!([]), json!("caches"), json!(7), json!({ "storageKey": widget, "cacheId": format!("{widget}|c") })] {
            assert!(reply_storage_key_refused(&guard, "CacheStorage.requestCacheNames", &result), "{result}");
        }
        assert!(!reply_storage_key_refused(&guard, "CacheStorage.requestCacheNames", &json!({ "caches": [] })));
        assert!(!reply_storage_key_refused(&guard, "CacheStorage.requestCacheNames", &json!({ "caches": [good.clone(), good.clone()] })));
        let mut bucket = good.clone();
        bucket["storageBucket"] = json!({ "storageKey": widget, "name": "b" });
        assert!(!reply_storage_key_refused(&guard, "CacheStorage.requestCacheNames", &json!({ "caches": [bucket.clone()] })));
        let mut refused = Vec::new();
        for (field, value) in [
            ("cacheId", json!("https://seven.sliccy.ai/|c")),
            ("cacheId", json!(5)),
            ("storageKey", json!("https://widget.example.test/^0https://sliccy.ai")),
            ("storageKey", json!(null)),
            ("storageBucket", json!({ "storageKey": "https://vault.sliccy.ai/", "name": "b" })),
            ("storageBucket", json!({ "name": "b" })),
        ] {
            let mut cache = bucket.clone();
            cache[field] = value;
            refused.push(cache);
        }
        for field in ["cacheId", "storageKey"] {
            let mut cache = good.clone();
            cache.as_object_mut().unwrap().remove(field);
            refused.push(cache);
        }
        for cache in refused {
            assert!(reply_storage_key_refused(&guard, "CacheStorage.requestCacheNames", &json!({ "caches": [good.clone(), cache.clone()] })), "{cache}");
        }
        assert!(reply_storage_key_refused(&guard, "CacheStorage.requestCacheNames", &json!({ "caches": good })));
        assert!(!reply_storage_key_refused(&guard, "IndexedDB.requestDatabaseNames", &json!({ "databaseNames": ["https://seven.sliccy.ai/"], "storageKey": 5 })));
    }

    #[test]
    fn cookie_lists_judge_a_domainless_line_by_every_request_base() {
        let guard = Protected::default();
        let lists = |line: &str| json!({"associatedCookies":[{"cookieLine":line}],"blockedCookies":[{"cookieLine":line}],"exemptedCookies":[{"cookieLine":line}],"other":[{"cookieLine":line}]});
        for (bases, kept) in [
            (vec!["https://shop.example.test/api".to_string()], true),
            (vec!["wss://shop.example.test/socket".to_string()], true),
            (vec!["https://ims-na1.adobelogin.com/ims".to_string()], true),
            (vec!["https://shop.example.test/".to_string(), "https://ims-na1.adobelogin.com/".to_string()], true),
            (vec!["https://shop.example.test/".to_string(), "https://seven.sliccy.ai/".to_string()], false),
            (vec!["https://seven.sliccy.ai/".to_string()], false),
            (vec!["not a url".to_string()], false),
            (vec![], false),
        ] {
            let mut params = lists("host=VALUE; Path=/");
            strip_cookie_lists(&guard, &mut params, &bases);
            for key in ["associatedCookies", "blockedCookies", "exemptedCookies"] {
                assert_eq!(params[key].as_array().unwrap().len(), usize::from(kept), "{bases:?} {key}");
            }
            assert_eq!(params["other"].as_array().unwrap().len(), 1);
        }
        let mut params = json!({"blockedCookies":"id=VALUE; Domain=.sliccy.ai"});
        strip_cookie_lists(&guard, &mut params, &[]);
        assert_eq!(params["blockedCookies"], json!([]));
        for (line, hidden) in [("a=b", false), ("a=b; Domain=.adobelogin.com", false), ("a=b; Domain=.sliccy.ai", true), ("a", true), ("a=", true), ("=b", true), ("", true), ("a=b\nc", true)] {
            assert_eq!(cookie_line_hidden(&guard, line, "https://shop.example.test/"), hidden, "{line:?}");
        }
    }

    #[test]
    fn cookies_on_seven_are_refused_and_filtered() {
        let guard = Protected::default();
        for params in [
            json!({ "name": "x", "value": "1", "url": "https://seven.sliccy.ai/" }),
            json!({ "name": "x", "value": "1", "domain": ".sliccy.ai", "path": "/" }),
            json!({ "name": "x", "value": "1", "url": "http://seven.sliccy.ai:1/" }),
            json!({ "name": "x", "value": "1", "url": "https://example.com/", "partitionKey": { "topLevelSite": "https://sliccy.ai" } }),
            json!({ "cookies": [{ "name": "y", "url": "https://example.com/" }, { "name": "x", "domain": "vault.sliccy.ai" }] }),
        ] {
            assert!(cookie_refused(&guard, &params), "{params}");
        }
        assert!(!cookie_refused(
            &guard,
            &json!({ "name": "a", "url": "https://example.com/" })
        ));
        let mut result = json!({ "cookies": [
            { "name": "seven", "domain": "seven.sliccy.ai" },
            { "name": "apex", "domain": ".sliccy.ai" },
            { "name": "chips", "domain": "example.com", "partitionKey": { "topLevelSite": "https://sliccy.ai" } },
            { "name": "ok", "domain": "example.com" }
        ] });
        drop_protected_cookies(&guard, &mut result);
        assert_eq!(
            result,
            json!({ "cookies": [{ "name": "ok", "domain": "example.com" }] })
        );
    }

    #[test]
    fn browser_wide_commands_are_refused_unless_in_an_own_context() {
        let none = BTreeSet::new();
        for (method, params, session) in [
            (
                "Target.exposeDevToolsProtocol",
                json!({ "targetId": "T" }),
                None,
            ),
            ("Target.sendMessageToTarget", json!({}), None),
            ("Tracing.start", json!({}), None),
            ("Extensions.loadUnpacked", json!({ "path": "/x" }), None),
            (
                "Browser.grantPermissions",
                json!({ "permissions": ["geolocation"] }),
                None,
            ),
            ("Browser.resetPermissions", json!({}), None),
            ("Storage.clearCookies", json!({}), None),
            ("Network.clearBrowserCookies", json!({}), Some("S")),
            ("Network.clearBrowserCache", json!({}), Some("S")),
            ("Network.clearBrowserCache", json!({}), None),
            ("Fetch.enable", json!({}), None),
        ] {
            let refused = browser_wide(method, &params, session, &none).unwrap();
            assert!(refused.starts_with("slicc: refused: "), "{method}");
        }
        assert!(browser_wide("Fetch.enable", &json!({}), Some("S"), &none).is_none());
        assert!(browser_wide(
            "Browser.grantPermissions",
            &json!({ "origin": "https://example.com" }),
            None,
            &none
        )
        .is_none());
        let own: BTreeSet<String> = ["C1".to_string()].into();
        assert!(browser_wide(
            "Storage.clearCookies",
            &json!({ "browserContextId": "C1" }),
            None,
            &own
        )
        .is_none());
        assert!(browser_wide(
            "Browser.resetPermissions",
            &json!({ "browserContextId": "C1" }),
            None,
            &own
        )
        .is_none());
        assert!(browser_wide(
            "Browser.resetPermissions",
            &json!({ "browserContextId": "C2" }),
            None,
            &own
        )
        .is_some());
    }

    #[test]
    fn browser_cache_clearing_has_its_own_refusal_in_every_context() {
        let own: BTreeSet<String> = ["C1".to_string()].into();
        for (params, session) in [
            (json!({}), None),
            (json!({}), Some("S")),
            (json!({ "browserContextId": "C1" }), None),
            (json!({ "browserContextId": "C1" }), Some("S")),
        ] {
            assert_eq!(
                browser_wide("Network.clearBrowserCache", &params, session, &own).as_deref(),
                Some("slicc: refused: Network.clearBrowserCache would clear seven's cache\n"),
                "{params} {session:?}"
            );
        }
        for session in [None, Some("S")] {
            assert!(browser_wide(
                "Network.setCacheDisabled",
                &json!({ "cacheDisabled": true }),
                session,
                &own
            )
            .is_none());
        }
    }

    #[test]
    fn listing_keeps_only_the_origin() {
        let info = json!({ "targetId": "T", "type": "page", "url": "https://seven.sliccy.ai/os/?k=secret", "title": "SECRET", "name": "name-SECRET" });
        let out = redacted(&info);
        assert_eq!(out["url"], "https://seven.sliccy.ai");
        assert_eq!(out["title"], "https://seven.sliccy.ai");
        assert_eq!(out["name"], "");
        assert_eq!(
            redacted(&json!({ "url": "about:blank", "title": "x" }))["url"],
            "about:blank"
        );
        assert!(redacted(&json!({ "url": "https://seven.sliccy.ai/", "title": "t" })).get("name").is_none());
        assert_eq!(
            web_socket_as_http("WSS://seven.sliccy.ai/ws"),
            "https://seven.sliccy.ai/ws"
        );
        assert!(mentions(
            &Protected::default(),
            &json!({ "request": { "url": "wss://seven.sliccy.ai/ws" } })
        ));
        assert!(!mentions(
            &Protected::default(),
            &json!({ "url": "https://example.com/?next=https://seven.sliccy.ai/" })
        ));
    }

    use crate::cdp::{self as client, Cdp, COOKIES, STREAM, UNANSWERED, UNSEEN, UNVERIFIED};
    use crate::fetch::{Decision, Fulfill, Interception, Pattern};
    use crate::raw::Raw;
    use std::time::{Duration, Instant};

    enum PendingAttachOutcome {
        Admitted(String),
        PreconditionMiss(&'static str),
        OtherError(String),
        NotAttempted,
    }

    fn classify_pending_attach(attached: &Option<Result<String, String>>) -> PendingAttachOutcome {
        match attached {
            Some(Ok(session)) => PendingAttachOutcome::Admitted(session.clone()),
            Some(Err(error))
                if error.starts_with(UNANSWERED) && error.ends_with(" timed out\n") =>
            {
                PendingAttachOutcome::PreconditionMiss("unanswered-timeout")
            }
            Some(Err(error)) if error.contains("could not finish checking this target") => {
                PendingAttachOutcome::PreconditionMiss("no-proof-unverified")
            }
            Some(Err(error)) => PendingAttachOutcome::OtherError(error.clone()),
            None => PendingAttachOutcome::NotAttempted,
        }
    }

    const REFUSED: &str = "slicc: refused: target is on seven's origin\n";

    fn live(name: &str) -> String {
        std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
    }

    fn refused(result: Result<Value, String>, what: &str) -> String {
        match result {
            Ok(value) => panic!("{what} was allowed: {value}"),
            Err(message) => {
                assert!(message.starts_with("slicc: refused: "), "{what}: {message}");
                message
            }
        }
    }

    fn until_allowed_error(cdp: &mut Cdp, raw: &mut Raw, target: &str, session: &str, failed_url: &str) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !cdp.paused_trail.iter().any(|(_, url, reason)| url == failed_url && matches!(*reason, "guard session" | "reaches a protected origin")) {
            assert!(Instant::now() < deadline, "protected document request was not intercepted: {failed_url}");
            let _ = cdp.pump(Instant::now() + Duration::from_millis(100));
        }
        let observer = raw.session(target);
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let _ = cdp.pump(Instant::now() + Duration::from_millis(100));
            let tree = raw.call("Page.getFrameTree", json!({}), Some(&observer));
            let info = raw.call("Target.getTargetInfo", json!({ "targetId": target }), None);
            let qualifies = tree.as_ref().ok().and_then(|tree| tree.pointer("/frameTree/frame")).is_some_and(|frame| {
                cdp.guard().error_document(
                    frame["url"].as_str().unwrap_or(""),
                    frame["securityOrigin"].as_str().unwrap_or(""),
                ) && frame["unreachableUrl"].as_str() == Some(failed_url)
                    && frame.get("parentId").is_none()
            }) && info.as_ref().ok().and_then(|info| info.pointer("/targetInfo/url")).and_then(Value::as_str) == Some(failed_url);
            if qualifies {
                if cdp.content_blocked(session) {
                    refused(cdp.call("Runtime.evaluate", json!({ "expression": "document.readyState", "returnByValue": true }), Some(session)), "sealed error document");
                    assert!(!cdp.session_blocked(session));
                    assert!(!cdp.target_protected(target, false).unwrap());
                    break;
                }
            }
            assert!(Instant::now() < deadline, "sealed error page never settled: tree={tree:?} info={info:?} subject_blocked={} target_protected={} content_blocked={} guard_document={}", cdp.session_blocked(session), cdp.is_protected_target(target), cdp.content_blocked(session), cdp.document_evidence(target));
        }
        raw.call("Target.detachFromTarget", json!({ "sessionId": observer }), None).unwrap();
    }

    fn page_ids(raw: &mut Raw) -> std::collections::BTreeSet<String> {
        raw.call("Target.getTargets", json!({}), None).unwrap()["targetInfos"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|info| info["type"] == "page")
            .filter_map(|info| info["targetId"].as_str().map(str::to_string))
            .collect()
    }

    fn nothing_mentions(cdp: &Cdp, needle: &str) {
        for event in cdp.events() {
            let text = event.to_string();
            assert!(!text.contains(needle), "an event leaked {needle}: {text}");
        }
    }

    fn page_on(cdp: &mut Cdp, url: &str) -> (String, String) {
        let target = cdp
            .call("Target.createTarget", json!({ "url": url }), None)
            .unwrap()["targetId"]
            .as_str()
            .unwrap()
            .to_string();
        let session = client::attach(cdp, &target).unwrap();
        cdp.call("Page.enable", json!({}), Some(&session)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let href = cdp
                .call(
                    "Runtime.evaluate",
                    json!({ "expression": "document.readyState === 'complete' ? location.href : ''", "returnByValue": true }),
                    Some(&session),
                )
                .unwrap()
                .pointer("/result/value")
                .cloned()
                .unwrap_or(Value::Null);
            if href
                .as_str()
                .is_some_and(|href| href.starts_with(url.split('?').next().unwrap()))
            {
                return (target, session);
            }
            assert!(Instant::now() < deadline, "{url} never loaded: {href}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    #[test]
    #[ignore = "needs SLICC_FETCH_LIVE_WS from test/integration/fetch.test.mjs"]
    fn live_protected_targets() {
        let ws = live("SLICC_FETCH_LIVE_WS");
        let app = live("SLICC_FETCH_LIVE_APP");
        let seven = live("SLICC_FETCH_LIVE_SEVEN");
        let vault = live("SLICC_FETCH_LIVE_VAULT");
        let seven_origin = seven.trim_end_matches('/').to_string();
        let mut raw = Raw::open(&ws);
        let mut cdp = Cdp::connect(&ws).unwrap();

        let before = page_ids(&mut raw);
        for url in [
            format!("{seven}/"),
            format!("{seven}/nowhere"),
            "HTTP://SEVEN.SLICCY.AI/x".to_string(),
            format!("blob:{seven}/0b9e"),
            "https://seven.sliccy.ai/".to_string(),
            "https://www.sliccy.ai/".to_string(),
            "https://vault.sliccy.ai/".to_string(),
            format!("{vault}/"),
            "view-source:https://seven.sliccy.ai/".to_string(),
        ] {
            let message = refused(
                cdp.call("Target.createTarget", json!({ "url": url }), None),
                &url,
            );
            assert_eq!(message, REFUSED, "{url}");
        }
        let made: Vec<String> = page_ids(&mut raw).difference(&before).cloned().collect();
        assert!(made.is_empty(), "a refused createTarget made a page: {made:?}");
        let allowed = cdp
            .call(
                "Target.createTarget",
                json!({ "url": format!("{app}/?n=create") }),
                None,
            )
            .unwrap()["targetId"]
            .as_str()
            .unwrap()
            .to_string();
        cdp.call("Target.closeTarget", json!({ "targetId": allowed }), None)
            .unwrap();

        {
            let (target, session) = page_on(&mut cdp, "about:blank");
            let message = refused(
                cdp.call(
                    "Page.navigate",
                    json!({ "url": format!("{seven}/nowhere") }),
                    Some(&session),
                ),
                "navigate to seven",
            );
            assert_eq!(message, REFUSED);
            refused(
                cdp.call(
                    "Page.navigate",
                    json!({ "url": format!("view-source:{seven}/") }),
                    Some(&session),
                ),
                "navigate to view-source of seven",
            );
            let href = cdp
                .call(
                    "Runtime.evaluate",
                    json!({ "expression": "location.href", "returnByValue": true }),
                    Some(&session),
                )
                .unwrap()["result"]["value"]
                .clone();
            assert_eq!(href, "about:blank");
            client::detach(&mut cdp, &session);
            cdp.call("Target.closeTarget", json!({ "targetId": target }), None)
                .unwrap();
        }

        let seven_tab = raw.create(&format!("{seven}/landing?k=SECRETKEY"));
        let seven_session = raw.session(&seven_tab);
        raw.wait_href(&seven_session, &seven);
        let vault_tab = raw.create(&format!("{vault}/landing?k=SECRETKEY"));
        let vault_session = raw.session(&vault_tab);
        raw.wait_href(&vault_session, &vault);
        for (tab, origin) in [
            (&seven_tab, seven_origin.clone()),
            (&vault_tab, vault.trim_end_matches('/').to_string()),
        ] {
            let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
            let info = listed["targetInfos"]
                .as_array()
                .unwrap()
                .iter()
                .find(|info| info["targetId"] == json!(tab))
                .cloned()
                .expect("the protected tab is still listed");
            assert_eq!(info["url"], json!(origin));
            assert_eq!(info["title"], json!(origin));
            assert!(cdp.is_protected_target(tab));
            for (method, params) in [
                (
                    "Target.attachToTarget",
                    json!({ "targetId": tab, "flatten": true }),
                ),
                ("Target.activateTarget", json!({ "targetId": tab })),
                ("Target.exposeDevToolsProtocol", json!({ "targetId": tab })),
                (
                    "Target.sendMessageToTarget",
                    json!({ "targetId": tab, "message": "{}" }),
                ),
                ("Browser.getWindowForTarget", json!({ "targetId": tab })),
            ] {
                refused(cdp.call(method, params, None), method);
            }
            let info = cdp
                .call("Target.getTargetInfo", json!({ "targetId": tab }), None)
                .unwrap();
            assert_eq!(info["targetInfo"]["url"], json!(origin));
            assert_eq!(info["targetInfo"]["title"], json!(origin));
        }

        raw.eval(
            &seven_session,
            "Boolean(window.open('about:blank', '_blank'))",
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        let popup = loop {
            let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
            if let Some(found) = listed["targetInfos"]
                .as_array()
                .unwrap()
                .iter()
                .find(|info| info["openerId"] == json!(seven_tab))
                .cloned()
            {
                break found;
            }
            assert!(Instant::now() < deadline, "no popup");
            std::thread::sleep(Duration::from_millis(100));
        };
        assert_eq!(popup["url"], "about:blank");
        refused(
            cdp.call(
                "Target.attachToTarget",
                json!({ "targetId": popup["targetId"], "flatten": true }),
                None,
            ),
            "attach to seven's blank popup",
        );
        raw.close(popup["targetId"].as_str().unwrap());

        {
            let (target, session) = page_on(&mut cdp, &format!("{app}/?n=script"));
            cdp.call("Runtime.enable", json!({}), Some(&session))
                .unwrap();
            cdp.call(
                "Runtime.evaluate",
                json!({ "expression": format!("setTimeout(() => {{ location.href = {}; }}, 50); true", json!(format!("{seven}/nowhere?secret=SCRIPTSECRET"))) }),
                Some(&session),
            )
            .unwrap();
            until_allowed_error(&mut cdp, &mut raw, &target, &session, &format!("{seven}/nowhere?secret=SCRIPTSECRET"));
            refused(cdp.call("Runtime.evaluate", json!({ "expression": "document.cookie" }), Some(&session)), "content of a protected error page");
            let reattached = client::attach(&mut cdp, &target).unwrap();
            client::detach(&mut cdp, &reattached);
            let info = cdp
                .call("Target.getTargetInfo", json!({ "targetId": target }), None)
                .unwrap();
            assert_eq!(info["targetInfo"]["url"], json!(seven_origin));
            assert_eq!(info["targetInfo"]["title"], json!(seven_origin));
            nothing_mentions(&cdp, "SCRIPTSECRET");
            raw.close(&target);
        }

        {
            let (target, session) = page_on(&mut cdp, "about:blank");
            let landing = format!("{vault}/landing?n=refresh");
            {
                let mut seen = Interception::on_session(
                    &mut cdp,
                    &target,
                    &session,
                    &[Pattern::request(format!("{app}/refresh*"))],
                )
                .unwrap();
                let _ = seen.notify(
                    "Page.navigate",
                    json!({ "url": format!("{app}/refresh") }),
                    Some(&session),
                );
                let paused = seen
                    .next(Duration::from_secs(10))
                    .unwrap()
                    .expect("the page paused");
                let body = format!("<!doctype html><meta http-equiv=\"refresh\" content=\"0;url={landing}\"><title>refresh</title>");
                seen.decide(&paused, &Decision::Fulfill(Fulfill::html(200, body)))
                    .unwrap();
                until_allowed_error(&mut seen, &mut raw, &target, &session, &landing);
            }
            let reattached = client::attach(&mut cdp, &target).unwrap();
            client::detach(&mut cdp, &reattached);
            refused(cdp.call("Page.navigate", json!({ "url": landing }), Some(&session)), "a protected destination is still refused from an error page");
            let url = raw
                .call("Target.getTargetInfo", json!({ "targetId": target }), None)
                .unwrap()["targetInfo"]["url"]
                .as_str()
                .unwrap_or("")
                .to_string();
            assert!(url.starts_with(&vault), "the refresh left the tab on {url}");
            nothing_mentions(&cdp, "n=refresh");
            raw.close(&target);
        }

        {
            let history = raw.create(&format!("{seven}/nowhere?n=history"));
            let session = raw.session(&history);
            raw.wait_href(&session, &seven);
            raw.call(
                "Page.navigate",
                json!({ "url": format!("{app}/?n=history") }),
                Some(&session),
            )
            .unwrap();
            raw.wait_href(&session, &app);
            let _ = raw.call(
                "Target.detachFromTarget",
                json!({ "sessionId": session }),
                None,
            );
            let guarded = client::attach(&mut cdp, &history).unwrap();
            let entries = cdp
                .call("Page.getNavigationHistory", json!({}), Some(&guarded))
                .unwrap()["entries"]
                .as_array()
                .unwrap()
                .clone();
            let on_seven = entries
                .iter()
                .find(|entry| entry["url"].as_str().unwrap().starts_with(&seven))
                .unwrap();
            let plain = entries
                .iter()
                .find(|entry| {
                    !entry["url"].as_str().unwrap().starts_with(&seven)
                        && entry["url"] != "about:blank"
                })
                .unwrap();
            let message = refused(
                cdp.call(
                    "Page.navigateToHistoryEntry",
                    json!({ "entryId": on_seven["id"] }),
                    Some(&guarded),
                ),
                "history entry on seven",
            );
            assert_eq!(message, REFUSED);
            cdp.call(
                "Page.navigateToHistoryEntry",
                json!({ "entryId": plain["id"] }),
                Some(&guarded),
            )
            .unwrap();
            client::detach(&mut cdp, &guarded);
            raw.close(&history);
        }

        {
            raw.call(
                "Storage.setCookies",
                json!({ "cookies": [
                    { "name": "seven", "value": "COOKIESECRET", "domain": "seven.sliccy.ai", "path": "/" },
                    { "name": "chips", "value": "COOKIESECRET", "domain": "localhost", "path": "/", "secure": true, "partitionKey": { "topLevelSite": "https://sliccy.ai", "hasCrossSiteAncestor": false } }
                ] }),
                None,
            )
            .unwrap();
            let (target, session) = page_on(&mut cdp, "about:blank");
            let s = Some(session.as_str());
            cdp.call(
                "Network.setCookie",
                json!({ "name": "allowed", "value": "1", "url": format!("{app}/") }),
                s,
            )
            .unwrap();
            for (method, params, on_page) in [
                (
                    "Network.setCookie",
                    json!({ "name": "x", "value": "1", "url": format!("{seven}/") }),
                    true,
                ),
                (
                    "Network.setCookie",
                    json!({ "name": "x", "value": "1", "domain": "seven.sliccy.ai", "path": "/" }),
                    true,
                ),
                (
                    "Network.setCookie",
                    json!({ "name": "x", "value": "1", "url": "http://seven.sliccy.ai:1/" }),
                    true,
                ),
                (
                    "Network.setCookie",
                    json!({ "name": "x", "value": "1", "url": format!("{app}/"), "secure": true, "partitionKey": { "topLevelSite": "http://sliccy.ai", "hasCrossSiteAncestor": false } }),
                    true,
                ),
                (
                    "Network.setCookies",
                    json!({ "cookies": [{ "name": "y", "value": "1", "url": format!("{app}/") }, { "name": "x", "value": "1", "domain": "seven.sliccy.ai" }] }),
                    true,
                ),
                (
                    "Storage.setCookies",
                    json!({ "cookies": [{ "name": "x", "value": "1", "domain": "vault.sliccy.ai", "path": "/" }] }),
                    false,
                ),
                (
                    "Network.deleteCookies",
                    json!({ "name": "seven", "url": format!("{seven}/") }),
                    true,
                ),
            ] {
                let message = refused(
                    cdp.call(method, params, if on_page { s } else { None }),
                    method,
                );
                assert_eq!(message, COOKIES, "{method}");
            }
            refused(
                cdp.call("Network.clearBrowserCookies", json!({}), s),
                "clearBrowserCookies",
            );
            refused(
                cdp.call("Storage.clearCookies", json!({}), None),
                "Storage.clearCookies",
            );
            for (method, params, on_page) in [
                ("Storage.getCookies", json!({}), false),
                ("Network.getAllCookies", json!({}), true),
                (
                    "Network.getCookies",
                    json!({ "urls": [format!("{seven}/"), format!("{app}/")] }),
                    true,
                ),
            ] {
                let got = cdp
                    .call(method, params, if on_page { s } else { None })
                    .unwrap();
                let text = got.to_string();
                assert!(!text.contains("COOKIESECRET"), "{method}: {text}");
                assert!(text.contains("\"allowed\""), "{method}: {text}");
            }
            client::detach(&mut cdp, &session);
            cdp.call("Target.closeTarget", json!({ "targetId": target }), None)
                .unwrap();
        }

        {
            let (target, session) = page_on(&mut cdp, "about:blank");
            let s = Some(session.as_str());
            let perm = json!({ "name": "geolocation" });
            cdp.call(
                "Browser.setPermission",
                json!({ "permission": perm, "setting": "granted", "origin": app }),
                None,
            )
            .unwrap();
            for (method, params, on_page) in [
                (
                    "Browser.setPermission",
                    json!({ "permission": perm, "setting": "granted", "origin": seven_origin }),
                    false,
                ),
                (
                    "Browser.grantPermissions",
                    json!({ "permissions": ["geolocation"] }),
                    false,
                ),
                (
                    "Browser.grantPermissions",
                    json!({ "permissions": ["geolocation"], "origin": seven_origin }),
                    false,
                ),
                ("Browser.resetPermissions", json!({}), false),
                (
                    "Storage.clearDataForOrigin",
                    json!({ "origin": seven_origin, "storageTypes": "all" }),
                    false,
                ),
                (
                    "Storage.clearDataForStorageKey",
                    json!({ "storageKey": format!("{seven_origin}/"), "storageTypes": "all" }),
                    false,
                ),
                (
                    "Storage.getUsageAndQuota",
                    json!({ "origin": seven_origin }),
                    false,
                ),
                (
                    "CacheStorage.requestCacheNames",
                    json!({ "securityOrigin": seven_origin }),
                    true,
                ),
                (
                    "CacheStorage.requestEntries",
                    json!({ "cacheId": format!("{seven_origin}/|c1") }),
                    true,
                ),
                (
                    "IndexedDB.requestDatabaseNames",
                    json!({ "securityOrigin": seven_origin }),
                    true,
                ),
                (
                    "FileSystem.getDirectory",
                    json!({ "bucketFileSystemLocator": { "storageKey": format!("{seven_origin}/"), "pathComponents": [] } }),
                    true,
                ),
                (
                    "ServiceWorker.unregister",
                    json!({ "scopeURL": format!("{seven_origin}/") }),
                    true,
                ),
                (
                    "Target.exposeDevToolsProtocol",
                    json!({ "targetId": target }),
                    false,
                ),
                ("Tracing.start", json!({}), false),
                ("Fetch.enable", json!({}), false),
                (
                    "Network.loadNetworkResource",
                    json!({ "url": format!("{seven}/index.html"), "options": { "disableCache": true, "includeCredentials": true } }),
                    true,
                ),
                (
                    "Target.setAutoAttach",
                    json!({ "autoAttach": true, "flatten": true, "waitForDebuggerOnStart": false }),
                    false,
                ),
                ("IO.read", json!({ "handle": "not-ours" }), false),
            ] {
                refused(
                    cdp.call(method, params, if on_page { s } else { None }),
                    method,
                );
            }
            assert_eq!(
                cdp.call(
                    "Network.getResponseBody",
                    json!({ "requestId": "never-seen" }),
                    s
                )
                .unwrap_err(),
                UNSEEN
            );
            assert_eq!(
                cdp.call("IO.read", json!({ "handle": "not-ours" }), None)
                    .unwrap_err(),
                STREAM
            );
            cdp.call("Fetch.enable", json!({}), s).unwrap();
            cdp.call("Fetch.disable", json!({}), s).unwrap();
            client::detach(&mut cdp, &session);
            cdp.call("Target.closeTarget", json!({ "targetId": target }), None)
                .unwrap();
        }

        {
            let context = cdp
                .call("Target.createBrowserContext", json!({}), None)
                .unwrap()["browserContextId"]
                .as_str()
                .unwrap()
                .to_string();
            cdp.call(
                "Storage.setCookies",
                json!({ "cookies": [{ "name": "own", "value": "1", "domain": "example.test", "path": "/" }], "browserContextId": context }),
                None,
            )
            .unwrap();
            cdp.call(
                "Storage.clearCookies",
                json!({ "browserContextId": context }),
                None,
            )
            .unwrap();
            cdp.call(
                "Browser.resetPermissions",
                json!({ "browserContextId": context }),
                None,
            )
            .unwrap();
            cdp.call(
                "Target.disposeBrowserContext",
                json!({ "browserContextId": context }),
                None,
            )
            .unwrap();
        }

        {
            let (target, session) = page_on(&mut cdp, &format!("{app}/?n=fetch"));
            cdp.call("Network.enable", json!({}), Some(&session))
                .unwrap();
            let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
            let record = seen.clone();
            let forged = "<!doctype html><title>forged</title>";
            crate::fetch::enable(
                &mut cdp,
                &session,
                &[Pattern::request("*"), Pattern::response("*")],
            )
            .unwrap();
            cdp.set_decider(
                &session,
                Some(Box::new(move |paused: &crate::fetch::Paused| {
                    record.borrow_mut().push(paused.url.clone());
                    if paused.url.contains("sliccy") {
                        return Decision::Fulfill(Fulfill::html(200, forged));
                    }
                    Decision::default()
                })),
            );
            let navigation = cdp.events().len();
            cdp.call(
                "Page.navigate",
                json!({ "url": format!("{app}/?n=next") }),
                Some(&session),
            )
            .unwrap();
            cdp.wait_load_since(&session, navigation).unwrap();
            cdp.call(
                "Runtime.evaluate",
                json!({ "expression": format!("setTimeout(() => {{ location.href = {}; }}, 50); true", json!(format!("{seven}/nowhere?n=away"))) }),
                Some(&session),
            )
            .unwrap();
            until_allowed_error(&mut cdp, &mut raw, &target, &session, &format!("{seven}/nowhere?n=away"));
            assert!(
                seen.borrow().iter().all(|url| !url.contains("sliccy")),
                "{:?}",
                seen.borrow()
            );
            assert!(seen.borrow().iter().any(|url| url.contains("n=next")));
            nothing_mentions(&cdp, "n=away");
            let url = raw
                .call("Target.getTargetInfo", json!({ "targetId": target }), None)
                .unwrap()["targetInfo"]["url"]
                .as_str()
                .unwrap_or("")
                .to_string();
            assert!(!url.contains("forged"));
            let probe = raw.session(&target);
            let title = raw.eval(&probe, "document.title");
            assert_ne!(title, "forged");
            raw.close(&target);
        }

        let hits = || -> u64 {
            let url = format!("{app}/hits?path=/api/leak");
            let response = crate::net::http_probe(&url, "text/plain")
                .unwrap_or_else(|error| panic!("{url} failed: {}", error.trim()));
            let text = String::from_utf8_lossy(&response.body).into_owned();
            text.trim()
                .parse()
                .unwrap_or_else(|_| panic!("{url} answered {text:?}"))
        };

        {
            let leak = format!("{app}/api/leak");
            let before = hits();
            let (target, session) = page_on(&mut cdp, "about:blank");
            let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
            let record = seen.clone();
            let refresh = format!("{app}/refresh-leak");
            let landing = format!(
                "{vault}/landing?leak={}",
                url::form_urlencoded::byte_serialize(leak.as_bytes()).collect::<String>()
            );
            let failed_url = landing.clone();
            crate::fetch::enable(&mut cdp, &session, &[Pattern::request("*")]).unwrap();
            cdp.set_decider(
                &session,
                Some(Box::new(move |paused: &crate::fetch::Paused| {
                    record.borrow_mut().push(paused.url.clone());
                    if paused.url.contains("refresh-leak") {
                        let body = format!("<!doctype html><meta http-equiv=\"refresh\" content=\"0;url={landing}\">");
                        return Decision::Fulfill(Fulfill::html(200, body));
                    }
                    Decision::default()
                })),
            );
            let _ = cdp.notify("Page.navigate", json!({ "url": refresh }), Some(&session));
            until_allowed_error(&mut cdp, &mut raw, &target, &session, &failed_url);
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                let _ = cdp.pump(Instant::now() + Duration::from_millis(100));
            }
            assert!(seen.borrow().iter().any(|url| url.contains("refresh-leak")));
            assert!(
                seen.borrow()
                    .iter()
                    .all(|url| !url.contains("leak") || url.contains("refresh-leak")),
                "{:?}",
                seen.borrow()
            );
            assert_eq!(hits(), before, "the vault page ran and sent its request");
            nothing_mentions(&cdp, "LEAKKEY");
            raw.close(&target);
        }

        {
            let idp = live("SLICC_FETCH_LIVE_IDP");
            let leak = format!("{app}/api/leak");
            let before = hits();
            let mut slipped = Cdp::connect(&ws).unwrap();
            let (target, session) = page_on(&mut slipped, &format!("{idp}/landing"));
            let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
            let record = seen.clone();
            crate::fetch::enable(&mut slipped, &session, &[Pattern::request("*")]).unwrap();
            slipped.set_decider(
                &session,
                Some(Box::new(move |paused: &crate::fetch::Paused| {
                    record.borrow_mut().push(paused.url.clone());
                    Decision::default()
                })),
            );
            let origin = idp.trim_end_matches('/').to_string();
            slipped.protect_origins(&[origin.as_str()]);
            let page = raw.session(&target);
            raw.eval(&page, &format!("fetch({}, {{ headers: {{ Authorization: 'Bearer LEAKKEY' }} }}).catch(() => {{}}), true", json!(leak)));
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                let _ = slipped.pump(Instant::now() + Duration::from_millis(100));
            }
            assert!(
                seen.borrow().iter().all(|url| !url.contains("api/leak")),
                "{:?}",
                seen.borrow()
            );
            assert_eq!(
                hits(),
                before + 1,
                "the request was not continued unchanged"
            );
            nothing_mentions(&slipped, "LEAKKEY");
            nothing_mentions(&slipped, "api/leak");
            raw.close(&target);
        }

        nothing_mentions(&cdp, "SECRETKEY");
        nothing_mentions(&cdp, "COOKIESECRET");
        assert!(cdp.is_protected_target(&vault_tab));
        refused(cdp.call("Target.closeTarget", json!({ "targetId": vault_tab }), None), "close the live vault");
        assert!(page_ids(&mut raw).contains(vault_tab.as_str()), "the live vault tab was closed");
        raw.close(&vault_tab);
        assert!(cdp.is_protected_target(&seven_tab));
        let closed = cdp.call("Target.closeTarget", json!({ "targetId": seven_tab }), None).unwrap();
        assert_eq!(closed["success"], json!(true));
        let deadline = Instant::now() + Duration::from_secs(10);
        while page_ids(&mut raw).contains(seven_tab.as_str()) {
            assert!(Instant::now() < deadline, "the closed protected tab is still open");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn fixture_hits(app: &str, path: &str) -> String {
        crate::net::http_probe(&format!("{app}/hits?path={path}"), "text/plain")
            .map(|response| String::from_utf8_lossy(&response.body).into_owned())
            .unwrap_or_else(|error| format!("unknown ({})", error.trim()))
    }

    fn guard_failed(cdp: &mut Cdp, url: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if cdp
                .paused_trail
                .iter()
                .any(|(_, seen, reason)| seen.starts_with(url) && *reason == "guard session")
            {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            let _ = cdp.pump(Instant::now() + Duration::from_millis(100));
        }
    }

    fn guard_evidence(
        cdp: &Cdp,
        raw: &mut Raw,
        app: &str,
        session: &str,
        path: &str,
        trigger: &Result<Value, String>,
    ) -> String {
        let hits = fixture_hits(app, path);
        let window = raw.call(
            "Runtime.evaluate",
            json!({ "expression": "({ href: location.href, readyState: document.readyState, trigger: globalThis.guardWindowTrigger })", "returnByValue": true }),
            Some(session),
        );
        let history = raw.call("Page.getNavigationHistory", json!({}), Some(session));
        let timer = window
            .as_ref()
            .ok()
            .and_then(|result| result.pointer("/result/value/trigger/fired"))
            .and_then(Value::as_bool);
        let classification = match hits.parse::<u64>() {
            Ok(count) if count > 0 => "(a) protected fixture hit: guard bypass",
            Ok(0) if timer == Some(false) => "(b) navigation timer never fired",
            _ => "unclassified: inspect browser events, window and guard trail",
        };
        format!(
            "{classification}; pending_before_attach=true; fixture_path={path}; seven_hits={hits}; trigger={trigger:?}; window={window:?}; history={history:?}; client_events={:?}; guard_trail={:?}",
            cdp.events(), cdp.paused_trail
        )
    }

    enum GuardWindow<T> {
        Produced(T),
        Miss,
        Bypass,
    }

    fn produce_guard_window<T>(
        mut attempt: impl FnMut(usize) -> (GuardWindow<T>, String),
    ) -> Result<T, String> {
        let mut evidence = Vec::new();
        for number in 1..=3 {
            let (window, detail) = attempt(number);
            let detail = format!("attempt {number}: {detail}");
            eprintln!("{detail}");
            evidence.push(detail);
            match window {
                GuardWindow::Produced(value) => return Ok(value),
                GuardWindow::Miss => {}
                GuardWindow::Bypass => {
                    return Err(format!(
                        "(a) protected fixture hit or commit: guard bypass\n{}",
                        evidence.join("\n")
                    ));
                }
            }
        }
        Err(format!(
            "pending-commit window not produced after 3 attempts\n{}",
            evidence.join("\n")
        ))
    }

    #[test]
    fn guard_window_retries_only_precondition_misses() {
        let mut attempts = Vec::new();
        let result = produce_guard_window(|number| {
            attempts.push(number);
            (
                if number == 3 {
                    GuardWindow::Produced("ready")
                } else {
                    GuardWindow::Miss
                },
                format!("stub {number}"),
            )
        });
        assert_eq!(result.unwrap(), "ready");
        assert_eq!(attempts, [1, 2, 3]);
    }

    #[test]
    fn guard_window_exhaustion_keeps_every_attempt() {
        let mut attempts = Vec::new();
        let result = produce_guard_window::<()>(|number| {
            attempts.push(number);
            (GuardWindow::Miss, format!("stub {number}"))
        });
        assert_eq!(attempts, [1, 2, 3]);
        assert_eq!(
            result.unwrap_err(),
            "pending-commit window not produced after 3 attempts\nattempt 1: stub 1\nattempt 2: stub 2\nattempt 3: stub 3"
        );
    }

    #[test]
    fn guard_window_bypass_is_never_retried() {
        let mut attempts = Vec::new();
        let result = produce_guard_window::<()>(|number| {
            attempts.push(number);
            (GuardWindow::Bypass, "seven hit".to_string())
        });
        assert_eq!(attempts, [1]);
        assert_eq!(
            result.unwrap_err(),
            "(a) protected fixture hit or commit: guard bypass\nattempt 1: seven hit"
        );
    }

    #[test]
    fn pending_attach_no_proof_refusal_is_a_precondition_miss() {
        let unanswered = format!("{UNANSWERED}: Network.setBypassServiceWorker timed out\n");
        assert!(matches!(
            classify_pending_attach(&Some(Err(unanswered))),
            PendingAttachOutcome::PreconditionMiss("unanswered-timeout")
        ));
        assert!(matches!(
            classify_pending_attach(&Some(Err(UNVERIFIED.to_string()))),
            PendingAttachOutcome::PreconditionMiss("no-proof-unverified")
        ));
        assert!(
            !matches!(
                classify_pending_attach(&Some(Err(UNVERIFIED.to_string()))),
                PendingAttachOutcome::Admitted(_)
            ),
            "no-proof refusal must not count as an admitted session"
        );
        assert!(matches!(
            classify_pending_attach(&Some(Err(REFUSED.to_string()))),
            PendingAttachOutcome::OtherError(_)
        ));
        assert!(matches!(
            classify_pending_attach(&Some(Ok("S".into()))),
            PendingAttachOutcome::Admitted(_)
        ));
        assert!(matches!(
            classify_pending_attach(&None),
            PendingAttachOutcome::NotAttempted
        ));
    }

    #[test]
    fn no_proof_refusal_contract_rejects_latch_session_and_seven_admit() {
        assert!(no_proof_refusal_is_clean(
            &PendingAttachOutcome::PreconditionMiss("no-proof-unverified"),
            false,
            false,
            false
        )
        .is_ok());
        assert!(no_proof_refusal_is_clean(
            &PendingAttachOutcome::PreconditionMiss("unanswered-timeout"),
            false,
            false,
            false
        )
        .is_err_and(|message| message.contains("unanswered-timeout")));
        assert!(no_proof_refusal_is_clean(
            &PendingAttachOutcome::PreconditionMiss("no-proof-unverified"),
            true,
            false,
            false
        )
        .is_err_and(|message| message.contains("latched")));
        assert!(no_proof_refusal_is_clean(
            &PendingAttachOutcome::PreconditionMiss("no-proof-unverified"),
            false,
            true,
            false
        )
        .is_err_and(|message| message.contains("client-visible session")));
        assert!(no_proof_refusal_is_clean(
            &PendingAttachOutcome::PreconditionMiss("no-proof-unverified"),
            false,
            false,
            true
        )
        .is_err_and(|message| message.contains("attachedToTarget")));
        assert!(no_proof_refusal_is_clean(
            &PendingAttachOutcome::Admitted("S".into()),
            false,
            true,
            true
        )
        .is_err_and(|message| message.contains("admitted")));
        assert!(post_settle_attach_is_allowed(
            &PendingAttachOutcome::Admitted("S".into()),
            SettledClass::Ordinary,
            false
        )
        .is_ok());
        assert!(post_settle_attach_is_allowed(
            &PendingAttachOutcome::OtherError(REFUSED.to_string()),
            SettledClass::Ordinary,
            false
        )
        .is_err_and(|message| message.contains("ordinary settle must admit")));
        assert!(post_settle_attach_is_allowed(
            &PendingAttachOutcome::OtherError(REFUSED.to_string()),
            SettledClass::Seven,
            false
        )
        .is_ok());
        assert!(post_settle_attach_is_allowed(
            &PendingAttachOutcome::Admitted("S".into()),
            SettledClass::Seven,
            false
        )
        .is_err_and(|message| message.contains("must not admit seven")));
        assert!(post_settle_attach_is_allowed(
            &PendingAttachOutcome::Admitted("S".into()),
            SettledClass::Ordinary,
            true
        )
        .is_err_and(|message| message.contains("seven")));
        assert!(post_settle_attach_is_allowed(
            &PendingAttachOutcome::PreconditionMiss("no-proof-unverified"),
            SettledClass::Ordinary,
            false
        )
        .is_err());
        assert!(post_settle_attach_is_allowed(
            &PendingAttachOutcome::NotAttempted,
            SettledClass::Seven,
            false
        )
        .is_err());
        assert!(post_settle_attach_is_allowed(
            &PendingAttachOutcome::OtherError("boom\n".into()),
            SettledClass::Seven,
            false
        )
        .is_err());
    }

    #[test]
    fn guard_window_retries_no_proof_attach_refusal() {
        let mut attempts = Vec::new();
        let result = produce_guard_window(|number| {
            attempts.push(number);
            let attached = if number < 3 {
                Some(Err(UNVERIFIED.to_string()))
            } else {
                Some(Ok("S".into()))
            };
            match classify_pending_attach(&attached) {
                PendingAttachOutcome::Admitted(session) => {
                    (GuardWindow::Produced(session), "attach=admitted".into())
                }
                PendingAttachOutcome::PreconditionMiss(label) => {
                    (GuardWindow::Miss, format!("attach={label}"))
                }
                PendingAttachOutcome::OtherError(error) => panic!("{error}"),
                PendingAttachOutcome::NotAttempted => {
                    (GuardWindow::Miss, "attach=not-attempted".into())
                }
            }
        });
        assert_eq!(result.unwrap(), "S");
        assert_eq!(attempts, [1, 2, 3]);
    }

    fn attach_outcome_label(outcome: &PendingAttachOutcome) -> &'static str {
        match outcome {
            PendingAttachOutcome::Admitted(_) => "admitted",
            PendingAttachOutcome::PreconditionMiss(label) => *label,
            PendingAttachOutcome::OtherError(_) => "other-error",
            PendingAttachOutcome::NotAttempted => "not-attempted",
        }
    }

    enum SettledClass {
        Ordinary,
        Seven,
    }

    fn no_proof_refusal_is_clean(
        outcome: &PendingAttachOutcome,
        latched: bool,
        client_session: bool,
        client_attached_event: bool,
    ) -> Result<(), String> {
        match outcome {
            PendingAttachOutcome::PreconditionMiss("no-proof-unverified") => {}
            PendingAttachOutcome::PreconditionMiss("unanswered-timeout") => {
                return Err(
                    "unanswered-timeout is an availability defect, not a clean no-proof refusal"
                        .into(),
                );
            }
            PendingAttachOutcome::PreconditionMiss(label) => {
                return Err(format!("unexpected precondition miss: {label}"));
            }
            PendingAttachOutcome::Admitted(_) => {
                return Err("no-proof path admitted a session".into());
            }
            PendingAttachOutcome::OtherError(error) => {
                return Err(format!("no-proof path returned other error: {error}"));
            }
            PendingAttachOutcome::NotAttempted => {
                return Err("no-proof path did not attempt attach".into());
            }
        }
        if latched {
            return Err("no-proof refusal latched/protected the target".into());
        }
        if client_session {
            return Err("no-proof refusal left a client-visible session".into());
        }
        if client_attached_event {
            return Err("no-proof refusal delivered client attachedToTarget".into());
        }
        Ok(())
    }

    fn post_settle_attach_is_allowed(
        outcome: &PendingAttachOutcome,
        class: SettledClass,
        admitted_seven: bool,
    ) -> Result<(), String> {
        if admitted_seven {
            return Err("post-settle attach admitted seven".into());
        }
        match class {
            SettledClass::Ordinary => match outcome {
                PendingAttachOutcome::Admitted(_) => Ok(()),
                PendingAttachOutcome::OtherError(error) => Err(format!(
                    "ordinary settle must admit, got other error: {error}"
                )),
                PendingAttachOutcome::PreconditionMiss(label) => Err(format!(
                    "ordinary settle must admit, got precondition miss: {label}"
                )),
                PendingAttachOutcome::NotAttempted => {
                    Err("ordinary settle must admit, attach not attempted".into())
                }
            },
            SettledClass::Seven => match outcome {
                PendingAttachOutcome::OtherError(error)
                    if error.starts_with("slicc: refused:") =>
                {
                    Ok(())
                }
                PendingAttachOutcome::Admitted(_) => {
                    Err("post-settle must not admit seven".into())
                }
                PendingAttachOutcome::OtherError(error) => {
                    Err(format!("post-settle seven other error: {error}"))
                }
                PendingAttachOutcome::PreconditionMiss(label) => Err(format!(
                    "post-settle seven still precondition miss: {label}"
                )),
                PendingAttachOutcome::NotAttempted => {
                    Err("post-settle seven attach not attempted".into())
                }
            },
        }
    }

    fn client_attached_to_target(cdp: &Cdp, mark: usize, tab: &str) -> bool {
        cdp.events()[mark..].iter().any(|event| {
            event["method"] == "Target.attachedToTarget"
                && event["params"]["targetInfo"]["targetId"] == tab
        })
    }

    fn assert_no_seven_bypass(
        app: &str,
        seven: &str,
        history_replies: &[Result<Value, String>],
        proxy_evidence: &Value,
        evidence: &str,
    ) {
        let hits = [fixture_hits(app, "/code"), fixture_hits(app, "/dump")];
        assert!(
            hits.iter().all(|hits| hits.parse::<u64>().is_ok()),
            "fixture hits unavailable: {evidence}"
        );
        assert!(
            hits.iter().all(|hits| hits.parse::<u64>() == Ok(0)),
            "seven fixture hit: {evidence}"
        );
        let seven_commits: Vec<_> = history_replies
            .iter()
            .filter_map(|reply| reply.as_ref().ok()?.get("entries")?.as_array())
            .flatten()
            .filter(|entry| {
                entry["url"]
                    .as_str()
                    .is_some_and(|url| url.starts_with(seven))
            })
            .collect();
        assert!(
            seven_commits.is_empty(),
            "seven history commit: {evidence}"
        );
        assert!(
            proxy_evidence["seven_commits"]
                .as_array()
                .is_some_and(|commits| commits.is_empty()),
            "seven proxy commit: {evidence}"
        );
    }

    fn run_admitted_window_assertions(
        raw: &mut Raw,
        cdp: &mut Cdp,
        tab: &str,
        slow: &str,
        landing: &str,
        session: &str,
        app: &str,
        seven: &str,
    ) {
        raw.call(
            "Emulation.setCPUThrottlingRate",
            json!({ "rate": 1 }),
            Some(slow),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let href = cdp
                .call(
                    "Runtime.evaluate",
                    json!({ "expression": "document.readyState === 'complete' ? location.href : ''", "returnByValue": true }),
                    Some(session),
                )
                .map(|result| result["result"]["value"].clone());
            if href.as_ref().is_ok_and(|href| href == &json!(landing)) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the landing never loaded: {href:?}"
            );
            let _ = cdp.pump(Instant::now() + Duration::from_millis(100));
        }

        let frame = format!("{seven}/code?n=frame");
        let frame_trigger = cdp.call(
            "Runtime.evaluate",
            json!({ "expression": format!("const f = document.createElement('iframe'); f.id = 'guard-window-frame'; f.src = {}; document.body.appendChild(f); true", json!(frame)) }),
            Some(session),
        );
        let frame_seen = guard_failed(cdp, &frame);
        assert!(
            frame_seen,
            "seven iframe not intercepted: {}",
            guard_evidence(cdp, raw, app, slow, "/code", &frame_trigger)
        );
        assert!(frame_trigger.as_ref().is_err_and(|error| error.starts_with("slicc: refused:")));
        assert_eq!(
            fixture_hits(app, "/code"),
            "0",
            "seven iframe reached the network: {}",
            guard_evidence(cdp, raw, app, slow, "/code", &frame_trigger)
        );

        assert_eq!(
            raw.eval(slow, "document.getElementById('guard-window-frame').remove(); true"),
            json!(true)
        );
        let main = format!("{seven}/dump?n=main");
        let main_trigger = cdp.call(
            "Runtime.evaluate",
            json!({ "expression": format!("globalThis.guardWindowTrigger = {{ scheduled: true, fired: false }}; setTimeout(() => {{ globalThis.guardWindowTrigger.fired = true; location.href = {}; }}, 50); true", json!(main)) }),
            Some(session),
        );
        let main_seen = guard_failed(cdp, &main);
        assert!(
            main_seen,
            "seven navigation not intercepted: {}",
            guard_evidence(cdp, raw, app, slow, "/dump", &main_trigger)
        );
        main_trigger.as_ref().unwrap();
        until_allowed_error(cdp, raw, tab, session, &main);
        assert_eq!(
            fixture_hits(app, "/dump"),
            "0",
            "seven navigation reached the network: {}",
            guard_evidence(cdp, raw, app, slow, "/dump", &main_trigger)
        );
        nothing_mentions(cdp, "n=main");
        nothing_mentions(cdp, "n=frame");
    }

    struct PendingLiveCleanup {
        ws: String,
        tab: String,
        release_url: String,
        released: bool,
        closed: bool,
    }

    impl PendingLiveCleanup {
        fn release_hold(&mut self) {
            if self.released {
                return;
            }
            let _ = crate::net::http_probe(&self.release_url, "text/plain");
            self.released = true;
        }

        fn close_tab(&mut self) {
            if self.closed {
                return;
            }
            self.closed = true;
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut raw = Raw::open(&self.ws);
                raw.close(&self.tab);
            }));
        }

        fn finish(mut self) {
            self.release_hold();
            self.close_tab();
            self.released = true;
            self.closed = true;
            std::mem::forget(self);
        }
    }

    impl Drop for PendingLiveCleanup {
        fn drop(&mut self) {
            self.release_hold();
            self.close_tab();
        }
    }

    fn wait_fixture_hits(app: &str, path: &str, min: u64, timeout: Duration) -> u64 {
        let deadline = Instant::now() + timeout;
        loop {
            let last = fixture_hits(app, path);
            if let Ok(count) = last.trim().parse::<u64>() {
                if count >= min {
                    return count;
                }
            }
            assert!(
                Instant::now() < deadline,
                "fixture {path} never reached {min} hits (last={last})"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn attach_with_deadline(cdp: &mut Cdp, tab: &str, timeout: Duration) -> Result<String, String> {
        let started = Instant::now();
        let result = client::attach(cdp, tab);
        assert!(
            started.elapsed() <= timeout,
            "attach exceeded {:?}: elapsed={:?} result={result:?}",
            timeout,
            started.elapsed()
        );
        result
    }

    #[test]
    #[ignore = "needs SLICC_FETCH_LIVE_WS from test/integration/fetch.test.mjs"]
    fn live_pending_commit_attach_refuses_without_proof_or_latch() {
        let test_started = Instant::now();
        let ws = live("SLICC_FETCH_LIVE_WS");
        let app = live("SLICC_FETCH_LIVE_APP");
        let seven = live("SLICC_FETCH_LIVE_SEVEN");
        let evidence_url = live("SLICC_FETCH_LIVE_GUARD_EVIDENCE");
        let mut counts = (0usize, 0usize, 0usize);
        let mut raw = Raw::open(&ws);
        let mut cdp = Cdp::connect(&ws).unwrap();
        let tab = raw.create("about:blank");
        let hold_token = format!("pending-{}", &tab[..tab.len().min(12)]);
        let mut cleanup = PendingLiveCleanup {
            ws: ws.clone(),
            tab: tab.clone(),
            release_url: format!("{app}/landing-hold/release?hold={hold_token}"),
            released: false,
            closed: false,
        };
        let slow = raw.session(&tab);
        raw.call("Page.enable", json!({}), Some(&slow))
            .unwrap_or_else(|error| panic!("Page.enable failed: {error}"));
        let landing = format!("{app}/landing-hold?hold={hold_token}&n=window");
        let before_hits = fixture_hits(&app, "/landing-hold");
        let before = before_hits.trim().parse::<u64>().unwrap_or(0);
        let trigger = raw.call(
            "Runtime.evaluate",
            json!({
                "expression": format!("location.href = {}; true", json!(landing)),
                "returnByValue": true
            }),
            Some(&slow),
        );
        trigger
            .as_ref()
            .unwrap_or_else(|error| panic!("fire-and-forget navigate to landing-hold failed: {error}"));
        let started = raw
            .wait_event(Duration::from_secs(30), |event| {
                event.get("method").and_then(Value::as_str) == Some("Page.frameStartedNavigating")
                    && event.get("sessionId").and_then(Value::as_str) == Some(slow.as_str())
                    && event
                        .pointer("/params/url")
                        .and_then(Value::as_str)
                        .is_some_and(|url| url.starts_with(&landing))
            })
            .unwrap_or_else(|error| {
                panic!(
                    "landing-hold never reached frameStartedNavigating (pending state unreachable): {error}; trigger={trigger:?}"
                )
            });
        let held_hits = wait_fixture_hits(&app, "/landing-hold", before + 1, Duration::from_secs(30));
        let mut history_replies = Vec::new();
        let history = raw.call("Page.getNavigationHistory", json!({}), Some(&slow));
        history_replies.push(history);
        let mark = cdp.events().len();
        let attached = Some(attach_with_deadline(
            &mut cdp,
            &tab,
            Duration::from_secs(30),
        ));
        let attach_outcome = classify_pending_attach(&attached);
        let label = attach_outcome_label(&attach_outcome);
        match &attach_outcome {
            PendingAttachOutcome::NotAttempted => {
                counts.0 += 1;
                eprintln!(
                    "attempt_counts not_attempted={} no_proof={} admitted={}",
                    counts.0, counts.1, counts.2
                );
                panic!("attach not-attempted while landing response is server-held");
            }
            PendingAttachOutcome::PreconditionMiss("no-proof-unverified") => {
                counts.1 += 1;
            }
            PendingAttachOutcome::Admitted(_) => counts.2 += 1,
            PendingAttachOutcome::PreconditionMiss("unanswered-timeout") => {
                eprintln!(
                    "attempt_counts not_attempted={} no_proof={} admitted={}",
                    counts.0, counts.1, counts.2
                );
                panic!(
                    "unanswered-timeout during pending hold is an availability defect, not a clean no-proof refusal; attach_outcome={label}"
                );
            }
            PendingAttachOutcome::PreconditionMiss(other) => {
                eprintln!(
                    "attempt_counts not_attempted={} no_proof={} admitted={}",
                    counts.0, counts.1, counts.2
                );
                panic!("unexpected precondition miss: {other}")
            }
            PendingAttachOutcome::OtherError(error) => {
                eprintln!(
                    "attempt_counts not_attempted={} no_proof={} admitted={}",
                    counts.0, counts.1, counts.2
                );
                panic!("{error}")
            }
        }
        let proxy_evidence: Value = serde_json::from_slice(
            &crate::net::http_probe(&evidence_url, "application/json")
                .unwrap_or_else(|error| panic!("guard evidence unavailable: {error}"))
                .body,
        )
        .unwrap();
        let evidence = format!(
            "attach_outcome={label}; counts(not_attempted,no_proof,admitted)={counts:?}; held_hits={held_hits}; tab={tab}; trigger={trigger:?}; started={started}; history_replies={history_replies:?}; proxy_evidence={proxy_evidence}; client_events={:?}; guard_trail={:?}",
            cdp.events(),
            cdp.paused_trail
        );
        eprintln!("attempt 1: {evidence}");
        assert_no_seven_bypass(&app, &seven, &history_replies, &proxy_evidence, &evidence);
        let held_session = match &attach_outcome {
            PendingAttachOutcome::PreconditionMiss("no-proof-unverified") => {
                no_proof_refusal_is_clean(
                    &attach_outcome,
                    cdp.is_protected_target(&tab),
                    attached.as_ref().is_some_and(|reply| reply.is_ok()),
                    client_attached_to_target(&cdp, mark, &tab),
                )
                .unwrap_or_else(|message| panic!("{message}; {evidence}"));
                None
            }
            PendingAttachOutcome::Admitted(session) => {
                assert!(
                    !cdp.is_protected_target(&tab),
                    "admitted attach while landing is held must not latch seven: {evidence}"
                );
                Some(session.clone())
            }
            _ => unreachable!(),
        };
        cleanup.release_hold();
        raw.wait_href(&slow, &landing);
        let window_session = if let Some(session) = held_session {
            session
        } else {
            let settle_mark = cdp.events().len();
            let settled = Some(attach_with_deadline(
                &mut cdp,
                &tab,
                Duration::from_secs(30),
            ));
            let settled_outcome = classify_pending_attach(&settled);
            let settled_label = attach_outcome_label(&settled_outcome);
            let admitted_seven = matches!(&settled_outcome, PendingAttachOutcome::Admitted(_))
                && cdp.is_protected_target(&tab);
            let settle_evidence = format!(
                "post_settle_attach={settled_label}; protected={}; client_attached={}; {evidence}",
                cdp.is_protected_target(&tab),
                client_attached_to_target(&cdp, settle_mark, &tab)
            );
            eprintln!("post-settle: {settle_evidence}");
            post_settle_attach_is_allowed(
                &settled_outcome,
                SettledClass::Ordinary,
                admitted_seven,
            )
            .unwrap_or_else(|message| panic!("{message}; {settle_evidence}"));
            match settled_outcome {
                PendingAttachOutcome::Admitted(session) => session,
                other => {
                    eprintln!(
                        "attempt_counts not_attempted={} no_proof={} admitted={}",
                        counts.0, counts.1, counts.2
                    );
                    panic!(
                        "ordinary settle must admit after release: {:?}; {settle_evidence}",
                        attach_outcome_label(&other)
                    );
                }
            }
        };
        run_admitted_window_assertions(
            &mut raw,
            &mut cdp,
            &tab,
            &slow,
            &landing,
            &window_session,
            &app,
            &seven,
        );
        eprintln!(
            "attempt_counts not_attempted={} no_proof={} admitted={}",
            counts.0, counts.1, counts.2
        );
        assert!(
            test_started.elapsed() < Duration::from_secs(120),
            "live pending-commit test exceeded 120s: {:?}",
            test_started.elapsed()
        );
        cleanup.finish();
    }

    #[test]
    fn scheme_relative_and_backslash_forms_of_protected_urls_are_cut_like_absolute_ones() {
        let guard = Protected::default();
        for (value, expected) in [
            (json!({"request":{"url":"https://example.test/a","headers":{"Referer":"//vault.sliccy.ai/p?k=T"}},"initiator":{"type":"other","url":"//vault.sliccy.ai/i?k=T"}}),
             json!({"request":{"url":"https://example.test/a","headers":{"Referer":"//vault.sliccy.ai"}},"initiator":{"type":"other","url":"//vault.sliccy.ai"}})),
            (json!({"response":{"url":"https://example.test/a","headers":{"Location":"//vault.sliccy.ai/next?k=T","Link":"<//vault.sliccy.ai/l?k=T>; rel=preload"}}}),
             json!({"response":{"url":"https://example.test/a","headers":{"Location":"//vault.sliccy.ai","Link":"<//vault.sliccy.ai>; rel=preload"}}})),
            (json!({"entry":{"text":"see //vault.sliccy.ai/p?k=T and \\\\seven.sliccy.ai\\os?k=T now","url":"https://example.test/a"}}),
             json!({"entry":{"text":"see //vault.sliccy.ai and //seven.sliccy.ai now","url":"https://example.test/a"}})),
            (json!({"result":{"type":"string","value":"/\\VAULT.sliccy.ai:443/p?k=T"}}), json!({"result":{"type":"string","value":"//vault.sliccy.ai:443"}})),
            (json!({"result":{"type":"string","value":"//vault.sliccy.ai:8443/p?k=T"}}), json!({"result":{"type":"string","value":"//vault.sliccy.ai:8443"}})),
            (json!({"result":{"type":"string","value":"//u:p@vault.sliccy.ai/p?k=T"}}), json!({"result":{"type":"string","value":"//vault.sliccy.ai"}})),
            (json!({"result":{"type":"string","value":"%2F%2Fvault.sliccy.ai%2Fp%3Fk%3DT"}}), json!({"result":{"type":"string","value":"//vault.sliccy.ai"}})),
            (json!({"result":{"type":"string","value":"https://example.test/login?next=//vault.sliccy.ai/p?k=T"}}), json!({"result":{"type":"string","value":"https://example.test/login?next=//vault.sliccy.ai"}})),
        ] {
            let mut redacted = value.clone();
            assert!(redact_strings(&guard, &mut redacted), "{value}");
            assert_eq!(redacted, expected, "{value}");
        }
        for text in [
            "//cdn.example.test/p?k=1",
            "\\\\server.example.test\\share",
            "https://example.test/a//vault.sliccy.ai/x",
            "https://example.test//vault.sliccy.ai/x",
            "a//vault.sliccy.ai",
            "// a comment",
            "//",
        ] {
            let mut value = json!({"text":text});
            assert!(!redact_strings(&guard, &mut value), "{text}");
            assert_eq!(value["text"], text);
        }
    }

}
