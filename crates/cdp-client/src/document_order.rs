use super::*;

#[derive(Clone, PartialEq, Eq)]
pub(super) enum FrameRemoval {
    Remove { root: (String, String), epoch: u64 },
    IframeGone { target: String, loader: String },
}

pub(super) struct ChildRetirement {
    root: (String, String),
    removal: Option<FrameRemoval>,
}

pub(super) struct ObservedDocument {
    pub(super) frame: Value,
    pub(super) epoch: u64,
    pub(super) root: Option<(String, String)>,
    pub(super) retirement: Option<ChildRetirement>,
}

pub(super) fn root_loader(frame: &Value) -> Option<(String, String)> {
    if frame.get("parentId").is_some() { return None }
    let field = |key: &str| frame[key].as_str().filter(|s| frame_text_known(s)).map(str::to_owned);
    Some((field("id")?, field("loaderId")?))
}

fn tree_frames(tree: &Value) -> Option<BTreeMap<&str, &Value>> {
    let mut frames = BTreeMap::new();
    let mut queue = vec![tree.get("frameTree")?];
    while let Some(node) = queue.pop() {
        if frames.len() >= 4096 { return None }
        let frame = node.get("frame")?;
        let id = frame.get("id")?.as_str().filter(|id| !id.is_empty())?;
        if frames.insert(id, frame).is_some() { return None }
        if let Some(children) = node.get("childFrames") { queue.extend(children.as_array()?); }
    }
    Some(frames)
}

fn ordinary_document(guard: &Protected, frame: &Value) -> bool {
    ["id", "loaderId"].iter().all(|key| frame.get(*key).and_then(Value::as_str).is_some_and(frame_text_known))
        && ["url", "securityOrigin"].iter().all(|key| frame.get(*key).and_then(Value::as_str).is_some_and(|text| frame_text_known(text) && !guard.url(text)))
        && !guard.error_page_url(frame.get("url").and_then(Value::as_str).unwrap_or(""))
        && frame.get("unreachableUrl").and_then(Value::as_str).is_none_or(|url| url.is_empty())
}

fn document_matches(guard: &Protected, observed: &Value, fresh: &Value) -> bool {
    let text = |frame: &Value, key: &str| frame.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    if !["id", "parentId", "loaderId", "securityOrigin", "unreachableUrl"].iter().all(|key| text(observed, key) == text(fresh, key)) { return false }
    let origin = |frame: &Value| url::Url::parse(&text(frame, "url")).ok().filter(|url| matches!(url.scheme(), "http" | "https")).map(|url| url.origin());
    for frame in [observed, fresh] {
        if ordinary_document(guard, frame) && origin(frame).is_some_and(|origin| Some(origin) != url::Url::parse(&text(frame, "securityOrigin")).ok().map(|url| url.origin())) { return false }
    }
    if ["url", "urlFragment"].iter().all(|key| text(observed, key) == text(fresh, key)) { return true }
    if !ordinary_document(guard, observed) || !ordinary_document(guard, fresh) { return false }
    let old = origin(observed);
    old.is_some() && old == origin(fresh) && old == url::Url::parse(&text(fresh, "securityOrigin")).ok().map(|url| url.origin())
}

