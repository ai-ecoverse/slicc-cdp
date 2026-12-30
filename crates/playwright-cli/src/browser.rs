use crate::cdp::{self, Cdp};
use crate::keys;
use crate::landing::{self, Anchor, Gesture, Scope};
use crate::net::base64_decode;
#[cfg(any(target_arch = "wasm32", test))]
use crate::net::base64_encode;
use crate::route;
use crate::session::{self, Session};
use crate::snapshot::{self, FrameRec, RefRec};
use crate::trace;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct PageInfo {
    pub target_id: String,
    pub url: String,
    pub title: String,
}

pub fn list_pages(cdp: &mut Cdp) -> Result<Vec<PageInfo>, String> {
    listed_pages(cdp).map(Option::unwrap_or_default)
}

pub fn listed_pages(cdp: &mut Cdp) -> Result<Option<Vec<PageInfo>>, String> {
    let result = cdp.call("Target.getTargets", json!({}), None)?;
    let Some(infos) = result.get("targetInfos").and_then(Value::as_array).cloned() else { return Ok(None) };
    let mut pages = Vec::new();
    for info in infos {
        if info.get("type").and_then(|v| v.as_str()) != Some("page") {
            continue;
        }
        let target_id = info
            .get("targetId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let url = info.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let title = info
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if is_internal(&url, &title) && !cdp.recovering(&target_id) || target_id.is_empty() || cdp.is_protected_target(&target_id) {
            continue;
        }
        pages.push(PageInfo {
            target_id,
            url,
            title,
        });
    }
    Ok(Some(pages))
}

pub fn is_internal(url: &str, title: &str) -> bool {
    let url = url.trim();
    let title = title.trim();
    (title == "Omnibox Popup" && !url::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https")))        || cdp_client::protected::Protected::default().url(url)
        || url.starts_with("chrome-search://")
        || (url.is_empty() && title.to_ascii_lowercase().ends_with("popup"))
}

pub struct OpenedTab {
    pub id: String,
    pub trace_missing: bool,
}

fn opened_destination(events: &[Value], session: &str, navigation: &Value, url: &str) -> bool {
    let (Some(id), Some(loader)) = (navigation["frameId"].as_str(), navigation["loaderId"].as_str()) else {
        return false;
    };
    let Ok(destination) = url::Url::parse(url) else { return false };
    if id.is_empty() || loader.is_empty() || !matches!(destination.scheme(), "http" | "https") {
        return false;
    }
    let root = events.iter().rev()
        .filter(|event| event["sessionId"] == session && event["method"] == "Page.frameNavigated")
        .filter_map(|event| event.pointer("/params/frame"))
        .find(|frame| frame.get("parentId").is_none());
    root.is_some_and(|frame| {
        let fragment = frame["urlFragment"].as_str().unwrap_or("");
        frame["id"] == id && frame["loaderId"] == loader
            && frame["unreachableUrl"].as_str().unwrap_or("").is_empty()
            && frame["url"].as_str().is_some_and(|href| format!("{href}{fragment}") == destination.as_str())
    })
}

pub fn create_target(
    cdp: &mut Cdp,
    state: &mut Session,
    url: &str,
    foreground: bool,
) -> Result<OpenedTab, String> {
    create_target_tracking(cdp, state, url, foreground, |_| {})
}

pub(crate) fn create_target_tracking(
    cdp: &mut Cdp,
    state: &mut Session,
    url: &str,
    foreground: bool,
    created: impl FnOnce(&str),
) -> Result<OpenedTab, String> {
    let blank = url.eq_ignore_ascii_case("about:blank");
    let result = cdp.call(
        "Target.createTarget",
        json!({
            "url": if blank { url } else { "about:blank" },
            "background": !foreground
        }),
        None,
    )?;
    let target_id = result
        .get("targetId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Target.createTarget returned no targetId\n".to_string())?
        .to_string();
    created(&target_id);
    if foreground {
        let _ = cdp.call("Target.activateTarget", json!({ "targetId": target_id }), None);
    }
    let session = cdp::attach(cdp, &target_id)?;
    enable_page(cdp, &session)?;
    if let Err(message) = trace::enable(cdp, &session) {
        cdp::detach(cdp, &session);
        return Err(message);
    }
    if let Err(message) = route::arm(cdp, &target_id, &session, &state.routes) {
        cdp::detach(cdp, &session);
        return Err(message);
    }
    if let Err(message) = crate::page_tools::arm_network(cdp, &session, state) {
        route::disarm(cdp, &session);
        cdp::detach(cdp, &session);
        return Err(message);
    }
    let mut abandon = false;
    let mut navigation = None;
    let mark = cdp.events().len();
    let loaded = if blank {
        if cdp.document_locked(&session) && !cdp.session_blocked(&session) {
            Ok(())
        } else {
            cdp.wait_load(&session)
        }
    } else {
        match cdp.call("Page.navigate", json!({ "url": url }), Some(&session)) {
            Ok(result) => {
                if let Some(error) = result
                    .get("errorText")
                    .and_then(|value| value.as_str())
                    .filter(|error| !error.is_empty())
                {
                    abandon = true;
                    Err(format!("navigate: {error}\n"))
                } else if navigation_commits(&result) {
                    navigation = Some(result);
                    cdp.wait_load_since(&session, mark)
                } else {
                    Ok(())
                }
            }
            Err(message) => {
                abandon = true;
                Err(message)
            }
        }
    };
    let traced = trace::absorb(cdp, &session);
    route::disarm(cdp, &session);
    cdp::detach(cdp, &session);
    if let Err(message) = loaded {
        if abandon {
            let closed = close_target(cdp, &target_id);
            return Err(closed.err().unwrap_or(message));
        }
        return Err(message);
    }
    let trace_missing = match traced {
        Ok((console, requests)) => {
            session::push_trace(state, &target_id, console, requests);
            false
        }
        Err(err) if err != cdp::RENDERER_CRASHED && !cdp::transport_error(&err)
            && !cdp.guard().url(url) && navigation.as_ref().is_some_and(|nav|
                opened_destination(cdp.events().get(mark..).unwrap_or_default(), &session, nav, url)) => true,
        Err(err) => return Err(err),
    };
    session::note_owned(state, &target_id);
    if let Some(proof) = cdp.created_blank(&target_id) { state.created_blanks.insert(target_id.clone(), proof); }
    Ok(OpenedTab { id: target_id, trace_missing })
}

pub fn watch_content(cdp: &mut Cdp, state: &Session, target: &str) -> Result<String, String> {
    cdp.require_content_target(target)?;
    watch_attach(cdp, state, target)
}

pub fn watch_attach(cdp: &mut Cdp, state: &Session, target_id: &str) -> Result<String, String> {
    let session = cdp::attach(cdp, target_id)?;
    if state.owned.iter().any(|owned| owned == target_id) {
        if let Some(proof) = state.created_blanks.get(target_id) { cdp.restore_created_blank(target_id, proof); }
    }
    if let Err(message) = trace::enable(cdp, &session) {
        cdp::detach(cdp, &session);
        return Err(message);
    }
    if let Err(message) = route::arm(cdp, target_id, &session, &state.routes) {
        cdp::detach(cdp, &session);
        return Err(message);
    }
    if let Err(message) = arm_network_when_ordinary(cdp, &session, state) {
        route::disarm(cdp, &session);
        cdp::detach(cdp, &session);
        return Err(message);
    }
    Ok(session)
}

pub(crate) fn arm_network_when_ordinary(cdp: &mut Cdp, session: &str, state: &Session) -> Result<(), String> {
    if cdp.content_blocked(session) { Ok(()) } else { crate::page_tools::arm_network(cdp, session, state) }
}

pub fn watch_detach(
    cdp: &mut Cdp,
    state: &mut Session,
    target_id: &str,
    session: &str,
) -> Result<(), String> {
    let traced = trace::absorb(cdp, session);
    route::disarm(cdp, session);
    cdp::detach(cdp, session);
    let (console, requests) = traced?;
    session::push_trace(state, target_id, console, requests);
    Ok(())
}

fn enable_page(cdp: &mut Cdp, session: &str) -> Result<(), String> {
    match cdp.call("Page.enable", json!({}), Some(session)) {
        Ok(_) => Ok(()),
        Err(err) if cdp_error_response("Page.enable", &err) => Ok(()),
        Err(err) => Err(err),
    }
}

fn cdp_error_response(method: &str, err: &str) -> bool {
    err.starts_with(&format!("{method}:"))
}

fn navigation_commits(result: &Value) -> bool {
    if result.get("isDownload").and_then(|value| value.as_bool()) == Some(true) {
        return false;
    }
    match result.get("loaderId").and_then(|value| value.as_str()) {
        Some(loader_id) if !loader_id.is_empty() => true,
        _ => false,
    }
}

pub fn activate(cdp: &mut Cdp, target_id: &str) -> Result<(), String> {
    cdp.call(
        "Target.activateTarget",
        json!({ "targetId": target_id }),
        None,
    )?;
    Ok(())
}

pub fn close_target(cdp: &mut Cdp, target_id: &str) -> Result<(), String> {
    cdp.call("Target.closeTarget", json!({ "targetId": target_id }), None)?;
    Ok(())
}

pub fn navigate_away(cdp: &mut Cdp, state: &mut Session, target_id: &str, url: &str) -> Result<bool, String> {
    if !cdp.navigate_away(target_id, url)? { return Ok(false) }
    let session = watch_attach(cdp, state, target_id)?;
    watch_detach(cdp, state, target_id, &session)?;
    Ok(true)
}

pub fn navigate(
    cdp: &mut Cdp,
    state: &mut Session,
    target_id: &str,
    url: &str,
) -> Result<(), String> {
    if navigate_away(cdp, state, target_id, url)? { return Ok(()) }
    let session = cdp::attach(cdp, target_id)?;
    let result = (|| {
        cdp.call("Page.enable", json!({}), Some(&session))?;
        trace::enable(cdp, &session)?;
        route::arm(cdp, target_id, &session, &state.routes)?;
        let deferred = cdp.content_blocked(&session);
        arm_network_when_ordinary(cdp, &session, state)?;
        let mark = cdp.events().len();
        let result = cdp.call("Page.navigate", json!({ "url": url }), Some(&session))?;
        if let Some(error) = result.get("errorText").and_then(|v| v.as_str()) {
            if error == "net::ERR_ABORTED" && leave_question(cdp, &session, mark) == Some(LeaveQuestion::Stay) {
                return Err(format!("navigate: {error}: the page asked whether to leave it, and the answer was to stay\n"));
            }
            return Err(format!("navigate: {error}\n"));
        }
        let locked = |cdp: &Cdp| cdp.document_locked(&session) && !cdp.session_blocked(&session);
        let wait_for_event = locked(cdp) || match cdp.wait_load(&session) {
            Ok(()) => false,
            Err(err) if locked(cdp) && err.trim_end() == cdp.guard().refusal() => true,
            Err(err) => return Err(err),
        };
        if wait_for_event && navigation_commits(&result) { cdp.wait_load_since(&session, mark)?; }
        if deferred { arm_network_when_ordinary(cdp, &session, state)?; }
        Ok(())
    })();
    let traced = trace::absorb(cdp, &session);
    route::disarm(cdp, &session);
    cdp::detach(cdp, &session);
    result?;
    let (console, requests) = traced?;
    session::push_trace(state, target_id, console, requests);
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum LeaveQuestion { Open, Leave, Stay }

fn leave_question(cdp: &Cdp, session: &str, mark: usize) -> Option<LeaveQuestion> {
    let mut question = None;
    for event in cdp.events().get(mark..).unwrap_or_default().iter().filter(|event| event["sessionId"] == session) {
        match event["method"].as_str() {
            Some("Page.javascriptDialogOpening") => question = (event["params"]["type"] == "beforeunload").then_some(LeaveQuestion::Open),
            Some("Page.javascriptDialogClosed") if question == Some(LeaveQuestion::Open) => {
                question = Some(if event["params"]["result"] == false { LeaveQuestion::Stay } else { LeaveQuestion::Leave });
            }
            _ => {}
        }
    }
    question
}

struct HistoryStep {
    script: &'static str,
    moved: &'static str,
    stayed: &'static str,
    asking: &'static str,
    unchanged: &'static str,
    waited: &'static str,
    same_address: &'static str,
}

struct HistoryPlace { index: usize, count: usize, url: String }

fn history_place(cdp: &mut Cdp, session: &str) -> Option<HistoryPlace> {
    let history = cdp.call_for("Page.getNavigationHistory", json!({}), Some(session), HISTORY_READ).ok()?;
    let index = usize::try_from(history["currentIndex"].as_u64()?).ok()?;
    let entries = history["entries"].as_array()?;
    let url = entries.get(index)?["url"].as_str()?.to_string();
    Some(HistoryPlace { index, count: entries.len(), url })
}

pub fn go_back(cdp: &mut Cdp, session: &str) -> Result<&'static str, String> {
    step_history(cdp, session, &BACK, |place| place.index == 0)
}

pub fn go_forward(cdp: &mut Cdp, session: &str) -> Result<&'static str, String> {
    step_history(cdp, session, &FORWARD, |place| place.index + 1 >= place.count)
}

fn step_history(cdp: &mut Cdp, session: &str, step: &HistoryStep, at_end: fn(&HistoryPlace) -> bool) -> Result<&'static str, String> {
    let _ = cdp.call("Page.enable", json!({}), Some(session));
    let before = history_place(cdp, session);
    let mark = cdp.events().len();
    evaluate(cdp, session, step.script, false)?;
    let _ = cdp.wait_load(session);
    let Some(before) = before else { return Ok(step.moved) };
    let deadline = Instant::now() + HISTORY_WAIT;
    let mut after = None;
    loop {
        let question = leave_question(cdp, session, mark);
        if question == Some(LeaveQuestion::Stay) { return Ok(step.stayed) }
        if question != Some(LeaveQuestion::Open) {
            after = history_place(cdp, session).or(after);
            if after.as_ref().is_some_and(|after| after.index != before.index || after.url != before.url) || at_end(&before) { break }
        }
        if cdp.content_blocked(session) { return Ok(step.moved) }
        if Instant::now() >= deadline {
            if question == Some(LeaveQuestion::Open) { return Ok(step.asking) }
            break;
        }
        let next = Instant::now() + HISTORY_POLL;
        while Instant::now() < next {
            if cdp.pump(next).is_err() { return Ok(step.moved) }
        }
    }
    Ok(match after {
        Some(after) if after.url != before.url => step.moved,
        Some(after) if after.index != before.index => step.same_address,
        Some(_) if at_end(&before) => step.unchanged,
        Some(_) => step.waited,
        None => step.moved,
    })
}

