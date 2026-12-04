use super::Cdp;
#[cfg(not(target_os = "wasi"))]
use super::OPTIONAL_STEP;
use serde_json::{json, Value};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FramePlacement { WithheldOwnOrigin, Unverified }

pub enum EvalAttachTree {
    Open(Value),
    Locked { tree: Value, infos: Vec<Value>, scope_url: String },
}

const MAX_TREE_DEPTH: usize = 64;
const MAX_TREE_NODES: usize = 4096;

fn tree_bounded(root: &Value) -> bool {
    let mut stack = vec![(root, 1usize)];
    let mut nodes = 0usize;
    while let Some((node, depth)) = stack.pop() {
        nodes += 1;
        if depth > MAX_TREE_DEPTH || nodes > MAX_TREE_NODES { return false; }
        for child in node.get("childFrames").and_then(Value::as_array).into_iter().flatten() { stack.push((child, depth + 1)); }
    }
    true
}

fn retain_placed_children(node: &mut Value, raw: &Value, depth: usize) {
    let Some(children) = node.get_mut("childFrames").and_then(Value::as_array_mut) else { return };
    if depth == MAX_TREE_DEPTH { children.clear(); return }
    let placed: std::collections::BTreeMap<_, _> = raw["childFrames"].as_array().into_iter().flatten()
        .filter_map(|n| Some((n["frame"]["id"].as_str()?, n))).collect();
    children.retain_mut(|child| {
        let Some(peer) = child["frame"]["id"].as_str().and_then(|id| placed.get(id)) else { return false };
        if ["parentId", "loaderId"].iter().any(|key| child["frame"][key] != peer["frame"][key]) { return false }
        retain_placed_children(child, peer, depth + 1);
        true
    });
}

impl Cdp {
    fn document_route_attested(&mut self) -> bool {
        if self.route_attested { return true; }
        #[cfg(target_os = "wasi")]
        {
            self.route_attested = true;
            return true;
        }
        #[cfg(not(target_os = "wasi"))]
        {
            let version = self.raw_call("Browser.getVersion", json!({}), None, OPTIONAL_STEP);
            let attested = Self::document_version_attested(version);
            if attested { self.route_attested = true; }
            attested
        }
    }

    #[cfg(not(target_os = "wasi"))]
    fn document_version_attested(version: Result<Value, String>) -> bool {
        let Ok(Value::Object(version)) = version else { return true; };
        let slicc = match version.get("slicc") {
            None | Some(Value::Null) => return false,
            Some(Value::Object(slicc)) => slicc,
            Some(_) => return true,
        };
        match slicc.get("route") {
            None => false,
            Some(Value::String(_)) => true,
            Some(Value::Object(route)) => route.get("kind").is_some(),
            Some(_) => true,
        }
    }

    pub fn eval_attach_attempt(&mut self, install: impl FnOnce(&mut Self) -> Result<Value, String>) -> (Result<Value, String>, bool) {
        let before = self.last_evaluation;
        let result = install(self);
        (result, self.last_evaluation != before)
    }

    fn eval_attach_committed_root(&self, session: &str, loader: &str) -> Option<&str> {
        let target = self.session_target(session)?;
        let doc = self.documents.get(&target)?;
        (!doc.navigating && !doc.previous && !doc.probed && doc.loader_id == loader && !self.content_blocked(session)).then_some(doc.frame_id.as_str())
    }

    pub fn eval_attach_recovered_root(&mut self, session: &str, loader: &str) -> bool {
        if self.eval_attach_committed_root(session, loader).is_none() { return false }
        let Ok((_, state)) = self.page_scope_state(Some(session), false, true, None) else { return false };
        self.eval_attach_committed_root(session, loader).and_then(|id| state.frames.get(id)).is_some_and(|f| f[0] == loader && f[4].is_empty())
            && !self.document_locked(session)
    }

    pub fn eval_attach_replay_contexts(&mut self, session: &str, loader: &str) -> Result<Option<usize>, String> {
        let Some(root) = self.eval_attach_committed_root(session, loader) else { return Ok(None) };
        if self.document_locked(session) && (!self.frame_verified(root)
            || !self.eval_attach_recovered_root(session, loader)) { return Ok(None) }
        self.call("Runtime.disable", json!({}), Some(session))?;
        let from = self.events().len();
        self.call("Runtime.enable", json!({}), Some(session))?;
        Ok(Some(from))
    }