impl Cdp {
    pub(super) fn observe_document_order(&mut self, method: &str, params: &Value, session: Option<&str>) {
        if method == "Page.navigatedWithinDocument" {
            let Some(target) = session.and_then(|session| self.session_target(session)) else { return };
            let id = params.get("frameId").and_then(Value::as_str).unwrap_or("");
            if id.is_empty() { return }
            let url = params.get("url").and_then(Value::as_str).unwrap_or("");
            let (url, fragment) = url.split_once('#').map_or((url, String::new()), |(url, fragment)| (url, format!("#{fragment}")));
            for ((owner, _, frame), observed) in &mut self.unchecked_documents {
                if owner == &target && frame == id && !self.guard.error_page_url(observed.frame["url"].as_str().unwrap_or("")) {
                    observed.frame["url"] = json!(url);
                    observed.frame["urlFragment"] = json!(fragment);
                }
            }
            return;
        }
        if method != "Page.frameNavigated" { return }
        let Some(session) = session else { return };
        let Some(target) = self.session_target(session) else { return };
        if self.unobserved.contains(&target) || !self.guards.contains_key(&target) { return }
        let frame = params.get("frame").cloned().unwrap_or(Value::Null);
        let id = frame.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        let root = self.documents.get(&target).map(|doc| doc.frame_id.clone()).or_else(|| frame.get("parentId").is_none().then(|| id.clone())).and_then(|root| {
            let loader = if root == id { frame.get("loaderId").and_then(Value::as_str) }
                else { self.document_versions.get(&(target.clone(), root.clone())).map(String::as_str) };
            Some((root, loader.filter(|loader| frame_text_known(loader))?.to_string()))
        });
        if frame.get("parentId").is_none() && frame_text_known(&id) {
            self.unchecked_documents.retain(|(owner, peer, old), doc| owner != &target || peer != session || old == &id || doc.frame.get("parentId").is_some());
        }
        if let Some(next) = root_loader(&frame) {
            if self.peer_roots.insert(session.into(), next.clone()).is_some_and(|old| old.0 == next.0 && old.1 != next.1) {
                for ((owner, peer, _), doc) in &mut self.unchecked_documents {
                    if owner == &target && peer == session && doc.frame.get("parentId").is_some() { doc.retirement = Some(ChildRetirement { root:next.clone(), removal:None }); }
                }
            }
        } else if frame.get("parentId").is_none() { self.peer_roots.remove(session); }
        self.unchecked_documents.insert((target, session.to_string(), id), ObservedDocument { frame, epoch:self.frame_epoch, root, retirement:None });
    }

    pub(super) fn note_frame_removal(&mut self, target: &str, id: &str) {
        let Some(root) = self.documents.get(target).map(|doc| doc.frame_id.clone()) else { return };
        let Some(loader) = self.document_versions.get(&(target.to_string(), root.clone())).filter(|loader| frame_text_known(loader)).cloned() else { return };
        self.removed_frames.insert((target.to_string(), id.to_string()), FrameRemoval::Remove { root: (root, loader), epoch: self.frame_epoch });
    }

    pub(super) fn note_destroyed_iframe(&mut self, target: &str) {
        if !self.seal_epochs.contains_key(target) && !self.failed_origin_reads.contains(target) { return }
        let Some(page) = self.page_scope_owner(target).filter(|owner| owner != target) else { return };
        let parent = self.targets[target]["parentFrameId"].as_str();
        let aliases = self.unchecked_documents.iter().filter_map(|((owner, _, frame), observed)| {
            (owner == target && parent.is_some() && observed.frame["parentId"].as_str() == parent && self.sealed_children.contains_key(frame)
                && self.document_versions.get(&(owner.clone(), frame.clone())).is_some_and(|loader| observed.frame["loaderId"] == *loader)).then_some(frame.as_str())
        });
        let frames: BTreeSet<String> = self.own_frame_ids(target).chain(aliases).map(str::to_owned).collect();
        for frame in frames {
            if let Some(loader) = self.document_versions.get(&(target.to_string(), frame.clone())) {
                self.removed_frames.insert((page.clone(), frame), FrameRemoval::IframeGone { target:target.into(), loader:loader.clone() });
            }
        }
    }

    pub(super) fn note_unlisted_iframes(&mut self, page: &str, infos: &[Value]) {
        if !self.unchecked_documents.keys().any(|(owner, _, _)| owner == page) { return }
        let Some(live) = infos.iter().map(|info| info["targetId"].as_str()).collect::<Option<BTreeSet<_>>>() else { return };
        for ((owner, _, id), observed) in &self.unchecked_documents {
            if owner != page || observed.frame.get("parentId").is_none() { continue }
            let key = (owner.clone(), id.clone());
            if matches!(self.removed_frames.get(&key), Some(FrameRemoval::IframeGone { target, .. }) if live.contains(target.as_str())) { self.removed_frames.remove(&key); }
            let target = self.iframe_own_frames.get(id).unwrap_or(id);
            let Some(loader) = self.document_versions.get(&(target.clone(), id.clone())).filter(|s| !s.is_empty() && observed.frame["loaderId"] == s.as_str()) else { continue };
            if !live.contains(target.as_str()) && self.targets.get(target).is_some_and(|info| info["type"] == "iframe") && self.page_scope_owner(target).as_deref() == Some(page) {
                self.removed_frames.insert(key, FrameRemoval::IframeGone { target:target.clone(), loader:loader.clone() });
            }
        }
    }