pub struct EvalValue {
    pub value: Value,
    pub defined: bool,
}

pub fn page_location(cdp: &mut Cdp, session: &str) -> Result<(String, String), String> {
    let evaluated = evaluate(
        cdp,
        session,
        "JSON.stringify({href:location.href,title:document.title})",
        false,
    )?;
    let text = match evaluated.value {
        Value::String(text) => text,
        other => other.to_string(),
    };
    let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let href = parsed
        .get("href")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let title = parsed
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Ok((href, title))
}

pub fn aria_capture(
    cdp: &mut Cdp,
    session: &str,
    frame_id: &str,
    prefix: &str,
    options: snapshot::Options,
    default_context: bool,
) -> Result<snapshot::Capture, String> {
    let context_id = if default_context {
        Value::Null
    } else {
        let world = cdp.call(
            "Page.createIsolatedWorld",
            json!({ "frameId": frame_id, "grantUniveralAccess": true }),
            Some(session),
        )?;
        world.get("executionContextId").cloned()
            .ok_or_else(|| "Page.createIsolatedWorld returned no executionContextId\n".to_string())?
    };
    let mut params = json!({
        "expression": snapshot::expression(prefix, options),
        "returnByValue": true,
    });
    if !context_id.is_null() {
        params["contextId"] = context_id.clone();
    }
    let result = cdp.call("Runtime.evaluate", params, Some(session))?;
    if let Some(details) = result.get("exceptionDetails") {
        return Err(exception_message(details));
    }
    let mut capture = snapshot::parse_capture(result.pointer("/result/value").unwrap_or(&Value::Null))?;
    if capture.refs.is_empty() {
        return Ok(capture);
    }
    let described = describe_elements(cdp, session, &context_id, capture.refs.len());
    let _ = cdp.call(
        "Runtime.releaseObjectGroup",
        json!({ "objectGroup": ARIA_GROUP }),
        Some(session),
    );
    for (rec, (backend, frame)) in capture.refs.iter_mut().zip(described?) {
        rec.backend_node_id = backend;
        rec.content_frame = frame;
    }
    Ok(capture)
}

const ARIA_GROUP: &str = "slicc-aria-snapshot";

type Described = (Option<u64>, Option<String>);

fn describe_elements(
    cdp: &mut Cdp,
    session: &str,
    context_id: &Value,
    count: usize,
) -> Result<Vec<Described>, String> {
    let mut params = json!({
        "expression": format!("globalThis[{}]", Value::from(snapshot::ELEMENTS_KEY)),
        "objectGroup": ARIA_GROUP,
    });
    if !context_id.is_null() {
        params["contextId"] = context_id.clone();
    }
    let handle = cdp.call("Runtime.evaluate", params, Some(session))?;
    let array = handle
        .pointer("/result/objectId")
        .and_then(Value::as_str)
        .ok_or_else(|| "snapshot: the page returned no elements\n".to_string())?
        .to_string();
    let properties = cdp.call(
        "Runtime.getProperties",
        json!({ "objectId": array, "ownProperties": true }),
        Some(session),
    )?;
    let mut objects = vec![None; count];
    for item in properties.get("result").and_then(Value::as_array).into_iter().flatten() {
        let index = item.get("name").and_then(Value::as_str).and_then(|name| name.parse::<usize>().ok());
        let object = item.pointer("/value/objectId").and_then(Value::as_str);
        if let (Some(index), Some(object)) = (index.filter(|index| *index < count), object) {
            objects[index] = Some(object.to_string());
        }
    }
    let batch = objects.iter().flatten().map(|object| json!({ "objectId": object })).collect();
    let mut described = cdp.call_batch("DOM.describeNode", batch, Some(session))?.into_iter();
    let mut out = Vec::with_capacity(count);
    for object in objects {
        if object.is_none() {
            out.push((None, None));
            continue;
        }
        let node = described.next().unwrap_or(Value::Null);
        out.push((
            node.pointer("/node/backendNodeId").and_then(Value::as_u64),
            node.pointer("/node/frameId").and_then(Value::as_str).map(str::to_string),
        ));
    }
    Ok(out)
}

const PENDING_FRAME_URL: &str = "(navigating)";

const FRAME_COMMIT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

pub fn frame_tree(cdp: &mut Cdp, session: &str) -> Result<Vec<FrameRec>, String> {
    let from = cdp.events().len();
    enable_page(cdp, session)?;
    let result = cdp.call("Page.getFrameTree", json!({}), Some(session))?;
    let mut frames = snapshot::flatten_frame_tree(&result);
    if let (Some(root), Some(url)) = (frames.first_mut(), projected_root_url(cdp, session, &result["frameTree"]["frame"])) {
        root.url = url;
    }
    await_child_commits(cdp, session, from, &mut frames, FRAME_COMMIT_WAIT)?;
    Ok(frames)
}

fn projected_root_url(cdp: &Cdp, session: &str, root: &Value) -> Option<String> {
    let failed = root.get("unreachableUrl")?.as_str()?;
    let url = root["url"].as_str()?;
    let bare = failed.is_empty() || failed == "about:blank" || failed.split_once("://").is_some_and(|(scheme, rest)| !scheme.is_empty() && !rest.contains(['/', '?', '#', '@']));
    if !bare || root.get("parentId").is_some() || root["securityOrigin"] != "://" || !cdp.guard().error_page_url(url) { return None }
    if cdp.content_blocked(session) { return Some(failed.to_string()) }
    cdp.document_locked(session).then(|| url.strip_suffix('/').unwrap_or(url).to_string())
}

pub fn page_frames(cdp: &mut Cdp, session: &str) -> Result<Vec<FrameRec>, String> {
    let mut frames = frame_tree(cdp, session)?;
    cdp.link_remote_frames(&mut frames)?;
    Ok(frames)
}

fn remote_url(guard: &cdp_client::protected::Protected, url: &str) -> bool {
    ordinary_frame_url(guard, url)
}

pub(crate) fn ordinary_frame_url(guard: &cdp_client::protected::Protected, url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|parsed| matches!(parsed.scheme(), "http" | "https"))
        && !guard.url(url)
        && !guard.extension_frame(url)
}

pub fn open_frame(cdp: &mut Cdp, frame: &FrameRec) -> Result<(String, Vec<FrameRec>), String> {
    let refusal = format!("{}\n", cdp.guard().refusal());
    let target = frame.target.as_deref().filter(|target| {
        *target == frame.frame_id && remote_url(cdp.guard(), &frame.url) && !cdp.is_protected_target(target)
    });
    let Some(target) = target else {
        return Err(refusal);
    };
    let session = cdp::attach(cdp, target)?;
    let frames = frame_tree(cdp, &session);
    match frames {
        Ok(frames) if frames.first().is_some_and(|root| root.frame_id == target && remote_url(cdp.guard(), &root.url)) => Ok((session, frames)),
        other => {
            cdp::detach(cdp, &session);
            Err(other.err().unwrap_or(refusal))
        }
    }
}

pub fn frame_session(cdp: &mut Cdp, session: &str, frame_id: &str) -> Result<Option<String>, String> {
    let frames = page_frames(cdp, session)?;
    match frames.into_iter().find(|frame| frame.frame_id == frame_id && frame.target.is_some()) {
        Some(frame) => open_frame(cdp, &frame).map(|(child, _)| Some(child)),
        None => Ok(None),
    }
}

pub fn ref_session(cdp: &mut Cdp, session: &str, rec: &RefRec) -> Result<(RefRec, Option<String>), String> {
    let Some(target) = rec.target.as_deref() else {
        return Ok((rec.clone(), None));
    };
    let child = frame_session(cdp, session, target)?
        .ok_or_else(|| cdp.unverified())?;
    Ok((RefRec { page: Some(session.to_string()), ..rec.clone() }, Some(child)))
}

