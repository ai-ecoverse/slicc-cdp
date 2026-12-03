use super::*;

#[derive(Debug, Clone, Default)]
pub struct FrameRec {
    pub frame_id: String,
    pub parent_frame_id: Option<String>,
    pub url: String,
    pub target: Option<String>,
}

impl Cdp {
    pub(super) fn iframe_web_origin(&self, info: &Value) -> Option<String> {
        if info["type"] != "iframe" { return None }
        let id = info["targetId"].as_str()?;
        let doc = self.documents.get(id);
        let origin = |text: &str| self.guard.bare_inner_origin(text).filter(|origin| (origin.starts_with("https://") || origin.starts_with("http://")) && self.guard.url(origin));
        self.probed_roots.get(id).and_then(|root| origin(&root.origin))
            .or_else(|| doc.and_then(|d| origin(&d.origin)))
            .or_else(|| self.own_target_context_origins(id).find_map(origin))
            .or_else(|| self.own_frame_ids(id).find_map(|frame| {
                let known = self.frames.get(frame)?;
                known.get(1).and_then(|text| origin(text)).or_else(|| known.first().and_then(|text| origin(text)))
            }))
            .or_else(|| doc.and_then(|d| origin(&d.url)))
            .or_else(|| info["url"].as_str().and_then(origin))
    }

    pub(super) fn iframe_listing_origin(&self, info: &Value) -> Option<String> {
        let id = info["targetId"].as_str()?;
        if info["type"] == "iframe" {
            if let Some(class) = self.sealed_class(id) { return Some(class.class.origin.unwrap_or_default()) }
            if let Some(origin) = self.own_frame_ids(id).find_map(|frame| self.sealed_children.get(frame)) { return Some(origin.clone()) }
        }
        if !self.protected_targets.contains(id) && !self.target_own_protected(info) { return None }
        self.iframe_web_origin(info).or_else(|| self.latched_iframe_origins.get(id).cloned())
    }

    pub(super) fn listed_placeholder(&self, info: &Value) -> Option<FrameRec> {
        let id = info["targetId"].as_str()?;
        let parent = info["parentFrameId"].as_str().filter(|id| frame_text_known(id))?;
        if self.iframe_cycle(info) { return None }
        let (frame, loader, observed_parent) = if let Some(root) = self.probed_roots.get(id) {
            (root.frame.as_str(), root.loader.as_str(), root.parent.as_deref())
        } else {
            let doc = self.documents.get(id).filter(|doc| !doc.navigating && frame_text_known(&doc.frame_id))?;
            (doc.frame_id.as_str(), doc.loader_id.as_str(), self.frame_parents.get(&doc.frame_id).map(String::as_str))
        };
        if observed_parent != Some(parent) || self.frame_parents.get(frame).is_some_and(|p| p != parent)
            || self.frame_loaders.get(frame).is_some_and(|current| !loader.is_empty() && current != loader)
            || self.iframe_own_frames.get(frame).is_some_and(|owner| owner != id)
            || self.documents.iter().any(|(other, doc)| other != id && doc.frame_id == frame)
            || self.probed_roots.iter().any(|(other, root)| other != id && root.frame == frame) { return None }
        Some(FrameRec { frame_id: frame.into(), parent_frame_id: Some(parent.into()), url: self.iframe_listing_origin(info)?, target: None })
    }

    fn ordinary_remote_record(&mut self, info: &Value, lifetime: u64, omitted_parent: bool) -> Result<Option<FrameRec>, String> {
        let Some(target) = info["targetId"].as_str() else { return Ok(None) };
        let Some(parent) = info["parentFrameId"].as_str().filter(|p| frame_text_known(p)) else { return Ok(None) };
        let raw = self.targets[target].clone();
        if self.extension_iframe(&raw) || self.info_protected(&raw) || self.is_protected_target(target) { return Ok(None) }
        let root = if let Some(session) = self.guards.get(target).or_else(|| self.page_scope_sessions.get(target)).cloned() {
            self.raw_exchange("Page.getFrameTree", json!({}), Some(&session), OPTIONAL_STEP, false).ok().and_then(|reply| reply.pointer("/frameTree/frame").cloned())
        } else { self.read_probe_root(&raw) };
        self.connected()?;
        if self.targets.lifetime(target) != Some(lifetime) || ["url", "type", "parentId", "parentFrameId"].iter().any(|key| self.targets[target][key] != raw[key]) { return Err(self.page_changed()) }
        let Some(root) = root else { return Ok(None) };
        let Some(frame) = root["id"].as_str().filter(|id| frame_text_known(id)) else { return Ok(None) };
        let observed = root["parentId"].as_str();
        if omitted_parent && (observed.is_none() || raw["parentId"].as_str().is_some_and(|p| p != parent))
            || observed.is_some_and(|p| p != parent) || self.frame_parents.get(frame).is_some_and(|p| p != parent) { return Ok(None) }
        if self.frame_node_protected(&root) {
            self.observe_probed_root(target, &root);
            return Ok(self.listed_placeholder(&raw));
        }
        if self.info_protected(&raw) || self.is_protected_target(target) { return Ok(None) }
        Ok(Some(FrameRec { frame_id:frame.into(), parent_frame_id:Some(parent.into()), url:info["url"].as_str().unwrap_or("").into(), target:Some(target.into()) }))
    }