    pub fn eval_attach_tree(&mut self, session: &str, frames: bool) -> Result<EvalAttachTree, String> {
        let tree = self.call("Page.getFrameTree", json!({}), Some(session));
        if !self.document_locked(session) && !self.content_blocked(session) { return tree.map(EvalAttachTree::Open) }
        let stamp = self.document_stamp(session).ok_or_else(|| self.refusal())?;
        let target = &stamp.target;
        let loader = self.documents.get(target).map(|doc| doc.loader_id.clone()).ok_or_else(|| self.refusal())?;
        if self.eval_attach_committed_root(session, &loader).is_none() || !self.targets.get(target).is_some_and(|info| info["type"] == "page") { return Err(self.refusal()) }
        let epoch = self.frame_epoch;
        self.admit("Page.getFrameTree", &json!({}), Some(session))?;
        let current = self.raw_exchange("Page.getFrameTree", json!({}), Some(session), super::DOCUMENT_CHECK, false)?;
        self.eval_attach_recovered_root(session, &loader);
        let mut tree = tree?;
        let root = &current["frameTree"]["frame"];
        if !frames || !self.document_locked(session) || self.content_blocked(session) || self.protected_root_navigation(session)
            || self.frame_node_protected(root) || self.sealed_frame(root, false).is_some()
            || root.get("parentId").is_some() || root["loaderId"] != loader
            || ["id", "loaderId"].iter().any(|key| root[key] != tree["frameTree"]["frame"][key]) { return Err(self.refusal()) }
        let mut listing = self.call("Target.getTargets", json!({}), None)?;
        if self.frame_epoch != epoch || self.document_stamp(session).as_ref() != Some(&stamp) || !self.document_locked(session) || self.content_blocked(session) { return Err(self.refusal()) }
        let Some(Value::Array(infos)) = listing.get_mut("targetInfos").map(Value::take) else { return Err(self.refusal()) };
        let scope_url = infos.iter().find(|info| info["targetId"] == *target && info["url"] == root["url"]).map(|info| &info["url"])
            .or_else(|| (tree["frameTree"]["frame"]["url"] == root["url"]).then_some(&tree["frameTree"]["frame"]["url"]))
            .and_then(Value::as_str).unwrap_or_default().to_owned();
        retain_placed_children(&mut tree["frameTree"], &current["frameTree"], 1);
        Ok(EvalAttachTree::Locked { tree, infos, scope_url })
    }

    pub fn eval_attach_document(&mut self, session: &str, frame: &str) -> Result<Value, String> {
        let epoch = self.frame_epoch;
        let tree = self.call("Page.getFrameTree", json!({}), Some(session))?;
        if epoch != self.frame_epoch || self.document_locked(session) || !self.document_tree_verified(&tree, Some(frame)) || self.content_blocked(session) {
            return Err(self.refusal());
        }
        Self::document_frame(&tree["frameTree"], frame).cloned().ok_or_else(|| self.refusal())
    }

    pub fn eval_attach_placement(&mut self, session: &str, id: &str, parent: &str, loader: &str) -> Result<FramePlacement, String> {
        if [id, parent, loader].iter().any(|text| text.is_empty()) || self.content_blocked(session) { return Ok(FramePlacement::Unverified) }
        let epoch = self.frame_epoch;
        let target = self.session_target(session).ok_or_else(|| self.refusal())?;
        let guard = self.guards.get(&target).cloned().ok_or_else(|| self.refusal())?;
        let tree = self.raw_call("Page.getFrameTree", json!({}), Some(&guard), super::DOCUMENT_CHECK)?;
        if epoch != self.frame_epoch || self.content_blocked(session) || self.guards.get(&target) != Some(&guard) { return Ok(FramePlacement::Unverified) }
        let Some(frame) = Self::document_frame(&tree["frameTree"], id) else { return Ok(FramePlacement::Unverified) };
        let url = frame["url"].as_str().unwrap_or("");
        let origin = frame["securityOrigin"].as_str().unwrap_or("");
        Ok(if frame["parentId"] == parent && frame["loaderId"] == loader && frame["unreachableUrl"].as_str().unwrap_or("").is_empty()
            && !self.guard.error_page_url(url) && !Self::chrome_error(url) && !self.guard.extension_frame(url)
            && url::Url::parse(origin).is_ok_and(|url| matches!(url.scheme(), "http" | "https")) && self.guard.url(origin) { FramePlacement::WithheldOwnOrigin } else { FramePlacement::Unverified })
    }