fn await_child_commits(
    cdp: &mut Cdp,
    session: &str,
    from: usize,
    frames: &mut [FrameRec],
    timeout: std::time::Duration,
) -> Result<(), String> {
    let deadline = std::time::Instant::now() + timeout;
    for frame in frames
        .iter_mut()
        .filter(|frame| frame.parent_frame_id.is_some() && frame.url.is_empty())
    {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let id = frame.frame_id.clone();
        let event = cdp.wait_event(from, remaining, |event| {
            committed_frame_url(event, session, &id).is_some()
        })?;
        if let Some(url) = event.and_then(|event| committed_frame_url(&event, session, &id)) {
            frame.url = url;
        }
    }
    Ok(())
}

fn committed_frame_url(event: &Value, session: &str, frame_id: &str) -> Option<String> {
    if event.get("method").and_then(|v| v.as_str()) != Some("Page.frameNavigated")
        || event.get("sessionId").and_then(|v| v.as_str()) != Some(session)
    {
        return None;
    }
    let frame = event.pointer("/params/frame")?;
    if frame.get("id").and_then(|v| v.as_str()) != Some(frame_id) {
        return None;
    }
    frame
        .get("url")
        .and_then(|v| v.as_str())
        .filter(|url| !url.is_empty())
        .map(str::to_string)
}

pub fn frame_display_url(url: &str) -> String {
    if url.is_empty() {
        PENDING_FRAME_URL.to_string()
    } else {
        crate::sanitize::display_url(url)
    }
}

pub fn evaluate(cdp: &mut Cdp, session: &str, expression: &str, await_promise: bool) -> Result<EvalValue, String> {
    let result = cdp.call(
        "Runtime.evaluate",
        json!({
            "expression": expression,
            "returnByValue": true,
            "awaitPromise": await_promise,
        }),
        Some(session),
    )?;
    if let Some(details) = result.get("exceptionDetails") {
        return Err(exception_message(details));
    }
    let remote = result.get("result").cloned().unwrap_or(Value::Null);
    let defined = remote.get("type").and_then(|v| v.as_str()) != Some("undefined");
    let value = remote.get("value").cloned().unwrap_or(Value::Null);
    Ok(EvalValue { value, defined })
}

pub fn evaluate_in_frame(
    cdp: &mut Cdp,
    session: &str,
    frame_id: &str,
    expression: &str,
) -> Result<EvalValue, String> {
    let world = cdp.call(
        "Page.createIsolatedWorld",
        json!({ "frameId": frame_id, "grantUniveralAccess": true }),
        Some(session),
    )?;
    let context_id = world
        .get("executionContextId")
        .cloned()
        .ok_or_else(|| "Page.createIsolatedWorld returned no executionContextId\n".to_string())?;
    let result = cdp.call(
        "Runtime.evaluate",
        json!({
            "expression": expression,
            "contextId": context_id,
            "returnByValue": true,
            "awaitPromise": true,
        }),
        Some(session),
    )?;
    if let Some(details) = result.get("exceptionDetails") {
        return Err(exception_message(details));
    }
    let remote = result.get("result").cloned().unwrap_or(Value::Null);
    let defined = remote.get("type").and_then(|v| v.as_str()) != Some("undefined");
    let value = remote.get("value").cloned().unwrap_or(Value::Null);
    Ok(EvalValue { value, defined })
}

const EVAL_GROUP: &str = "slicc-eval";

pub fn evaluate_called(
    cdp: &mut Cdp,
    session: &str,
    frame_id: Option<&str>,
    expression: &str,
) -> Result<EvalValue, String> {
    evaluate_called_context(cdp, session, frame_id, None, expression)
}

pub(crate) fn evaluate_called_context(
    cdp: &mut Cdp,
    session: &str,
    frame_id: Option<&str>,
    context: Option<&str>,
    expression: &str,
) -> Result<EvalValue, String> {
    let mut params = json!({
        "expression": expression,
        "returnByValue": false,
        "awaitPromise": true,
        "objectGroup": EVAL_GROUP,
    });
    if let Some(frame_id) = frame_id {
        let world = cdp.call(
            "Page.createIsolatedWorld",
            json!({ "frameId": frame_id, "grantUniveralAccess": true }),
            Some(session),
        )?;
        params["contextId"] = world
            .get("executionContextId")
            .cloned()
            .ok_or("Page.createIsolatedWorld returned no executionContextId\n".to_string())?;
    }
    if let Some(context) = context { params["uniqueContextId"] = json!(context); }
    let source = expression.trim();
    if source.starts_with("function") || source.starts_with("async function") {
        let wrapped = format!("({source}\n)");
        let mut compile = json!({ "expression": wrapped, "sourceURL": "", "persistScript": false });
        if let Some(context) = params.get("contextId") {
            compile["executionContextId"] = context.clone();
        }
        let parsed = cdp.call("Runtime.compileScript", compile, Some(session))?;
        if parsed.get("exceptionDetails").is_none() {
            params["expression"] = json!(wrapped);
        }
    }
    let value = cdp
        .call("Runtime.evaluate", params, Some(session))
        .and_then(|result| settle_eval(cdp, session, &result));
    let _ = cdp.call("Runtime.releaseObjectGroup", json!({ "objectGroup": EVAL_GROUP }), Some(session));
    value
}

fn settle_eval(cdp: &mut Cdp, session: &str, result: &Value) -> Result<EvalValue, String> {
    if let Some(details) = result.get("exceptionDetails") {
        return Err(exception_message(details));
    }
    let remote = result.get("result").cloned().unwrap_or(Value::Null);
    let declaration = match remote.get("type").and_then(Value::as_str) {
        Some("function") => "function() { return this(); }",
        Some("object") => "function() { return this; }",
        _ => return Ok(by_value(&remote)),
    };
    let Some(object) = remote.get("objectId").cloned() else {
        return Ok(by_value(&remote));
    };
    let called = cdp.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": object,
            "functionDeclaration": declaration,
            "returnByValue": true,
            "awaitPromise": true,
            "objectGroup": EVAL_GROUP,
        }),
        Some(session),
    )?;
    if let Some(details) = called.get("exceptionDetails") {
        return Err(exception_message(details));
    }
    Ok(by_value(called.get("result").unwrap_or(&Value::Null)))
}

fn by_value(remote: &Value) -> EvalValue {
    EvalValue {
        value: remote.get("value").cloned().unwrap_or(Value::Null),
        defined: remote.get("type").and_then(Value::as_str) != Some("undefined"),
    }
}

fn exception_message(details: &Value) -> String {
    let description = details
        .pointer("/exception/description")
        .and_then(|v| v.as_str())
        .or_else(|| details.get("text").and_then(|v| v.as_str()))
        .unwrap_or("evaluation failed");
    format!("{}\n", crate::sanitize::browser_message(description))
}

pub fn click_ref(
    cdp: &mut Cdp,
    session: &str,
    rec: &RefRec,
    button: &str,
    modifiers: i64,
) -> Result<(), String> {
    if let (Some(frame_id), selector) = (rec.frame_id.as_deref(), first_selector(&rec.selector)) {
        let expression = format!(
            "(function() {{ var el = document.querySelector({}); if (!el) throw new Error('Element not found'); el.scrollIntoView({{block:'center'}}); el.click(); }})()",
            serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into())
        );
        evaluate_in_frame(cdp, session, frame_id, &expression)?;
        return Ok(());
    }
    if let Some(backend) = rec.backend_node_id {
        click_backend(cdp, session, rec, backend, button, modifiers)?;
        return Ok(());
    }
    if !rec.selector.is_empty() {
        let selector = first_selector(&rec.selector);
        let expression = format!(
            "(function() {{ var el = document.querySelector({}); if (!el) throw new Error('Element not found'); el.scrollIntoView({{block:'center'}}); var r = el.getBoundingClientRect(); return {{x:r.x,y:r.y,width:r.width,height:r.height}}; }})()",
            serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into())
        );
        let value = evaluate(cdp, session, &expression, false)?;
        let point = center(&value.value);
        let gesture = Gesture::Click { button, modifiers };
        return landing::pointer(cdp, &Scope::page(session), &Anchor::Selector(selector), point, gesture, &mut |cdp| dispatch_click(cdp, session, point, button, modifiers));
    }
    Err("element has no backend node\n".to_string())
}

fn click_backend(
    cdp: &mut Cdp,
    session: &str,
    rec: &RefRec,
    backend: u64,
    button: &str,
    modifiers: i64,
) -> Result<(), String> {
    let _ = cdp.call("DOM.enable", json!({}), Some(session));
    let _ = cdp.call("Runtime.enable", json!({}), Some(session));
    let resolved = cdp.call(
        "DOM.resolveNode",
        json!({ "backendNodeId": backend }),
        Some(session),
    )?;
    let object_id = resolved
        .pointer("/object/objectId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("could not resolve backend node {backend}\n"))?
        .to_string();
    let box_result = cdp.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": object_id,
            "functionDeclaration": "function() { this.scrollIntoView({block:'center',inline:'center'}); const r = this.getBoundingClientRect(); return {x:r.x,y:r.y,width:r.width,height:r.height}; }",
            "returnByValue": true,
        }),
        Some(session),
    )?;
    let value = box_result.pointer("/result/value").cloned().unwrap_or(Value::Null);
    let width = value.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let height = value.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
    if width == 0.0 || height == 0.0 {
        cdp.call(
            "Runtime.callFunctionOn",
            json!({
                "objectId": object_id,
                "functionDeclaration": "function() { this.click(); }",
            }),
            Some(session),
        )?;
        return Ok(());
    }
    let point = center(&value);
    let gesture = Gesture::Click { button, modifiers };
    pointer_at(cdp, session, rec, backend, point, gesture, &mut |cdp, input| {
        dispatch_click(cdp, input, point, button, modifiers)
    })
}

fn delivery_anchor<'a>(session: &str, delivery: &crate::delivery::Delivery, backend: u64) -> Anchor<'a> {
    if delivery.session == session && delivery.offset == (0.0, 0.0) {
        Anchor::Backend(backend)
    } else {
        Anchor::Point
    }
}