    pub(super) fn confirm_child_retirements(&mut self, session: &str, tree: &Value) {
        if self.unchecked_documents.is_empty() { return }
        let Some(target) = self.session_target(session) else { return };
        let main = &tree["frameTree"]["frame"];
        let Some(root) = root_loader(main).filter(|_| ordinary_document(&self.guard, main)) else { return };
        let no_iframe_owner = |id: &str| self.targets.get(id).is_none() && self.iframe_own_frames.get(id).is_none();
        let removed = |owner: &str, peer: &str, id: &str, doc: &ObservedDocument| owner == target && peer == session && doc.frame.get("parentId").is_some()
            && match self.removed_frames.get(&(target.clone(), id.to_string())) {
                Some(FrameRemoval::Remove { root: removed, epoch }) => doc.epoch < *epoch && removed == &root && no_iframe_owner(id),
                Some(FrameRemoval::IframeGone { loader, .. }) => doc.frame["loaderId"].as_str() == Some(loader),
                None => false,
            };
        let private = self.guards.get(&target).is_some_and(|s| s == session) && self.documents.get(&target)
            .is_some_and(|doc| !doc.navigating && !doc.previous && !doc.probed && doc.frame_id == root.0 && doc.loader_id == root.1);
        if !self.unchecked_documents.iter().any(|((owner, peer, id), doc)| private && owner == &target && doc.retirement.is_some() || removed(owner, peer, id, doc)) { return }
        let Some(frames) = tree_frames(tree) else { return };
        self.unchecked_documents.retain(|(owner, peer, id), doc| {
            if owner != &target { return true }
            if let Some(frame) = frames.get(id.as_str()) {
                if private && frame["loaderId"] == doc.frame["loaderId"] { doc.retirement = None; }
                return true
            }
            let receipt = self.removed_frames.get(&(owner.clone(), id.clone()));
            if removed(owner, peer, id, doc) { doc.retirement = Some(ChildRetirement { root:root.clone(), removal:receipt.cloned() }); }
            !(private && doc.retirement.as_ref().is_some_and(|end| end.root == root && match &end.removal {
                Some(proof @ FrameRemoval::IframeGone { .. }) => receipt == Some(proof),
                proof => no_iframe_owner(id) && proof.as_ref().is_none_or(|proof| receipt == Some(proof)),
            }))
        });
    }

    pub(super) fn forget_frame_order(&mut self, target: &str, session: &str, id: &str, retired: bool) {
        let guard = &self.guard;
        self.unchecked_documents.retain(|(owner, peer, frame), observed| {
            owner != target || frame != id || peer != session && (!retired
                || ["url", "securityOrigin"].iter().any(|key| observed.frame.get(*key).and_then(Value::as_str).is_none_or(|text| !frame_text_known(text) || guard.url(text)))
                || guard.error_page_url(observed.frame.get("url").and_then(Value::as_str).unwrap_or(""))
                || observed.frame.get("unreachableUrl").and_then(Value::as_str).is_some_and(|url| !url.is_empty()))
        });
    }

    pub(super) fn unchecked_document(&self, target: &str) -> bool {
        self.unchecked_documents.keys().any(|(owner, _, _)| owner == target)
            || self.targets.get(target).and_then(|info| info.get("url")).and_then(Value::as_str).is_some_and(|url| self.guard.error_page_url(url))
                && self.documents.get(target).is_none_or(|doc| !self.guard.error_page_url(&doc.url) || self.unverified_error(&doc.url, &doc.unreachable_url))
    }