    pub fn link_remote_frames(&mut self, frames: &mut Vec<FrameRec>) -> Result<(), String> {
        let page = frames.first().and_then(|root| self.page_scope_owner(&root.frame_id));
        let version = |cdp: &Self| (cdp.frame_epoch, cdp.page_scope_unknown, page.as_ref().and_then(|id| cdp.page_scope_epochs.get(id).copied()));
        let epoch = version(self);
        self.listing_withheld = Some(Vec::new());
        let listing = self.call("Target.getTargets", json!({}), None);
        let withheld = self.listing_withheld.take().unwrap_or_default();
        let listing = listing?;
        if version(self) != epoch { return Err(self.page_changed()) }
        if !listing["targetInfos"].is_array() { return Err(self.unverified()) }
        let mut remote = Vec::new();
        let mut ambiguous = BTreeSet::new();
        let mut omitted = BTreeMap::new();
        let mut withheld_ids = BTreeSet::new();
        for id in withheld {
            if !withheld_ids.insert(id.clone()) { ambiguous.insert(id.clone()); }
            let info = &self.targets[&id];
            let frame = self.listed_placeholder(info);
            if !frame.as_ref().is_some_and(|rec| rec.frame_id == id) && !frames.iter().any(|rec| rec.frame_id == id
                && rec.parent_frame_id.as_deref() == info["parentFrameId"].as_str() && self.iframe_listing_origin(info).as_ref() == Some(&rec.url)) {
                let parent = info["parentFrameId"].as_str().filter(|p| frame_text_known(p) && self.frame_parents.get(&id).is_none_or(|known| known == p));
                if let Some(parent) = parent.filter(|_| frame.is_none() && !self.probed_roots.contains_key(&id) && !self.documents.contains_key(&id)
                    && !self.iframe_cycle(info) && !frames.iter().any(|rec| rec.frame_id == id)
                    && self.iframe_own_frames.get(&id).is_none_or(|owner| owner == &id) && !self.iframe_own_frames.frames_of(&id).any(|f| f != &id)) {
                    omitted.insert(id.clone(), parent.to_string());
                } else { ambiguous.insert(id.clone()); }
            }
            if frame.is_none() {
                if let Some(root) = self.probed_roots.get(&id).map(|root| &root.frame).or_else(|| self.documents.get(&id).map(|doc| &doc.frame_id)) {
                    ambiguous.insert(root.clone());
                }
            }
            remote.extend(frame);
        }
        let mut pending: Vec<_> = listing["targetInfos"].as_array().into_iter().flatten().filter(|info| info["type"] == "iframe")
            .filter_map(|info| Some((info, self.targets.lifetime(info["targetId"].as_str()?)?))).collect();
        let placed = |p: &str, known: &BTreeSet<String>, ambiguous: &BTreeSet<String>| !ambiguous.contains(p)
            && (known.contains(p) || omitted.get(p).is_some_and(|parent| known.contains(parent) && !ambiguous.contains(parent)));
        let mut reachable: BTreeSet<_> = frames.iter().map(|rec| rec.frame_id.clone()).collect();
        loop {
            let before = reachable.len();
            for rec in &remote {
                if rec.parent_frame_id.as_ref().is_some_and(|p| placed(p, &reachable, &ambiguous)) { reachable.insert(rec.frame_id.clone()); }
            }
            let (children, rest): (Vec<_>, _) = pending.into_iter().partition(|(info, _)| info["parentFrameId"].as_str().is_some_and(|p| placed(p, &reachable, &ambiguous)));
            if children.is_empty() && before == reachable.len() { break }
            for (info, lifetime) in children {
                if version(self) != epoch || self.targets.lifetime(info["targetId"].as_str().unwrap()) != Some(lifetime) { return Err(self.page_changed()) }
                if let Some(rec) = self.ordinary_remote_record(info, lifetime, omitted.contains_key(info["parentFrameId"].as_str().unwrap()))? { remote.push(rec); }
            }
            pending = rest;
        }
        if version(self) != epoch { return Err(self.page_changed()) }
        let mut parents = BTreeMap::new();
        let mut remote_ids = BTreeSet::new();
        for frame in &remote {
            if omitted.contains_key(&frame.frame_id) || !remote_ids.insert(&frame.frame_id) { ambiguous.insert(frame.frame_id.clone()); }
        }
        for frame in frames.iter().chain(&remote) {
            if parents.insert(&frame.frame_id, &frame.parent_frame_id).is_some_and(|parent| parent != &frame.parent_frame_id) {
                ambiguous.insert(frame.frame_id.clone());
            }
        }
        remote.retain(|frame| !ambiguous.contains(&frame.frame_id));
        let mut known: BTreeSet<_> = frames.iter().filter(|frame| !ambiguous.contains(&frame.frame_id)).map(|frame| frame.frame_id.clone()).collect();
        loop {
            let (linked, rest): (Vec<_>, _) = remote.into_iter().partition(|frame| frame.parent_frame_id.as_ref().is_some_and(|p| placed(p, &known, &ambiguous)));
            if linked.is_empty() { return Ok(()) }
            frames.extend(linked.into_iter().filter(|frame| known.insert(frame.frame_id.clone())));
            remote = rest;
        }
    }
}