fn frame_owner_node(node: &Value) -> bool {
    let name = node
        .get("localName")
        .or_else(|| node.get("nodeName"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(name.as_str(), "iframe" | "frame" | "object" | "embed" | "fencedframe" | "portal")
}

fn pointer_at(
    cdp: &mut Cdp,
    session: &str,
    rec: &RefRec,
    backend: u64,
    point: (f64, f64),
    gesture: Gesture<'_>,
    trusted: &mut dyn FnMut(&mut Cdp, &str) -> Result<(), String>,
) -> Result<(), String> {
    let described = cdp.call("DOM.describeNode", json!({ "backendNodeId": backend }), Some(session))?;
    let owner = described.get("node").is_some_and(frame_owner_node);
    if !owner {
        return landing::pointer(cdp, &Scope::page(session), &Anchor::Backend(backend), point, gesture, &mut |cdp| {
            trusted(cdp, session)
        });
    }
    let page = input_session(session, rec);
    let delivery = crate::delivery::at_point(cdp, page, point.0, point.1)?;
    let local = delivery.local(point);
    let scope = delivery.scope();
    let anchor = delivery_anchor(session, &delivery, backend);
    let result = landing::pointer(cdp, &scope, &anchor, local, gesture, &mut |cdp| {
        trusted(cdp, &delivery.input)
    });
    crate::delivery::release(cdp, delivery);
    result
}

fn center(value: &Value) -> (f64, f64) {
    let x = value.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let y = value.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let width = value.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let height = value.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let cx = if width > 0.0 { x + width / 2.0 } else { x };
    let cy = if height > 0.0 { y + height / 2.0 } else { y };
    (cx, cy)
}

fn dispatch_click(
    cdp: &mut Cdp,
    session: &str,
    (cx, cy): (f64, f64),
    button: &str,
    modifiers: i64,
) -> Result<(), String> {
    for kind in ["mousePressed", "mouseReleased"] {
        cdp.call_for(
            "Input.dispatchMouseEvent",
            json!({
                "type": kind,
                "x": cx,
                "y": cy,
                "button": button,
                "clickCount": 1,
                "modifiers": modifiers,
            }),
            Some(session),
            landing::INPUT_WAIT,
        )?;
    }
    Ok(())
}

pub fn fill_ref(cdp: &mut Cdp, session: &str, rec: &RefRec, text: &str) -> Result<(), String> {
    if let Some(frame_id) = rec.frame_id.as_deref() {
        let selector = first_selector(&rec.selector);
        let expression = format!(
            "(function() {{ var el = document.querySelector({}); if (!el) throw new Error('Element not found'); el.focus(); el.value = ''; el.value = {}; el.dispatchEvent(new Event('input', {{bubbles:true}})); el.dispatchEvent(new Event('change', {{bubbles:true}})); }})()",
            serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into()),
            serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into())
        );
        evaluate_in_frame(cdp, session, frame_id, &expression)?;
        return Ok(());
    }
    click_ref(cdp, session, rec, "left", 0)?;
    if let Some(backend) = rec.backend_node_id {
        let _ = cdp.call("DOM.enable", json!({}), Some(session));
        let _ = cdp.call("Runtime.enable", json!({}), Some(session));
        let resolved = cdp.call(
            "DOM.resolveNode",
            json!({ "backendNodeId": backend }),
            Some(session),
        )?;
        if let Some(object_id) = resolved.pointer("/object/objectId").and_then(|v| v.as_str()) {
            let object_id = object_id.to_string();
            let _ = cdp.call(
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object_id,
                    "functionDeclaration": CLEAR_FOCUSABLE,
                    "returnByValue": true,
                }),
                Some(session),
            );
            insert_text(cdp, session, text)?;
            let read = cdp.call(
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object_id,
                    "functionDeclaration": READ_INPUT,
                    "returnByValue": true,
                }),
                Some(session),
            )?;
            let current = read
                .pointer("/result/value")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if current != text {
                cdp.call(
                    "Runtime.callFunctionOn",
                    json!({
                        "objectId": object_id,
                        "functionDeclaration": REACT_FILL,
                        "arguments": [{ "value": text }],
                        "returnByValue": true,
                    }),
                    Some(session),
                )?;
            }
            return Ok(());
        }
    }
    insert_text(cdp, session, text)
}

pub fn insert_text(cdp: &mut Cdp, session: &str, text: &str) -> Result<(), String> {
    cdp.call_for("Input.insertText", json!({ "text": text }), Some(session), landing::INPUT_WAIT)?;
    Ok(())
}

pub fn type_text(cdp: &mut Cdp, session: &str, text: &str) -> Result<(), String> {
    keyed_in(cdp, session, |cdp, scope, input| {
        landing::text(cdp, scope, text, &mut |cdp| insert_text(cdp, input, text))
    })
}

pub fn press_key(cdp: &mut Cdp, session: &str, key: &str) -> Result<(), String> {
    let mac = platform_dependent(&key_info(key, false)?, key) && crate::input::mac(cdp);
    let chord = key_info(key, mac)?;
    let command = keys::editing_command(&chord.code, chord.modifiers, mac);
    let keyed = landing::Keyed { key: &chord.key, code: &chord.code, text: chord.text.as_deref(), modifiers: chord.modifiers, command };
    keyed_in(cdp, session, |cdp, scope, input| {
        landing::key(cdp, scope, &keyed, &mut |cdp| dispatch_key(cdp, input, &chord, command.filter(|_| mac)))
    })
}

fn keyed_in(
    cdp: &mut Cdp,
    session: &str,
    body: impl FnOnce(&mut Cdp, &Scope, &str) -> Result<(), String>,
) -> Result<(), String> {
    let page = Scope::page(session);
    if landing::focus_frame(cdp, &page)? {
        let delivery = crate::delivery::at_focus(cdp, session)?;
        let scope = delivery.scope();
        let result = body(cdp, &scope, &delivery.input);
        crate::delivery::release(cdp, delivery);
        return result;
    }
    body(cdp, &page, session)
}

fn dispatch_key(cdp: &mut Cdp, session: &str, chord: &Chord, command: Option<&str>) -> Result<(), String> {
    let Chord { key: key_name, code, vk, text, modifiers } = chord;
    let mut down = json!({
        "type": "keyDown",
        "key": key_name,
        "code": code,
        "windowsVirtualKeyCode": vk,
        "modifiers": modifiers,
    });
    if let Some(command) = command {
        down["type"] = json!("rawKeyDown");
        down["commands"] = json!([command]);
    } else if let Some(text) = text {
        down["text"] = json!(text);
    }
    cdp.call_for("Input.dispatchKeyEvent", down, Some(session), landing::INPUT_WAIT)?;
    cdp.call_for(
        "Input.dispatchKeyEvent",
        json!({
            "type": "keyUp",
            "key": key_name,
            "code": code,
            "windowsVirtualKeyCode": vk,
            "modifiers": modifiers,
        }),
        Some(session),
        landing::INPUT_WAIT,
    )?;
    Ok(())
}

pub fn screenshot(
    cdp: &mut Cdp,
    session: &str,
    full_page: bool,
    clip: Option<Value>,
) -> Result<Vec<u8>, String> {
    let mut params = json!({ "format": "png" });
    if full_page {
        params["captureBeyondViewport"] = json!(true);
    }
    if let Some(clip) = clip {
        params["clip"] = clip;
    }
    let result = match cdp.call("Page.captureScreenshot", params.clone(), Some(session)) {
        Err(message) if message == CAPTURE_TIMEOUT => stalled_capture(cdp, session, params, message)?,
        other => other?,
    };
    let data = result
        .get("data")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "screenshot returned no data\n".to_string())?;
    base64_decode(data)
}

fn stalled_capture(cdp: &mut Cdp, session: &str, params: Value, timed_out: String) -> Result<Value, String> {
    match crate::input::visible(cdp, session, std::time::Duration::ZERO) {
        Ok(true) => return Err(SCREENSHOT_STALLED.to_string()),
        Err(_) => return Err(timed_out),
        Ok(false) => {}
    }
    let front = cdp.bring_forward(session).map_err(|_| SCREENSHOT_BACKGROUND.to_string())?;
    let shot = cdp.call("Page.captureScreenshot", params, Some(session));
    let restored = cdp.restore_front(front).map_err(|_| SCREENSHOT_FRONT.to_string());
    let shot = shot?;
    restored?;
    Ok(shot)
}

pub fn element_clip(cdp: &mut Cdp, session: &str, rec: &RefRec) -> Result<Value, String> {
    if let Some(backend) = rec.backend_node_id {
        let _ = cdp.call("DOM.enable", json!({}), Some(session));
        let _ = cdp.call("Runtime.enable", json!({}), Some(session));
        let resolved = cdp.call(
            "DOM.resolveNode",
            json!({ "backendNodeId": backend }),
            Some(session),
        )?;
        if let Some(object_id) = resolved.pointer("/object/objectId").and_then(|v| v.as_str()) {
            let box_result = cdp.call(
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object_id,
                    "functionDeclaration": "function() { this.scrollIntoView({block:'center'}); const r = this.getBoundingClientRect(); return {x:r.x+window.scrollX,y:r.y+window.scrollY,width:r.width,height:r.height,scale:1}; }",
                    "returnByValue": true,
                }),
                Some(session),
            )?;
            if let Some(value) = box_result.pointer("/result/value") {
                return Ok(value.clone());
            }
        }
    }
    Err("could not resolve element box\n".to_string())
}

pub fn limit_width(png: &[u8], max_width: u32) -> Result<Vec<u8>, String> {
    let image = image::load_from_memory(png).map_err(|err| format!("png: {err}\n"))?;
    if image.width() <= max_width {
        return Ok(png.to_vec());
    }
    let height = ((image.height() as u64 * max_width as u64) / image.width() as u64).max(1) as u32;
    let scaled = image.resize(max_width, height, image::imageops::FilterType::Triangle);
    let mut bytes = Vec::new();
    scaled
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .map_err(|err| format!("png: {err}\n"))?;
    Ok(bytes)
}

fn first_selector(selector: &str) -> &str {
    selector.split(',').next().unwrap_or(selector).trim()
}

struct Chord {
    key: String,
    code: String,
    vk: i64,
    text: Option<String>,
    modifiers: i64,
}

pub fn check_chord(raw: &str) -> Result<(), String> {
    key_info(raw, false).map(|_| ())
}

fn platform_dependent(chord: &Chord, raw: &str) -> bool {
    raw.split('+').any(|part| part == "ControlOrMeta") || (chord.modifiers & 6 != 0 && matches!(chord.code.as_str(), "KeyA" | "KeyZ"))
}

fn split_chord(raw: &str) -> (Option<&str>, &str) {
    if raw == "+" {
        return (None, raw);
    }
    if let Some(held) = raw.strip_suffix("++") {
        return (Some(held), "+");
    }
    raw.rsplit_once('+').map_or((None, raw), |(held, key)| (Some(held), key))
}

fn key_info(raw: &str, mac: bool) -> Result<Chord, String> {
    let (held, last) = split_chord(raw);
    let mut modifiers = 0i64;
    for part in held.into_iter().flat_map(|held| held.split('+')) {
        modifiers |= match keys::smart(part, mac) {
            "Alt" | "Option" => 1,
            "Control" | "Ctrl" => 2,
            "Meta" | "Command" | "Cmd" => 4,
            "Shift" => 8,
            _ => return Err(format!("Error: Unknown modifier: \"{part}\" in \"{raw}\". Use Alt, Option, Control, Ctrl, Meta, Command, Cmd, Shift or ControlOrMeta.\n")),
        };
    }
    let mut key = keys::smart(last, mac).to_string();
    let (code, vk, text) = match key.as_str() {
        "Enter" => ("Enter".to_string(), 13, Some("\r".to_string())),
        "Tab" => ("Tab".to_string(), 9, Some("\t".to_string())),
        "Escape" | "Esc" => ("Escape".to_string(), 27, None),
        "Backspace" => ("Backspace".to_string(), 8, None),
        "Delete" => ("Delete".to_string(), 46, None),
        "ArrowLeft" => ("ArrowLeft".to_string(), 37, None),
        "ArrowUp" => ("ArrowUp".to_string(), 38, None),
        "ArrowRight" => ("ArrowRight".to_string(), 39, None),
        "ArrowDown" => ("ArrowDown".to_string(), 40, None),
        "Home" => ("Home".to_string(), 36, None),
        "End" => ("End".to_string(), 35, None),
        "PageUp" => ("PageUp".to_string(), 33, None),
        "PageDown" => ("PageDown".to_string(), 34, None),
        " " | "Space" => ("Space".to_string(), 32, Some(" ".to_string())),
        other if other.chars().count() == 1 => {
            let ch = other.chars().next().unwrap();
            let code = if ch.is_ascii_alphabetic() {
                format!("Key{}", ch.to_ascii_uppercase())
            } else if ch.is_ascii_digit() {
                format!("Digit{ch}")
            } else {
                other.to_string()
            };
            let vk = if ch.is_ascii() {
                ch.to_ascii_uppercase() as i64
            } else {
                0
            };
            (code, vk, Some(other.to_string()))
        }
        other => (other.to_string(), 0, None),
    };
    if key == "Esc" {
        key = "Escape".to_string();
    }
    if key == "Space" {
        key = " ".to_string();
    }
    Ok(Chord { key, code, vk, text, modifiers })
}