    pub(super) fn refresh_ordinary_error_order(&mut self, session: &str, frame: &Value) {
        if self.unchecked_documents.is_empty() { return }
        let Some(target) = self.session_target(session) else { return };
        if self.guards.get(&target).is_none_or(|guard| guard != session) || self.failed_origin_reads.contains(&target) { return }
        let info = self.targets.get(&target).unwrap_or(&Value::Null);
        let ordinary_error = |f: &Value| {
            self.guard.error_document(f["url"].as_str().unwrap_or(""), f["securityOrigin"].as_str().unwrap_or(""))
                && f["unreachableUrl"].as_str().is_some_and(|url| Self::ordinary_http_document_url_for(&self.guard, url))
                && { let class = self.root_frame_class(info, f); !class.protected && !class.sealed }
        };
        if !(ordinary_document(&self.guard, frame) || ordinary_error(frame)) || !frame["loaderId"].as_str().is_some_and(frame_text_known) { return }
        let retired: Vec<_> = self.unchecked_documents.iter().filter(|((owner, peer, _), observed)| {
            let old = &observed.frame;
            owner == &target && peer == session && ordinary_error(old) && old["parentId"] == frame["parentId"]
                && (old.get("parentId").is_none() || info["type"] == "iframe" && old["id"] == frame["id"] && info["parentFrameId"] == frame["parentId"])
                && (old["id"] != frame["id"] || old["loaderId"] != frame["loaderId"])
        }).map(|(key, _)| key.clone()).collect();
        for key in retired { self.unchecked_documents.remove(&key); }
    }