    pub fn eval_attach_target_placement(&mut self, target: &str, parent: &str) -> Result<FramePlacement, String> {
        let Some(doc) = self.documents.get(target) else { return Ok(FramePlacement::Unverified) };
        if parent.is_empty() || target.is_empty() || doc.navigating || doc.frame_id.is_empty() || doc.loader_id.is_empty() || !doc.unreachable_url.is_empty()
            || !self.guard.url(&doc.origin) || self.guard.error_page_url(&doc.url) || Self::chrome_error(&doc.url) { return Ok(FramePlacement::Unverified) }
        let Some(guard) = self.guards.get(target).cloned() else { return Ok(FramePlacement::Unverified) };
        let (id, loader, origin) = (doc.frame_id.clone(), doc.loader_id.clone(), doc.origin.clone());
        let epoch = self.frame_epoch;
        let info = self.raw_call("Target.getTargetInfo", json!({"targetId":target}), None, super::DOCUMENT_CHECK)?;
        let info = &info["targetInfo"];
        if info["targetId"] != target || info["type"] != "iframe" || info["parentFrameId"] != parent { return Ok(FramePlacement::Unverified) }
        let tree = self.raw_call("Page.getFrameTree", json!({}), Some(&guard), super::DOCUMENT_CHECK)?;
        let root = &tree["frameTree"]["frame"];
        Ok(if self.frame_epoch == epoch && self.guards.get(target) == Some(&guard) && root["id"] == id && root["parentId"] == parent && root["loaderId"] == loader
            && root["securityOrigin"] == origin && url::Url::parse(&origin).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
            && root["url"].as_str().is_some_and(|url| !url.is_empty() && !self.guard.error_page_url(url) && !Self::chrome_error(url) && !self.guard.extension_frame(url))
            && root.get("unreachableUrl").is_none_or(|value| value.as_str() == Some("")) { FramePlacement::WithheldOwnOrigin } else { FramePlacement::Unverified })
    }

    pub fn eval_attach_cross_origin_available(&mut self) -> bool {
        !self.document_route_attested()
    }

    fn document_frame_refusal(&self, frame: &Value) -> Option<&'static str> {
        let text = |key: &str| frame.get(key).and_then(Value::as_str).unwrap_or("");
        if text("url").is_empty() { return Some("empty document URL"); }
        let Ok(url) = url::Url::parse(text("url")) else { return Some("unknown document URL"); };
        if self.guard.url(text("url")) || self.guard.url(text("securityOrigin")) { return Some("protected document"); }
        if !matches!(url.scheme(), "http" | "https") { return Some("non-HTTP document"); }
        if url.origin().ascii_serialization() != text("securityOrigin") { return Some("document origin mismatch"); }
        if text("id").is_empty() { return Some("missing frame id"); }
        if text("loaderId").is_empty() { return Some("missing document loader"); }
        if !text("unreachableUrl").is_empty() { return Some("unreachable document"); }
        None
    }

    pub(super) fn document_frame_verified(&self, frame: &Value) -> bool {
        self.document_frame_refusal(frame).is_none()
    }

    fn document_tree_verified(&self, tree: &Value, frame: Option<&str>) -> bool {
        fn find(cdp: &Cdp, node: &Value, frame: Option<&str>) -> bool {
            let current = &node["frame"];
            let id = current.get("id").and_then(Value::as_str).unwrap_or("");
            if frame.is_none_or(|frame| frame == id) { return cdp.document_frame_verified(current) && !cdp.frame_protected(id); }
            node.get("childFrames").and_then(Value::as_array).is_some_and(|children| children.iter().any(|child| find(cdp, child, frame)))
        }
        tree.get("frameTree").is_some_and(|node| tree_bounded(node) && find(self, node, frame))
    }

    fn document_frame<'a>(node: &'a Value, frame: &str) -> Option<&'a Value> {
        if !tree_bounded(node) { return None; }
        Self::document_frame_walk(node, frame)
    }

    fn document_frame_walk<'a>(node: &'a Value, frame: &str) -> Option<&'a Value> {
        if node.pointer("/frame/id").and_then(Value::as_str) == Some(frame) { return node.get("frame"); }
        node.get("childFrames").and_then(Value::as_array)?.iter().find_map(|child| Self::document_frame_walk(child, frame))
    }
}

#[cfg(test)]
mod tests {
    include!("document_verification_test.rs");
}