const CLEAR_FOCUSABLE: &str = "function() { const emit = () => this.dispatchEvent(new Event('input', { bubbles: true })); if (this.isContentEditable) { this.textContent = ''; return true; } if ('value' in this) { this.value = ''; emit(); return true; } return false; }";
const READ_INPUT: &str = "function() { if (this.isContentEditable) return this.textContent || ''; if ('value' in this) return this.value; return ''; }";
const REACT_FILL: &str = "function(value) { const proto = this instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype; const desc = Object.getOwnPropertyDescriptor(proto, 'value'); if (desc && desc.set) desc.set.call(this, value); else this.value = value; this.dispatchEvent(new Event('input', { bubbles: true })); this.dispatchEvent(new Event('change', { bubbles: true })); }";

const BACK: HistoryStep = HistoryStep {
    script: "history.back()",
    moved: "Navigated back\n",
    stayed: "Did not go back: the page asked whether to leave it, and the answer was to stay\n",
    asking: "Did not go back yet: the page is asking whether to leave it, and nobody has answered\n",
    unchanged: "Did not go back: the address did not change\n",
    waited: "No change to the address within 15 seconds; the page may still be loading. Check the address before going back again\n",
    same_address: "Moved to the previous history entry, which has the same address\n",
};
const FORWARD: HistoryStep = HistoryStep {
    script: "history.forward()",
    moved: "Navigated forward\n",
    stayed: "Did not go forward: the page asked whether to leave it, and the answer was to stay\n",
    asking: "Did not go forward yet: the page is asking whether to leave it, and nobody has answered\n",
    unchanged: "Did not go forward: the address did not change\n",
    waited: "No change to the address within 15 seconds; the page may still be loading. Check the address before going forward again\n",
    same_address: "Moved to the next history entry, which has the same address\n",
};
const HISTORY_WAIT: std::time::Duration = std::time::Duration::from_secs(15);
const HISTORY_POLL: std::time::Duration = std::time::Duration::from_millis(250);
const HISTORY_READ: std::time::Duration = std::time::Duration::from_secs(2);
const DIALOG_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
const CAPTURE_TIMEOUT: &str = "Page.captureScreenshot timed out\n";
const SCREENSHOT_BACKGROUND: &str = "Error: the background tab did not draw a screenshot in place, and screenshot brings it to the front only when the tab that was in front can be switched back to. Run \"playwright-cli tab-select <index> --foreground\" first.\n";
const SCREENSHOT_FRONT: &str = "Error: the screenshot was taken, but the tab that was in front could not be brought back to the front.\n";
const SCREENSHOT_STALLED: &str = "Error: the tab did not draw a screenshot within 30 s, and screenshot does not switch to a tab that reads as visible. Run \"playwright-cli tab-select <index> --foreground\", then run screenshot again.\n";

pub fn handle_dialog(
    cdp: &mut Cdp,
    session: &str,
    accept: bool,
    prompt: Option<&str>,
) -> Result<String, String> {
    cdp.wait_dialog(session, DIALOG_WAIT)?;
    let mut params = json!({ "accept": accept });
    if let Some(text) = prompt {
        params["promptText"] = json!(text);
    }
    cdp.call_for("Page.handleJavaScriptDialog", params, Some(session), DIALOG_WAIT)?;
    Ok(if accept { "Accepted the dialog\n" } else { "Dismissed the dialog\n" }.to_string())
}

pub fn format_eval(result: &EvalValue) -> String {
    if !result.defined {
        return "undefined".to_string();
    }
    match &result.value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_else(|_| "null".into()),
    }
}

pub fn dblclick_ref(
    cdp: &mut Cdp,
    session: &str,
    rec: &RefRec,
    button: &str,
    modifiers: i64,
) -> Result<(), String> {
    if let (Some(frame_id), selector) = (rec.frame_id.as_deref(), first_selector(&rec.selector)) {
        let expression = format!(
            "(function() {{ var el = document.querySelector({}); if (!el) throw new Error('Element not found'); el.scrollIntoView({{block:'center'}}); el.dispatchEvent(new MouseEvent('dblclick', {{ bubbles: true }})); }})()",
            serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into())
        );
        evaluate_in_frame(cdp, session, frame_id, &expression)?;
        return Ok(());
    }
    if let Some(backend) = rec.backend_node_id {
        dblclick_backend(cdp, session, rec, backend, button, modifiers)?;
        return Ok(());
    }
    Err("element has no backend node\n".to_string())
}

fn dblclick_backend(
    cdp: &mut Cdp,
    session: &str,
    rec: &RefRec,
    backend: u64,
    button: &str,
    modifiers: i64,
) -> Result<(), String> {
    let _ = cdp.call("DOM.enable", json!({}), Some(session));
    let _ = cdp.call("Runtime.enable", json!({}), Some(session));
    let resolved = cdp.call(
        "DOM.resolveNode",
        json!({ "backendNodeId": backend }),
        Some(session),
    )?;
    let object_id = resolved
        .pointer("/object/objectId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("could not resolve backend node {backend}\n"))?
        .to_string();
    let box_result = cdp.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": object_id,
            "functionDeclaration": "function() { this.scrollIntoView({block:'center',inline:'center'}); const r = this.getBoundingClientRect(); return {x:r.x,y:r.y,width:r.width,height:r.height}; }",
            "returnByValue": true,
        }),
        Some(session),
    )?;
    let value = box_result.pointer("/result/value").cloned().unwrap_or(Value::Null);
    let point = center(&value);
    let gesture = Gesture::Double { button, modifiers };
    pointer_at(cdp, session, rec, backend, point, gesture, &mut |cdp, input| {
        for (kind, count) in [("mousePressed", 1), ("mouseReleased", 1), ("mousePressed", 2), ("mouseReleased", 2)] {
            cdp.call_for(
                "Input.dispatchMouseEvent",
                json!({
                    "type": kind,
                    "x": point.0,
                    "y": point.1,
                    "button": button,
                    "clickCount": count,
                    "modifiers": modifiers,
                }),
                Some(input),
                landing::INPUT_WAIT,
            )?;
        }
        Ok(())
    })
}

pub fn hover_ref(
    cdp: &mut Cdp,
    session: &str,
    rec: &RefRec,
) -> Result<(), String> {
    if let Some(frame_id) = rec.frame_id.as_deref() {
        let selector = first_selector(&rec.selector);
        let frame_offset = match rec.target.as_deref() {
            Some(_) => ref_frame_offset(cdp, session, rec, frame_id)?,
            None => frame_element_offset(cdp, session, frame_id)?,
        };
        let expression = format!(
            "(function() {{ var el = document.querySelector({}); if (!el) throw new Error('Element not found'); el.scrollIntoView({{block:'center'}}); var r = el.getBoundingClientRect(); return {{x:r.x+r.width/2,y:r.y+r.height/2}}; }})()",
            serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into())
        );
        let pos = evaluate_in_frame(cdp, session, frame_id, &expression)?;
        let fx = pos.value.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let fy = pos.value.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let cx = frame_offset.0 + fx;
        let cy = frame_offset.1 + fy;
        let input = input_session(session, rec);
        let scope = Scope { session, frame: Some(frame_id), input };
        return landing::pointer(cdp, &scope, &Anchor::Selector(selector), (fx, fy), Gesture::Hover, &mut |cdp| {
            move_mouse(cdp, input, (cx, cy))
        });
    }
    if let Some(backend) = rec.backend_node_id {
        hover_backend(cdp, session, backend)?;
        return Ok(());
    }
    Err("element has no backend node\n".to_string())
}

fn hover_backend(
    cdp: &mut Cdp,
    session: &str,
    backend: u64,
) -> Result<(), String> {
    let _ = cdp.call("DOM.enable", json!({}), Some(session));
    let _ = cdp.call("Runtime.enable", json!({}), Some(session));
    let resolved = cdp.call(
        "DOM.resolveNode",
        json!({ "backendNodeId": backend }),
        Some(session),
    )?;
    let object_id = resolved
        .pointer("/object/objectId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("could not resolve backend node {backend}\n"))?
        .to_string();
    let box_result = cdp.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": object_id,
            "functionDeclaration": "function() { this.scrollIntoView({block:'center',inline:'center'}); const r = this.getBoundingClientRect(); return {x:r.x,y:r.y,width:r.width,height:r.height}; }",
            "returnByValue": true,
        }),
        Some(session),
    )?;
    let value = box_result.pointer("/result/value").cloned().unwrap_or(Value::Null);
    let point = center(&value);
    landing::pointer(cdp, &Scope::page(session), &Anchor::Backend(backend), point, Gesture::Hover, &mut |cdp| move_mouse(cdp, session, point))
}

fn move_mouse(cdp: &mut Cdp, session: &str, (x, y): (f64, f64)) -> Result<(), String> {
    cdp.call_for("Input.dispatchMouseEvent", json!({ "type": "mouseMoved", "x": x, "y": y }), Some(session), landing::INPUT_WAIT)?;
    Ok(())
}

pub fn select_ref(
    cdp: &mut Cdp,
    session: &str,
    rec: &RefRec,
    value: &str,
) -> Result<(), String> {
    if let (Some(frame_id), selector) = (rec.frame_id.as_deref(), first_selector(&rec.selector)) {
        let expression = format!(
            "(function() {{ var el = document.querySelector({}); if (!el) throw new Error('Element not found'); el.value = {}; el.dispatchEvent(new Event('input', {{ bubbles: true }})); el.dispatchEvent(new Event('change', {{ bubbles: true }})); }})()",
            serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into()),
            serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into())
        );
        evaluate_in_frame(cdp, session, frame_id, &expression)?;
        return Ok(());
    }
    if let Some(backend) = rec.backend_node_id {
        select_backend(cdp, session, backend, value)?;
        return Ok(());
    }
    Err("element has no backend node\n".to_string())
}

fn select_backend(
    cdp: &mut Cdp,
    session: &str,
    backend: u64,
    value: &str,
) -> Result<(), String> {
    let _ = cdp.call("DOM.enable", json!({}), Some(session));
    let _ = cdp.call("Runtime.enable", json!({}), Some(session));
    let resolved = cdp.call(
        "DOM.resolveNode",
        json!({ "backendNodeId": backend }),
        Some(session),
    )?;
    let object_id = resolved
        .pointer("/object/objectId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("could not resolve backend node {backend}\n"))?
        .to_string();
    cdp.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": object_id,
            "functionDeclaration": "function(v) { this.value = v; this.dispatchEvent(new Event('input', { bubbles: true })); this.dispatchEvent(new Event('change', { bubbles: true })); }",
            "arguments": [{ "value": value }],
            "returnByValue": true,
        }),
        Some(session),
    )?;
    Ok(())
}