    pub(super) fn verify_document_order(&mut self, tree: &Value, session: Option<&str>) -> Result<(), String> {
        let Some(session) = session else { return Ok(()) };
        let Some(target) = self.session_target(session) else { return Ok(()) };
        let reported_error = self.targets.get(&target).and_then(|info| info.get("url")).and_then(Value::as_str).is_some_and(|url| self.guard.error_page_url(url));
        if reported_error && tree.pointer("/frameTree/frame/url").and_then(Value::as_str).is_none_or(|url| !self.guard.error_page_url(url)) {
            let current = self.raw_call("Target.getTargetInfo", json!({"targetId":target}), None, DOCUMENT_CHECK).map_err(|_| self.refusal())?;
            let info = current.get("targetInfo").ok_or_else(|| self.refusal())?;
            if info.get("targetId").and_then(Value::as_str) != Some(target.as_str())
                || info.get("url").and_then(Value::as_str).is_none_or(|url| self.guard.error_page_url(url) || self.guard.url(url)) { return Err(self.refusal()) }
            self.targets.insert(target.clone(), info.clone());
        }
        if !self.unchecked_document(&target) { return Ok(()) }
        let frames = tree_frames(tree).ok_or_else(|| self.refusal())?;
        if self.guard_sessions.contains(session) {
            let mut matched = BTreeMap::<String, u64>::new();
            for ((owner, peer, id), observed) in &self.unchecked_documents {
                if owner == &target && !self.guard_sessions.contains(peer) && frames.get(id.as_str()).is_some_and(|fresh| ordinary_document(&self.guard, fresh) && document_matches(&self.guard, &observed.frame, fresh)) {
                    matched.entry(id.clone()).and_modify(|epoch| *epoch = (*epoch).max(observed.epoch)).or_insert(observed.epoch);
                }
            }
            let detached_confirmed: Vec<_> = self.unchecked_documents.iter().filter(|((owner, peer, id), observed)| {
                if owner != &target || self.session_target(peer).is_some() || self.observed_seal(owner, &observed.frame).is_none() { return false }
                let Some(fresh) = frames.get(id.as_str()) else { return false };
                if !document_matches(&self.guard, &observed.frame, fresh) {
                    return self.guards.get(owner).is_some_and(|guard| guard == session) && observed.frame.get("parentId").is_none() && fresh.get("parentId").is_none()
                        && ordinary_document(&self.guard, fresh) && fresh["loaderId"] != observed.frame["loaderId"]
                        && self.document_versions.get(&(owner.clone(), id.clone())).is_some_and(|loader| fresh["loaderId"] == *loader)
                        && self.unchecked_documents.get(&(owner.clone(), session.to_string(), id.clone())).is_some_and(|commit|
                            commit.epoch > observed.epoch && document_matches(&self.guard, &commit.frame, fresh));
                }
                if observed.frame.get("parentId").is_some() { return self.sealed_children.contains_key(id) }
                self.documents.get(owner).is_some_and(|doc| doc.frame_id == *id && doc.loader_id == observed.frame["loaderId"].as_str().unwrap_or("")
                    && doc.unreachable_url == observed.frame["unreachableUrl"].as_str().unwrap_or("") && self.document_class_for(self.targets.get(owner).unwrap_or(&Value::Null), Some(doc)).sealed)
            }).map(|(key, _)| key.clone()).collect();
            for key in detached_confirmed { self.unchecked_documents.remove(&key); }
            let guard = &self.guard;
            let sessions = &self.guard_sessions;
            let main = &tree["frameTree"]["frame"];
            let main_id = main.get("id").and_then(Value::as_str).unwrap_or("");
            let main_loader = main.get("loaderId").and_then(Value::as_str).unwrap_or("");
            let main_epoch = ordinary_document(guard, main).then(|| matched.get(main_id).copied()).flatten();
            let removed = &self.removed_frames;
            self.unchecked_documents.retain(|(owner, peer, id), observed| {
                if owner == &target && !frames.contains_key(id.as_str()) && ordinary_document(guard, main) && ordinary_document(guard, &observed.frame)
                    && matches!(removed.get(&(owner.clone(), id.clone())), Some(FrameRemoval::Remove { root, .. }) if observed.root.as_ref() == Some(root) && root.0 == main_id && root.1 == main_loader) { return false }
                if owner == &target && !frames.contains_key(id.as_str()) && ordinary_document(guard, &observed.frame)
                    && main_epoch.is_some_and(|epoch| epoch > observed.epoch)
                    && observed.root.as_ref().is_some_and(|(root, loader)| root == main_id && loader != main_loader) { return false }
                owner != &target || frames.get(id.as_str()).is_none_or(|fresh| {
                    (!document_matches(guard, &observed.frame, fresh) && !(sessions.contains(peer) && ordinary_document(guard, &observed.frame)
                        && matched.get(id).is_some_and(|epoch| *epoch > observed.epoch)))
                        || guard.error_page_url(fresh.get("url").and_then(Value::as_str).unwrap_or(""))
                        || fresh.get("unreachableUrl").and_then(Value::as_str).is_some_and(|url| !url.is_empty())
                })
            });
        }
        let mut verified = self.guard_sessions.contains(session);
        for ((owner, _, id), observed) in &self.unchecked_documents {
            if owner != &target { continue }
            let Some(fresh) = frames.get(id.as_str()) else {
                #[cfg(test)]
                {
                    self.runtime_probe.push(json!({"stage":"document-frame-missing","ordinary":ordinary_document(&self.guard, &observed.frame),"root_known":observed.root.is_some()}));
                    if std::env::var_os("CI").is_some() { eprintln!("document verification missing frame: ordinary={} root_known={}", ordinary_document(&self.guard, &observed.frame), observed.root.is_some()); }
                }
                return Err(self.refusal());
            };
            if !document_matches(&self.guard, &observed.frame, fresh) {
                #[cfg(test)]
                {
                    let fields = ["id","parentId","loaderId","url","urlFragment","securityOrigin","unreachableUrl"].iter().filter(|key| observed.frame.get(**key).and_then(Value::as_str).unwrap_or("") != fresh.get(**key).and_then(Value::as_str).unwrap_or("")).collect::<Vec<_>>();
                    self.runtime_probe.push(json!({"stage":"document-order-mismatch","guard":self.guard_sessions.contains(session),"fields":fields}));
                    if std::env::var_os("CI").is_some() { eprintln!("document verification mismatch: fields={fields:?}"); }
                }
                return Err(self.refusal());
            }
            let text = |key| fresh.get(key).and_then(Value::as_str).unwrap_or("");
            verified &= !self.unverified_error(text("url"), text("unreachableUrl")) && self.observed_seal(&target, fresh).is_none();
        }
        if verified { self.unchecked_documents.retain(|(owner, _, _), _| owner != &target); }
        Ok(())
    }
}