pub fn check_ref(
    cdp: &mut Cdp,
    session: &str,
    rec: &RefRec,
    checked: bool,
) -> Result<bool, String> {
    if let Some(frame_id) = rec.frame_id.as_deref() {
        let selector = first_selector(&rec.selector);
        let pre_expr = format!(
            "(function() {{ var el = document.querySelector({}); if (!el) throw new Error('Element not found'); return JSON.stringify({{ checked: el.checked, disabled: el.disabled || false }}); }})()",
            serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into())
        );
        let pre = evaluate_in_frame(cdp, session, frame_id, &pre_expr)?;
        let pre_text = match &pre.value {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let pre_parsed: Value = serde_json::from_str(&pre_text).unwrap_or(Value::Null);
        if pre_parsed.get("disabled").and_then(|v| v.as_bool()) == Some(true) {
            return Err("element is disabled\n".to_string());
        }
        if pre_parsed.get("checked").and_then(|v| v.as_bool()) == Some(checked) {
            return Ok(false);
        }
        let click_expr = format!(
            "(function() {{ var el = document.querySelector({}); if (!el) throw new Error('Element not found'); el.scrollIntoView({{block:'center'}}); el.click(); }})()",
            serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into())
        );
        evaluate_in_frame(cdp, session, frame_id, &click_expr)?;
        let post_expr = format!(
            "(function() {{ var el = document.querySelector({}); return el ? el.checked : null; }})()",
            serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into())
        );
        toggled(cdp, checked, &mut |cdp| Ok(evaluate_in_frame(cdp, session, frame_id, &post_expr)?.value.as_bool()))?;
        return Ok(true);
    }
    if let Some(backend) = rec.backend_node_id {
        return check_backend(cdp, session, backend, checked);
    }
    Err("element has no backend node\n".to_string())
}

fn check_backend(
    cdp: &mut Cdp,
    session: &str,
    backend: u64,
    checked: bool,
) -> Result<bool, String> {
    let _ = cdp.call("DOM.enable", json!({}), Some(session));
    let _ = cdp.call("Runtime.enable", json!({}), Some(session));
    let resolved = cdp.call(
        "DOM.resolveNode",
        json!({ "backendNodeId": backend }),
        Some(session),
    )?;
    let object_id = resolved
        .pointer("/object/objectId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("could not resolve backend node {backend}\n"))?
        .to_string();
    let pre = cdp.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": object_id,
            "functionDeclaration": "function() { return JSON.stringify({ checked: this.checked, disabled: this.disabled || false }); }",
            "returnByValue": true,
        }),
        Some(session),
    )?;
    let pre_text = pre.pointer("/result/value").and_then(|v| v.as_str()).unwrap_or("{}").to_string();
    let pre_parsed: Value = serde_json::from_str(&pre_text).unwrap_or(Value::Null);
    if pre_parsed.get("disabled").and_then(|v| v.as_bool()) == Some(true) {
        return Err("element is disabled\n".to_string());
    }
    if pre_parsed.get("checked").and_then(|v| v.as_bool()) == Some(checked) {
        return Ok(false);
    }
    let box_result = cdp.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": object_id,
            "functionDeclaration": "function() { this.scrollIntoView({block:'center',inline:'center'}); const r = this.getBoundingClientRect(); return {x:r.x+r.width/2,y:r.y+r.height/2}; }",
            "returnByValue": true,
        }),
        Some(session),
    )?;
    let value = box_result.pointer("/result/value").cloned().unwrap_or(Value::Null);
    let point = (
        value.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0),
        value.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0),
    );
    landing::pointer(cdp, &Scope::page(session), &Anchor::Backend(backend), point, TOGGLE, &mut |cdp| dispatch_click(cdp, session, point, "left", 0))?;
    toggled(cdp, checked, &mut |cdp| {
        let post = cdp.call(
            "Runtime.callFunctionOn",
            json!({
                "objectId": object_id,
                "functionDeclaration": "function() { return this.checked; }",
                "returnByValue": true,
            }),
            Some(session),
        )?;
        Ok(post.pointer("/result/value").and_then(|v| v.as_bool()))
    })?;
    Ok(true)
}

const TOGGLE: Gesture<'static> = Gesture::Click { button: "left", modifiers: 0 };
const TOGGLE_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

fn toggled(cdp: &mut Cdp, checked: bool, read: &mut dyn FnMut(&mut Cdp) -> Result<Option<bool>, String>) -> Result<(), String> {
    let deadline = std::time::Instant::now() + TOGGLE_WAIT;
    loop {
        if read(cdp)? == Some(checked) {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!("check: element state did not change to {}\n", checked));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

pub fn drag_refs(
    cdp: &mut Cdp,
    session: &str,
    (start_session, start_rec): (&str, &RefRec),
    (end_session, end_rec): (&str, &RefRec),
) -> Result<(), String> {
    let start = element_center(cdp, start_session, start_rec)?;
    let end = element_center(cdp, end_session, end_rec)?;
    let step = |kind, point, buttons| landing::Step { kind, point, buttons, button: 0 };
    let motion = landing::Motion {
        steps: vec![step("move", start, 0), step("down", start, 1), step("move", end, 1), step("up", end, 0)],
        from: None,
        press: None,
        modifiers: 0,
    };
    let in_place = [start_rec, end_rec].iter().all(|rec| rec.frame_id.is_none() && rec.target.is_none());
    let scope = Scope { session: start_session, frame: start_rec.frame_id.as_deref(), input: session };
    landing::mouse(cdp, &scope, "drag", &motion, in_place, &mut |cdp| {
        for (kind, (x, y), button, buttons) in [("mouseMoved", start, "none", 0), ("mousePressed", start, "left", 1), ("mouseMoved", end, "left", 1), ("mouseReleased", end, "left", 0)] {
            let mut params = json!({ "type": kind, "x": x, "y": y, "button": button, "buttons": buttons });
            if kind != "mouseMoved" {
                params["clickCount"] = json!(1);
            }
            cdp.call_for("Input.dispatchMouseEvent", params, Some(session), landing::INPUT_WAIT)?;
        }
        Ok(())
    })?;
    Ok(())
}

fn element_center(cdp: &mut Cdp, session: &str, rec: &RefRec) -> Result<(f64, f64), String> {
    let backend = rec
        .backend_node_id
        .ok_or_else(|| "element has no backend node\n".to_string())?;
    let _ = cdp.call("DOM.enable", json!({}), Some(session));
    let _ = cdp.call("Runtime.enable", json!({}), Some(session));
    let resolved = cdp.call(
        "DOM.resolveNode",
        json!({ "backendNodeId": backend }),
        Some(session),
    )?;
    let object_id = resolved
        .pointer("/object/objectId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("could not resolve backend node {backend}\n"))?
        .to_string();
    let box_result = cdp.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": object_id,
            "functionDeclaration": "function() { this.scrollIntoView({block:'center',inline:'center'}); const r = this.getBoundingClientRect(); return {x:r.x+r.width/2,y:r.y+r.height/2}; }",
            "returnByValue": true,
        }),
        Some(session),
    )?;
    let value = box_result.pointer("/result/value").cloned().unwrap_or(Value::Null);
    let x = value.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let y = value.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let (ox, oy) = remote_offset(cdp, session, rec)?;
    Ok((x + ox, y + oy))
}

pub(crate) fn frame_offset(cdp: &mut Cdp, session: &str, frame_id: &str) -> Result<(f64, f64), String> {
    frame_element_offset(cdp, session, frame_id)
}

fn frame_element_offset(cdp: &mut Cdp, session: &str, frame_id: &str) -> Result<(f64, f64), String> {
    let result = cdp.call(
        "DOM.getFrameOwner",
        json!({ "frameId": frame_id }),
        Some(session),
    )?;
    let backend = result
        .get("backendNodeId")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| "could not find frame owner element\n".to_string())?;
    owner_offset(cdp, session, backend)
}

fn ref_frame_offset(cdp: &mut Cdp, session: &str, rec: &RefRec, frame_id: &str) -> Result<(f64, f64), String> {
    if rec.target.is_none() {
        return frame_element_offset(cdp, session, frame_id);
    }
    remote_offset(cdp, session, rec)
}

fn remote_offset(cdp: &mut Cdp, session: &str, rec: &RefRec) -> Result<(f64, f64), String> {
    let (Some(target), Some(page)) = (rec.target.as_deref(), rec.page.as_deref()) else {
        return Ok((0.0, 0.0));
    };
    let owner = rec
        .owner
        .ok_or_else(|| "could not find frame owner element\n".to_string())?;
    let (x, y) = owner_offset(cdp, page, owner)?;
    match rec.frame_id.as_deref().filter(|frame| *frame != target) {
        Some(frame) => {
            let (fx, fy) = frame_element_offset(cdp, session, frame)?;
            Ok((x + fx, y + fy))
        }
        None => Ok((x, y)),
    }
}

fn input_session<'a>(session: &'a str, rec: &'a RefRec) -> &'a str {
    rec.page.as_deref().unwrap_or(session)
}

pub(crate) fn owner_point(cdp: &mut Cdp, session: &str, backend: u64) -> Result<(f64, f64), String> {
    owner_offset(cdp, session, backend)
}

fn owner_offset(cdp: &mut Cdp, session: &str, backend: u64) -> Result<(f64, f64), String> {
    let _ = cdp.call("Runtime.enable", json!({}), Some(session));
    let resolved = cdp.call(
        "DOM.resolveNode",
        json!({ "backendNodeId": backend }),
        Some(session),
    )?;
    let object_id = resolved
        .pointer("/object/objectId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "could not resolve frame owner\n".to_string())?
        .to_string();
    let box_result = cdp.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": object_id,
            "functionDeclaration": "function() { var x = 0, y = 0, el = this; while (el) { var r = el.getBoundingClientRect(); var s = el.ownerDocument.defaultView.getComputedStyle(el); x += r.x + (parseFloat(s.borderLeftWidth)||0) + (parseFloat(s.paddingLeft)||0); y += r.y + (parseFloat(s.borderTopWidth)||0) + (parseFloat(s.paddingTop)||0); el = el.ownerDocument.defaultView.frameElement; } return {x:x,y:y}; }",
            "returnByValue": true,
        }),
        Some(session),
    )?;
    let value = box_result.pointer("/result/value").cloned().unwrap_or(Value::Null);
    let x = value.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let y = value.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
    Ok((x, y))
}

#[cfg(any(target_arch = "wasm32", test))]
const MAX_UPLOAD_BYTES: usize = 25 * 1024 * 1024;

#[cfg(any(target_arch = "wasm32", test))]
#[derive(Debug)]
struct UploadEntry {
    name: String,
    mime: String,
    base64: String,
}

#[cfg(any(target_arch = "wasm32", test))]
fn upload_entry(path_str: &str, data: &[u8]) -> Result<UploadEntry, String> {
    if data.len() > MAX_UPLOAD_BYTES {
        return Err(format!(
            "upload: {path_str} is {} bytes, exceeding the 25 MiB limit\n",
            data.len()
        ));
    }
    let name = std::path::Path::new(path_str)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(path_str)
        .to_string();
    let mime = mime_from_name(&name);
    Ok(UploadEntry {
        name,
        mime,
        base64: base64_encode(data),
    })
}

#[cfg(any(target_arch = "wasm32", test))]
fn upload_call_args(entries: &[UploadEntry]) -> (String, Vec<Value>) {
    let file_array_js = entries
        .iter()
        .enumerate()
        .map(|(i, _)| format!("files[{i}]"))
        .collect::<Vec<_>>()
        .join(", ");
    let func = format!(
        "function(...args) {{ \
            const dt = new DataTransfer(); \
            const files = []; \
            for (let i = 0; i < args.length; i += 3) {{ \
                const bytes = Uint8Array.from(atob(args[i+2]), c => c.charCodeAt(0)); \
                files.push(new File([bytes], args[i], {{ type: args[i+1] }})); \
            }} \
            for (const f of [{file_array_js}]) dt.items.add(f); \
            this.files = dt.files; \
            this.dispatchEvent(new Event('input', {{ bubbles: true }})); \
            this.dispatchEvent(new Event('change', {{ bubbles: true }})); \
        }}"
    );
    let mut arguments: Vec<Value> = Vec::new();
    for entry in entries {
        arguments.push(json!({ "value": entry.name }));
        arguments.push(json!({ "value": entry.mime }));
        arguments.push(json!({ "value": entry.base64 }));
    }
    (func, arguments)
}

#[cfg(target_arch = "wasm32")]
pub fn upload_files(
    cdp: &mut Cdp,
    session: &str,
    rec: &RefRec,
    files: &[String],
) -> Result<(), String> {
    let backend = rec
        .backend_node_id
        .ok_or_else(|| "element has no backend node\n".to_string())?;
    let mut entries: Vec<UploadEntry> = Vec::new();
    for path_str in files {
        let data = std::fs::read(path_str)
            .map_err(|err| format!("upload: cannot read {path_str}: {err}\n"))?;
        entries.push(upload_entry(path_str, &data)?);
    }
    let _ = cdp.call("DOM.enable", json!({}), Some(session));
    let _ = cdp.call("Runtime.enable", json!({}), Some(session));
    let frame_id = rec
        .frame_id
        .clone()
        .or_else(|| {
            cdp.call("Page.getFrameTree", json!({}), Some(session))
                .ok()
                .and_then(|r| {
                    r.pointer("/frameTree/frame/id")
                        .and_then(|v| v.as_str())
                        .map(String::from)
                })
        })
        .ok_or_else(|| "upload: could not determine frame id\n".to_string())?;
    let world = cdp.call(
        "Page.createIsolatedWorld",
        json!({ "frameId": frame_id, "grantUniveralAccess": true }),
        Some(session),
    )?;
    let context_id = world
        .get("executionContextId")
        .ok_or_else(|| "upload: isolated world returned no context\n".to_string())?;
    let resolved = cdp.call(
        "DOM.resolveNode",
        json!({ "backendNodeId": backend, "executionContextId": context_id }),
        Some(session),
    )?;
    let object_id = resolved
        .pointer("/object/objectId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("could not resolve backend node {backend}\n"))?
        .to_string();
    let (func, arguments) = upload_call_args(&entries);
    let result = cdp.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": object_id,
            "functionDeclaration": func,
            "arguments": arguments,
            "returnByValue": true,
        }),
        Some(session),
    )?;
    if let Some(details) = result.get("exceptionDetails") {
        return Err(format!("upload: JS error: {}\n", exception_message(details)));
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn upload_file_paths(files: &[String], mut absolute: impl FnMut(&str) -> std::io::Result<std::path::PathBuf>) -> Result<Vec<String>, String> {
    files.iter().map(|file| {
        absolute(file).map_err(|err| format!("upload: cannot resolve file path: {err}\n"))?
            .into_os_string().into_string().map_err(|_| "upload: file path is not UTF-8\n".to_string())
    }).collect()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn upload_files(
    cdp: &mut Cdp,
    session: &str,
    rec: &RefRec,
    files: &[String],
) -> Result<(), String> {
    let backend = rec
        .backend_node_id
        .ok_or_else(|| "element has no backend node\n".to_string())?;
    let files = upload_file_paths(files, |file| std::path::absolute(file))?;
    cdp.call(
        "DOM.setFileInputFiles",
        json!({
            "files": files,
            "backendNodeId": backend,
        }),
        Some(session),
    )?;
    Ok(())
}

pub fn validate_upload_path(path: &str) -> Result<(), String> {
    let p = std::path::Path::new(path);
    if !p.exists() {
        return Err(format!("upload: file not found: {path}\n"));
    }
    if p.is_dir() {
        return Err(format!("upload: path is a directory: {path}\n"));
    }
    match std::fs::File::open(p) {
        Ok(_) => Ok(()),
        Err(err) => Err(format!("upload: cannot read {path}: {err}\n")),
    }
}

pub(crate) fn mime_from_name(name: &str) -> String {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "application/javascript",
        "json" => "application/json",
        "xml" => "application/xml",
        "txt" => "text/plain",
        "csv" => "text/csv",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
    .to_string()
}

pub fn print_to_pdf(cdp: &mut Cdp, session: &str) -> Result<Vec<u8>, String> {
    let result = cdp.call("Page.printToPDF", json!({}), Some(session))?;
    let data = result
        .get("data")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "pdf returned no data\n".to_string())?;
    base64_decode(data)
}

pub fn lookup_ref<'a>(
    refs: &'a BTreeMap<String, RefRec>,
    id: &str,
) -> Result<&'a RefRec, String> {
    refs.get(id).ok_or_else(|| {
        let available = refs.keys().take(10).cloned().collect::<Vec<_>>().join(", ");
        format!("Unknown ref \"{id}\". Available: {available}\n")
    })
}

#[cfg(test)]
mod tests {
    use super::{check_chord, key_info, platform_dependent, await_child_commits, cdp_error_response, committed_frame_url, frame_display_url, frame_tree, is_internal, mime_from_name, navigation_commits, upload_call_args, upload_entry, validate_upload_path, MAX_UPLOAD_BYTES};
    use crate::cdp::{Cdp, Transport};
    use crate::snapshot::FrameRec;
    use serde_json::{json, Value};
    use std::collections::VecDeque;
    use std::time::{Duration, Instant};
    #[cfg(not(target_arch = "wasm32"))]
    use super::upload_file_paths;

    #[test]
    fn a_browser_ui_title_hides_only_targets_without_a_web_url() {
        for url in ["chrome://omnibox-popup.top-chrome/", "", "about:blank", "chrome-untrusted://omnibox/", "devtools://devtools/", "not a url"] {
            assert!(is_internal(url, "Omnibox Popup"), "{url}");
        }
        for url in ["https://example.test/top", "http://example.test/", " https://example.test/a "] {
            assert!(!is_internal(url, "Omnibox Popup"), "{url}");
            assert!(!is_internal(url, " Omnibox Popup "), "{url}");
        }
        assert!(is_internal("", "Tab Search Popup"));
        assert!(!is_internal("https://example.test/", "Tab Search Popup"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_upload_paths_are_absolute_without_changing_user_file_names() {
        let absolute = std::env::temp_dir().join("absolute-upload.txt");
        let files = vec!["attachment.txt".to_string(), "nested/file.txt".to_string(), absolute.to_str().unwrap().to_string()];
        let paths = upload_file_paths(&files, |file| std::path::absolute(file)).unwrap();
        assert!(paths.iter().all(|path| std::path::Path::new(path).is_absolute()));
        assert!(paths[0].ends_with("attachment.txt"));
        assert!(paths[1].ends_with(&format!("nested{}file.txt", std::path::MAIN_SEPARATOR)));
        assert_eq!(paths[2], absolute.to_str().unwrap());
        assert!(upload_file_paths(&[], |file| std::path::absolute(file)).unwrap().is_empty());
        let failure = upload_file_paths(&files, |_| Err(std::io::Error::other("controlled resolution failure"))).unwrap_err();
        assert_eq!(failure, "upload: cannot resolve file path: controlled resolution failure\n");
    }

    #[cfg(all(not(target_arch = "wasm32"), unix))]
    #[test]
    fn native_upload_rejects_paths_that_cdp_cannot_represent() {
        use std::os::unix::ffi::OsStringExt;
        let failure = upload_file_paths(&["attachment.txt".to_string()], |_| Ok(std::path::PathBuf::from(std::ffi::OsString::from_vec(vec![b'/', 255])))).unwrap_err();
        assert_eq!(failure, "upload: file path is not UTF-8\n");
    }

    struct Scripted {
        incoming: VecDeque<String>,
        sent: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    }

    impl Transport for Scripted {
        fn send_text(&mut self, text: &str) -> Result<(), String> {
            self.sent.borrow_mut().push(text.to_string());
            Ok(())
        }

        fn recv_text(&mut self, _deadline: Instant) -> Result<Option<String>, String> {
            Ok(self.incoming.pop_front())
        }
    }

    fn scripted(messages: Vec<Value>) -> (Cdp, std::rc::Rc<std::cell::RefCell<Vec<String>>>) {
        let sent = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let transport = Scripted {
            incoming: messages.into_iter().map(|m| m.to_string()).collect(),
            sent: sent.clone(),
        };
        (crate::document_client::client(Box::new(transport), "S"), sent)
    }

    fn navigated(session: &str, frame: &str, url: &str) -> Value {
        json!({ "method": "Page.frameNavigated", "sessionId": session, "params": { "frame": { "id": frame, "url": url } } })
    }

    fn tree(child_url: &str) -> Value {
        json!({ "frameTree": { "frame": { "id": "M", "url": "http://a/page" }, "childFrames": [ { "frame": { "id": "C", "parentId": "M", "url": child_url } } ] } })
    }

    #[test]
    fn a_tab_listing_without_a_target_array_is_unavailable_rather_than_empty() {
        for (result, listed) in [
            (json!({}), None),
            (json!({ "targetInfos": null }), None),
            (json!({ "targetInfos": { "targetId": "T", "type": "page" } }), None),
            (json!([{ "targetId": "T", "type": "page" }]), None),
            (json!({ "targetInfos": [null] }), None),
            (json!({ "targetInfos": [{ "targetId": "T", "type": "page", "url": "https://example.test/" }, null] }), None),
            (json!({ "targetInfos": [{ "targetId": "T", "type": "page", "url": "https://example.test/" }, { "targetId": "U", "url": "https://example.test/" }] }), None),
            (json!({ "targetInfos": [] }), Some(0)),
            (json!({ "targetInfos": [{ "targetId": "T", "type": "page", "url": "https://example.test/" }] }), Some(1)),
        ] {
            let (mut cdp, _) = scripted(vec![json!({ "id": 1, "result": result })]);
            assert_eq!(super::listed_pages(&mut cdp).unwrap().map(|pages| pages.len()), listed, "{result}");
            let (mut cdp, _) = scripted(vec![json!({ "id": 1, "result": result })]);
            assert_eq!(super::list_pages(&mut cdp).unwrap().len(), listed.unwrap_or(0), "{result}");
        }
    }

    #[test]
    fn frame_tree_enables_page_before_reading_a_committed_tree() {
        let (mut cdp, sent) = scripted(vec![
            json!({ "id": 1, "result": {} }),
            json!({ "id": 2, "result": tree("http://a/child.html") }),
        ]);
        let frames = frame_tree(&mut cdp, "S").unwrap();
        assert_eq!(frames[1].url, "http://a/child.html");
        let methods: Vec<String> = sent
            .borrow()
            .iter()
            .map(|text| serde_json::from_str::<Value>(text).unwrap()["method"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(methods, ["Page.enable", "Page.getFrameTree"]);
    }

    #[test]
    fn frame_tree_waits_for_an_uncommitted_child_to_navigate() {
        let (mut cdp, _) = scripted(vec![
            json!({ "id": 1, "result": {} }),
            json!({ "id": 2, "result": tree("") }),
            navigated("OTHER", "C", "http://a/wrong"),
            navigated("S", "M", "http://a/main"),
            navigated("S", "C", "http://a/child.html"),
        ]);
        let frames = frame_tree(&mut cdp, "S").unwrap();
        assert_eq!(frames[1].url, "http://a/child.html");
    }

    #[test]
    fn frame_tree_refuses_a_tree_racing_with_a_commit() {
        let (mut cdp, _) = scripted(vec![
            json!({ "id": 1, "result": {} }),
            navigated("S", "C", "http://a/child.html"),
            json!({ "id": 2, "result": tree("") }),
        ]);
        assert!(frame_tree(&mut cdp, "S").unwrap_err().starts_with("slicc: refused:"));
    }

    #[test]
    fn a_child_that_never_commits_stays_pending() {
        let (mut cdp, _) = scripted(vec![]);
        let mut frames = vec![
            FrameRec { frame_id: "M".into(), parent_frame_id: None, url: String::new(), target: None },
            FrameRec { frame_id: "C".into(), parent_frame_id: Some("M".into()), url: String::new(), target: None },
        ];
        let started = Instant::now();
        await_child_commits(&mut cdp, "S", 0, &mut frames, Duration::from_millis(50)).unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(frames[1].url, "");
        assert_eq!(frame_display_url(&frames[1].url), "(navigating)");
    }

    #[test]
    fn frame_tree_surfaces_a_failed_tree_read() {
        let (mut cdp, _) = scripted(vec![
            json!({ "id": 1, "result": {} }),
            json!({ "id": 2, "error": { "message": "No frame" } }),
        ]);
        assert!(frame_tree(&mut cdp, "S").is_err());
    }

    #[test]
    fn only_a_matching_committed_navigation_counts() {
        assert_eq!(committed_frame_url(&navigated("S", "C", "http://a/x"), "S", "C").as_deref(), Some("http://a/x"));
        assert_eq!(committed_frame_url(&navigated("S", "C", ""), "S", "C"), None);
        assert_eq!(committed_frame_url(&navigated("S", "D", "http://a/x"), "S", "C"), None);
        assert_eq!(committed_frame_url(&navigated("T", "C", "http://a/x"), "S", "C"), None);
        assert_eq!(committed_frame_url(&json!({ "method": "Page.loadEventFired", "sessionId": "S" }), "S", "C"), None);
        assert_eq!(committed_frame_url(&json!({ "method": "Page.frameNavigated", "sessionId": "S" }), "S", "C"), None);
    }

    #[test]
    fn a_trace_failure_needs_the_matching_top_document_commit() {
        let nav = json!({"frameId": "F", "loaderId": "L"});
        let url = "https://ordinary.test/page";
        let mut committed = navigated("S", "F", url);
        committed["params"]["frame"]["loaderId"] = json!("L");
        let matches = |events: &[Value], url| super::opened_destination(events, "S", &nav, url);
        assert!(matches(std::slice::from_ref(&committed), url));
        for (key, wrong) in [("loaderId", "old"), ("id", "other"), ("url", "about:blank"), ("unreachableUrl", url)] {
            let mut later = committed.clone();
            later["params"]["frame"][key] = json!(wrong);
            assert!(!matches(&[committed.clone(), later], url));
        }
        let mut child = committed.clone();
        child["params"]["frame"]["parentId"] = json!("parent");
        assert!(!matches(&[child], url));
        let mut other = committed.clone();
        other["sessionId"] = json!("other");
        assert!(!matches(&[other], url));
        committed["params"]["frame"]["urlFragment"] = json!("#section");
        assert!(matches(&[committed], "https://ordinary.test/page#section"));
    }

    #[test]
    fn a_committed_frame_url_is_displayed() {
        assert_eq!(frame_display_url("about:blank"), "about:blank");
    }

    #[test]
    fn page_enable_ignores_only_a_cdp_error_response() {
        assert!(cdp_error_response("Page.enable", "Page.enable: 'Page.enable' wasn't found\n"));
        assert!(!cdp_error_response("Page.enable", "CDP response was not JSON: expected value\n"));
        assert!(!cdp_error_response("Page.enable", "websocket connection closed\n"));
        assert!(!cdp_error_response("Page.enable", "websocket write failed: broken pipe\n"));
        assert!(!cdp_error_response("Page.enable", "websocket read failed: reset\n"));
        assert!(!cdp_error_response("Page.enable", "Page.enable timed out\n"));
    }

    #[test]
    fn a_fragment_or_download_does_not_commit_a_document() {
        assert!(navigation_commits(&json!({ "loaderId": "ABC", "frameId": "F" })));
        assert!(!navigation_commits(&json!({ "loaderId": "", "frameId": "F" })));
        assert!(!navigation_commits(&json!({ "frameId": "F" })));
        assert!(!navigation_commits(
            &json!({ "loaderId": "ABC", "isDownload": true })
        ));
    }

    #[test]
    fn validate_upload_rejects_directory() {
        let dir = std::env::temp_dir().join(format!("upload-dir-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let result = validate_upload_path(dir.to_str().unwrap());
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("directory"));
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn validate_upload_rejects_missing_file() {
        let result = validate_upload_path("/tmp/nonexistent-upload-test-file-xyz");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("not found"));
    }

    #[cfg(unix)]
    #[test]
    fn validate_upload_rejects_unreadable_file() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!("upload-unreadable-{}", std::process::id()));
        std::fs::write(&path, b"secret").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = validate_upload_path(path.to_str().unwrap());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("cannot read"));
    }

    #[test]
    fn validate_upload_accepts_regular_file() {
        let path = std::env::temp_dir().join(format!("upload-valid-{}", std::process::id()));
        std::fs::write(&path, b"hello").unwrap();
        assert!(validate_upload_path(path.to_str().unwrap()).is_ok());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn mime_from_name_common_types() {
        assert_eq!(mime_from_name("photo.png"), "image/png");
        assert_eq!(mime_from_name("page.html"), "text/html");
        assert_eq!(mime_from_name("data.json"), "application/json");
        assert_eq!(mime_from_name("archive.zip"), "application/zip");
        assert_eq!(mime_from_name("unknown.xyz"), "application/octet-stream");
        assert_eq!(mime_from_name("noext"), "application/octet-stream");
    }

    #[test]
    fn upload_entry_builds_name_type_base64() {
        let entry = upload_entry("/home/user/photo.png", b"PNG-DATA").unwrap();
        assert_eq!(entry.name, "photo.png");
        assert_eq!(entry.mime, "image/png");
        let decoded = crate::net::base64_decode(&entry.base64).unwrap();
        assert_eq!(decoded, b"PNG-DATA");
    }

    #[test]
    fn upload_entry_extracts_filename_from_path() {
        let entry = upload_entry("/a/b/c/report.csv", b"col1,col2").unwrap();
        assert_eq!(entry.name, "report.csv");
        assert_eq!(entry.mime, "text/csv");
    }

    #[test]
    fn upload_entry_rejects_oversized_data() {
        let big = vec![0u8; MAX_UPLOAD_BYTES + 1];
        let result = upload_entry("huge.bin", &big);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.contains("25 MiB"), "{err}");
        assert!(err.contains("huge.bin"), "{err}");
    }

    #[test]
    fn upload_entry_accepts_exactly_max_size() {
        let data = vec![0u8; MAX_UPLOAD_BYTES];
        assert!(upload_entry("exact.bin", &data).is_ok());
    }

    #[test]
    fn chords_split_at_the_last_key_and_a_literal_plus_is_a_key() {
        for (raw, key, modifiers) in [
            ("a", "a", 0),
            ("+", "+", 0),
            ("Shift++", "+", 8),
            ("Control+=", "=", 2),
            ("Control+Shift++", "+", 10),
            ("Option+Ctrl+Cmd+Shift+Enter", "Enter", 15),
            ("Alt+Control+Command+Tab", "Tab", 7),
            ("Meta+Esc", "Escape", 4),
        ] {
            let chord = key_info(raw, false).unwrap();
            assert_eq!((chord.key.as_str(), chord.modifiers), (key, modifiers), "{raw}");
        }
    }

    #[test]
    fn control_or_meta_follows_the_browser_platform() {
        for (raw, linux, mac) in [("ControlOrMeta+a", 2, 4), ("ControlOrMeta+Shift+z", 10, 12), ("Shift+ControlOrMeta++", 10, 12)] {
            assert_eq!(key_info(raw, false).unwrap().modifiers, linux, "{raw}");
            assert_eq!(key_info(raw, true).unwrap().modifiers, mac, "{raw}");
        }
        assert_eq!(key_info("ControlOrMeta", false).unwrap().key, "Control");
        assert_eq!(key_info("ControlOrMeta", true).unwrap().key, "Meta");
    }

    #[test]
    fn an_unknown_modifier_is_named() {
        for (raw, bad) in [("Hyper+a", "Hyper"), ("Shift+ctrl+a", "ctrl"), ("a+b", "a"), ("+a", ""), ("++", ""), ("Shift+++", "")] {
            assert_eq!(
                check_chord(raw).unwrap_err(),
                format!("Error: Unknown modifier: \"{bad}\" in \"{raw}\". Use Alt, Option, Control, Ctrl, Meta, Command, Cmd, Shift or ControlOrMeta.\n")
            );
        }
    }

    #[test]
    fn only_chords_that_differ_by_platform_ask_for_it() {
        for (raw, expected) in [("a", false), ("Shift+a", false), ("Control+c", false), ("Control+a", true), ("Meta+Shift+Z", true), ("ControlOrMeta+c", true), ("ControlOrMeta", true)] {
            assert_eq!(platform_dependent(&key_info(raw, false).unwrap(), raw), expected, "{raw}");
        }
    }

    #[test]
    fn upload_call_args_single_file() {
        let entry = upload_entry("hello.txt", b"world").unwrap();
        let (func, args) = upload_call_args(&[entry]);
        assert!(func.contains("DataTransfer"));
        assert!(func.contains("new File"));
        assert!(func.contains("dispatchEvent"));
        assert!(func.contains("files[0]"));
        assert!(!func.contains("files[1]"));
        assert_eq!(args.len(), 3);
        assert_eq!(args[0]["value"], "hello.txt");
        assert_eq!(args[1]["value"], "text/plain");
        let decoded = crate::net::base64_decode(args[2]["value"].as_str().unwrap()).unwrap();
        assert_eq!(decoded, b"world");
    }

    #[test]
    fn upload_call_args_multiple_files() {
        let e1 = upload_entry("a.png", b"img1").unwrap();
        let e2 = upload_entry("b.json", b"{}").unwrap();
        let (func, args) = upload_call_args(&[e1, e2]);
        assert!(func.contains("files[0]"));
        assert!(func.contains("files[1]"));
        assert_eq!(args.len(), 6);
        assert_eq!(args[0]["value"], "a.png");
        assert_eq!(args[1]["value"], "image/png");
        assert_eq!(args[3]["value"], "b.json");
        assert_eq!(args[4]["value"], "application/json");
    }
}
