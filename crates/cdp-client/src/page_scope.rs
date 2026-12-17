use super::*;

const MAX_FRAMES: usize = 4096;
const MAX_TARGETS: usize = 256;
pub(super) const PAGE_SCOPE_ATTEMPTS: u32 = 3;

pub(super) fn content(method: &str) -> bool {
    ["Runtime.", "DOM.", "CSS.", "DOMSnapshot.", "Accessibility.", "Input."].iter().any(|prefix| method.starts_with(prefix))
        || matches!(method, "Page.captureScreenshot" | "Page.printToPDF" | "Page.startScreencast")
}

pub(super) fn content_event(method: &str) -> bool {
    content(method) && !matches!(method, "DOM.documentUpdated" | "Runtime.executionContextCreated" | "Runtime.executionContextDestroyed" | "Runtime.executionContextsCleared")
}

impl Cdp {
    pub(super) fn extension_gate(&mut self, method: &str, page: &str) -> Result<(), String> {
        let Some(frames) = self.extension_frames.get(page).cloned() else { return Ok(()) };
        if self.guard.extension_present_method(method) { return Err(self.guard.extension_present_refusal().to_string()) }
        if self.guard.extension_shown_method(method) && self.extension_frames_shown(page, &frames) {
            return Err(self.guard.extension_shown_refusal().to_string());
        }
        Ok(())
    }

    pub(super) fn extension_frames_shown(&mut self, page: &str, frames: &[String]) -> bool {
        frames.iter().any(|frame| {
            let Some(parent) = self.targets.get(frame).and_then(|info| info.get("parentFrameId")).and_then(Value::as_str).map(str::to_string) else { return true };
            let guard = self.guards.get(&parent).or_else(|| self.page_scope_sessions.get(&parent)).or_else(|| self.guards.get(page)).cloned();
            let Some(guard) = guard else { return true };
            let Ok(world) = self.raw_call("Page.createIsolatedWorld", json!({"frameId":parent,"worldName":"slicc-extension-frames"}), Some(&guard), DOCUMENT_CHECK) else { return true };
            let Some(context) = world.get("executionContextId").and_then(Value::as_i64) else { return true };
            let owner = self.raw_call("DOM.getFrameOwner", json!({"frameId":frame}), Some(&guard), DOCUMENT_CHECK).ok()
                .and_then(|owner| owner.get("backendNodeId").and_then(Value::as_i64));
            let Some(node) = owner else { return true };
            let object = self.raw_call("DOM.resolveNode", json!({"backendNodeId":node,"executionContextId":context,"objectGroup":"slicc-extension-frames"}), Some(&guard), DOCUMENT_CHECK).ok()
                .and_then(|resolved| resolved.pointer("/object/objectId").and_then(Value::as_str).map(str::to_string));
            let Some(object) = object else { return true };
            let probe = "function(){if(!this.isConnected||this.checkVisibility({visibilityProperty:true}))return true;let node=this;for(let depth=0;depth<64;depth++){const root=node.getRootNode();if(root.activeElement!==node)return false;if(!root.host)return true;node=root.host;}return true;}";
            let shown = self.raw_call("Runtime.callFunctionOn", json!({"objectId":object,"functionDeclaration":probe,"returnByValue":true}), Some(&guard), DOCUMENT_CHECK).ok()
                .and_then(|answer| answer.pointer("/result/value").and_then(Value::as_bool));
            let _ = self.raw_call("Runtime.releaseObjectGroup", json!({"objectGroup":"slicc-extension-frames"}), Some(&guard), DOCUMENT_CHECK);
            shown != Some(false)
        })
    }

    pub(super) fn verify_page_scope(&mut self, session: Option<&str>) -> Result<(String, u64, u64), String> {
        self.verify_page_scope_state(session).map(|(proof, _)| proof)
    }

    pub(super) fn verify_page_scope_state(&mut self, session: Option<&str>) -> Result<((String, u64, u64), DocumentState), String> {
        self.page_scope_state(session, false, false, None)
    }

    pub(super) fn verify_page_scope_state_until(&mut self, session: Option<&str>, until: Instant) -> Result<((String, u64, u64), DocumentState), String> {
        self.page_scope_state(session, false, false, Some(until))
    }

    pub(super) fn page_scope_state(&mut self, session: Option<&str>, refresh_main: bool, selected_only: bool, saved_deadline: Option<Instant>) -> Result<((String, u64, u64), DocumentState), String> {
        #[cfg(test)]
        self.runtime_prepare_probe("scope-selected-session", json!({"target_known":session.and_then(|session| self.session_target(session)).is_some()}));
        let mut target = session.and_then(|session| self.session_target(session)).ok_or_else(|| self.unverified())?;
        if session.is_some_and(|session| self.blocked.contains(session)) || self.protected_targets.contains(&target) {
            return Err(self.refusal());
        }
        #[cfg(test)]
        self.runtime_prepare_probe("inventory-read", json!({}));
        let left = saved_deadline.map(|deadline| deadline.saturating_duration_since(Instant::now())).unwrap_or(DOCUMENT_CHECK);
        if left.is_zero() { return Err(self.refusal()) }
        let membership: Vec<_> = if self.targets.get(&target).is_some_and(|info| info["type"] == "page") && session.is_some_and(|s| self.document_locked(s)) {
            self.remote_lock_members(&target).into_iter().map(|(id, owner)| {
                let absent = self.targets.check_absence(&id, &owner, &target);
                (id, owner, absent)
            }).collect()
        } else { Vec::new() };
        let inventory_epoch = (self.frame_epoch, self.page_scope_unknown, self.page_scope_epochs.get(&target).copied());
        let listed = self.raw_call("Target.getTargets", json!({"filter":[{}]}), None, left).map_err(|_| self.unverified())?;
        #[cfg(test)]
        self.runtime_prepare_probe("inventory-selected-presence", json!({"inventory_valid":listed.get("targetInfos").is_some_and(Value::is_array),"selected_present":listed.get("targetInfos").and_then(Value::as_array).is_some_and(|infos| infos.iter().any(|info| info.get("targetId").and_then(Value::as_str) == Some(&target)))}));
        let infos = listed.get("targetInfos").and_then(Value::as_array).ok_or_else(|| self.unverified())?;
        let mut selected = infos.iter().find(|info| info.get("targetId").and_then(Value::as_str) == Some(&target)).ok_or_else(|| self.unverified())?;
        if matches!(selected.get("type").and_then(Value::as_str), Some("worker" | "service_worker" | "shared_worker")) {
            if self.info_protected(selected) { return Err(self.refusal()) }
            target = selected.get("openerId").and_then(Value::as_str).filter(|owner| self.guards.contains_key(*owner)).ok_or_else(|| self.unverified())?.to_string();
            selected = infos.iter().find(|info| info.get("targetId").and_then(Value::as_str) == Some(&target)).ok_or_else(|| self.unverified())?;
            if self.info_protected(selected) || self.protected_targets.contains(&target) { return Err(self.unverified()) }
        }
        #[cfg(test)]
        self.runtime_prepare_probe("inventory-selected-type", json!({"page":selected.get("type").and_then(Value::as_str) == Some("page"),"iframe":selected.get("type").and_then(Value::as_str) == Some("iframe")}));
        if !matches!(selected.get("type").and_then(Value::as_str), Some("page" | "iframe")) { return Err(self.refusal()) }
        if self.info_protected(selected) || self.protected_targets.contains(&target) { return Err(self.refusal()) }
        if selected["type"] == "page" && inventory_epoch == (self.frame_epoch, self.page_scope_unknown, self.page_scope_epochs.get(&target).copied()) {
            self.note_unlisted_iframes(&target, infos);
        }
        let context = selected.get("browserContextId").cloned();
        let candidates: Vec<Value> = infos.iter().filter(|info| info.get("browserContextId") == context.as_ref()
            && matches!(info.get("type").and_then(Value::as_str), Some("page" | "iframe"))).cloned().collect();
        let epochs = self.page_scope_epochs.clone();
        let runtime_epochs = self.runtime_scope_epochs.clone();
        let guard = self.guards.get(&target).cloned();
        let unknown = self.page_scope_unknown;
        let deadline = saved_deadline.unwrap_or_else(|| Instant::now() + DOCUMENT_CHECK);
        #[cfg(test)]
        self.runtime_prepare_probe("inventory-completeness", json!({}));
        let frame_epoch = self.frame_epoch;
        let child_tree = if selected["type"] == "iframe" && session.and_then(|id| self.session_target(id)).as_ref() == Some(&target) {
            self.protected_top_child_tree(selected, &candidates, deadline)?
        } else { None };
        let isolated = child_tree.is_some();
        let (infos, mut trees) = self.page_scope_inventory(&target, selected, &candidates, deadline, selected_only, child_tree)?;
        if isolated && (frame_epoch != self.frame_epoch || epochs != self.page_scope_epochs || unknown != self.page_scope_unknown) { return Err(self.page_changed()) }
        #[cfg(test)]
        self.runtime_prepare_probe("inventory-uniqueness", json!({"within_limit":infos.len() <= MAX_TARGETS}));
        if infos.len() > MAX_TARGETS { return Err(self.refusal()) }
        let mut ids = BTreeSet::new();
        if infos.iter().any(|info| info.get("targetId").and_then(Value::as_str).is_none_or(|id| !ids.insert(id))) { return Err(self.refusal()) }
        for info in &infos {
            if let Some(id) = info.get("targetId").and_then(Value::as_str) {
                let raw = if isolated { candidates.iter().find(|candidate| candidate["targetId"] == id).unwrap_or(info) } else { info };
                self.targets.insert(id.to_string(), raw.clone());
            }
        }
        let mut nodes = BTreeMap::new();
        let mut roots = BTreeMap::new();
        let mut target_roots = BTreeMap::new();
        let mut iframe_roots = Vec::new();
        let mut protected_iframes = Vec::new();
        let mut ordinary_error_roots = BTreeMap::new();
        let mut extension_iframes = BTreeMap::new();
        for info in &infos {
            #[cfg(test)]
            self.runtime_prepare_probe("target-frame-placement", json!({"id_known":info.get("targetId").and_then(Value::as_str).is_some_and(frame_text_known),"url_present":info.get("url").is_some()}));
            let id = info.get("targetId").and_then(Value::as_str).filter(|id| frame_text_known(id)).ok_or_else(|| self.unverified())?;
            let url = info.get("url").and_then(Value::as_str).unwrap_or("");
            let iframe = info["type"] == "iframe" && !(isolated && id == target);
            let error_probe = self.guard.error_page_url(url) && self.guards.contains_key(id) && self.documents.get(id).is_some_and(|doc| !doc.previous);
            let protected = !error_probe && self.info_protected(info) || self.protected_targets.contains(id);
            if protected && !iframe { return Err(self.refusal()) }
            #[cfg(test)]
            self.runtime_prepare_probe("target-origin", json!({"protected":protected,"iframe":iframe}));
            if protected && iframe && frame_text_known(url) && self.guard.extension_frame(url) {
                let parent = info.get("parentFrameId").and_then(Value::as_str).filter(|id| frame_text_known(id)).ok_or_else(|| self.unverified())?;
                extension_iframes.insert(id.to_string(), parent.to_string());
                continue;
            }
            if protected {
                let parent = info["parentFrameId"].as_str().filter(|id| frame_text_known(id)).ok_or_else(|| self.unverified())?;
                nodes.entry(id.to_string()).or_insert_with(|| json!({"id":id,"parentId":parent}));
                iframe_roots.push(id.to_string());
                protected_iframes.push(id.to_string());
                continue;
            }
            #[cfg(test)]
            self.runtime_prepare_probe("renderer-frame-placement", json!({"tree_present":trees.contains_key(id),"iframe":iframe}));
            let mut tree = trees.remove(id).ok_or_else(|| self.unverified())?;
            let frame = tree.pointer_mut("/frameTree/frame").ok_or_else(|| self.unverified())?;
            let root = frame.get("id").and_then(Value::as_str).filter(|id| frame_text_known(id)).ok_or_else(|| self.unverified())?.to_string();
            if iframe {
                let parent = info.get("parentFrameId").and_then(Value::as_str).filter(|id| frame_text_known(id)).ok_or_else(|| self.unverified())?;
                if frame.get("parentId").is_some_and(|id| id.as_str() != Some(parent)) { return Err(self.refusal()) }
                frame["parentId"] = json!(parent);
                if self.guard.error_document(frame["url"].as_str().unwrap_or(""), frame["securityOrigin"].as_str().unwrap_or(""))
                    && frame["unreachableUrl"] == url && self.ordinary_unreachable(url)
                    && frame["loaderId"].as_str().is_some_and(frame_text_known) && self.frame_decisions.get(&root) != Some(&true) {
                    ordinary_error_roots.insert(root.clone(), (frame["loaderId"].as_str().unwrap().to_string(), url.to_string()));
                }
                iframe_roots.push(root.clone());
                if self.protected_targets.contains(id) { protected_iframes.push(root.clone()); }
            } else {
                if frame.get("parentId").is_some() || roots.insert(root.to_string(), id.to_string()).is_some() { return Err(self.refusal()) }
            }
            target_roots.insert(id.to_string(), root);
            #[cfg(test)]
            self.runtime_prepare_probe("renderer-nodes", json!({}));
            self.page_scope_nodes(tree.get("frameTree").unwrap(), None, &mut nodes).ok_or_else(|| self.unverified())?;
        }
        let owner = |id: &str| -> Option<String> {
            let mut current = id;
            let mut visited = BTreeSet::new();
            while visited.insert(current.to_string()) {
                if let Some(owner) = roots.get(current) { return Some(owner.clone()) }
                current = match extension_iframes.get(current) {
                    Some(parent) => parent.as_str(),
                    None => nodes.get(current)?.get("parentId")?.as_str()?,
                };
            }
            None
        };
        let inside_extension = |id: &str| -> bool {
            let mut current = nodes.get(id).and_then(|node| node.get("parentId")).and_then(Value::as_str);
            let mut visited = BTreeSet::new();
            while let Some(parent) = current {
                if extension_iframes.contains_key(parent) || !visited.insert(parent.to_string()) { return true }
                current = nodes.get(parent).and_then(|node| node.get("parentId")).and_then(Value::as_str);
            }
            false
        };
        #[cfg(test)]
        self.runtime_prepare_probe("iframe-ancestry", json!({}));
        for id in &iframe_roots { owner(id).ok_or_else(|| self.unverified())?; }
        let mut next_owners = BTreeMap::new();
        for id in nodes.keys() {
            if let Some(page) = owner(id) { next_owners.insert(id.clone(), page); }
        }
        for (target, root) in &target_roots {
            if let Some(page) = owner(root) { next_owners.insert(target.clone(), page); }
        }
        for info in &infos {
            let id = info.get("targetId").and_then(Value::as_str).unwrap();
            if info.get("type").and_then(Value::as_str) == Some("page") { next_owners.insert(id.to_string(), id.to_string()); }
        }
        let page = if selected.get("type").and_then(Value::as_str) == Some("page") { target.clone() } else { owner(target_roots.get(&target).map(String::as_str).unwrap_or(&target)).ok_or_else(|| self.unverified())? };
        #[cfg(test)]
        self.runtime_prepare_probe("protected-frame-placement", json!({"protected_present":protected_iframes.iter().any(|id| owner(id).as_deref() == Some(&page))}));
        if protected_iframes.iter().any(|id| owner(id).as_deref() == Some(&page)) { return Err(self.refusal()) }
        if nodes.keys().any(|id| owner(id).as_deref() == Some(&page) && inside_extension(id)) { return Err(self.refusal()) }
        let held: Vec<String> = extension_iframes.iter().filter(|(_, parent)| owner(parent).as_deref() == Some(&page)).map(|(id, _)| id.clone()).collect();
        #[cfg(test)]
        self.runtime_prepare_probe("root-placement", json!({}));
        let root = roots.iter().find(|(_, owner)| *owner == &page).map(|(id, _)| id).ok_or_else(|| self.unverified())?;
        #[cfg(test)]
        self.runtime_prepare_probe("frame-tree-join", json!({}));
        let tree = Self::page_scope_join(root, &nodes, &mut BTreeSet::new()).ok_or_else(|| self.unverified())?;
        let mut frames = BTreeMap::new();
        let epoch = epochs.get(&page).copied().unwrap_or(0);
        #[cfg(test)]
        self.runtime_prepare_probe("scope-stability", json!({"page_epoch_stable":epoch == self.page_scope_epochs.get(&page).copied().unwrap_or(0),"frame_epoch_stable":unknown == self.page_scope_unknown}));
        if epoch != self.page_scope_epochs.get(&page).copied().unwrap_or(0) || unknown != self.page_scope_unknown {
            if refresh_main && target == page && session.and_then(|session| self.session_target(session)).as_deref() == Some(page.as_str())
                && unknown == self.page_scope_unknown && runtime_epochs.get(&page).copied().unwrap_or(0) == self.runtime_scope_epochs.get(&page).copied().unwrap_or(0)
                && guard.is_some() && guard.as_ref() == self.guards.get(&page) && !self.protected_targets.contains(&page)
                && session.is_some_and(|session| !self.blocked.contains(session)) {
                return self.page_scope_state(session, false, selected_only, Some(deadline));
            }
            return Err(self.page_changed());
        }
        if !self.place_frames_for(&tree, &mut frames, true, None, selected_only, &ordinary_error_roots) {
            #[cfg(test)]
            self.runtime_prepare_frames(&tree, &frames);
            return Err(self.document_refusal());
        }
        #[cfg(test)]
        self.runtime_prepare_probe("frame-origin", json!({}));
        if frames.iter().any(|(id, frame)| {
                let ordinary_error = self.guard.error_document(&frame[1], &frame[2]) && !self.unverified_error(&frame[1], &frame[3])
                    && if frame[4].is_empty() { self.documents.get(&page).is_some_and(|doc| !doc.previous) } else { self.ordinary_child_error(id, &frame[0], &frame[3], &ordinary_error_roots) };
                !ordinary_error && (self.guard.url(&frame[1]) || self.guard.url(&frame[2]))
            }) { return Err(self.refusal()) }
        if !membership.is_empty() && !isolated && page == target && held.is_empty() && !frames.values().any(|frame| self.unproven_child(frame))
            && guard.is_some() && guard.as_ref() == self.guards.get(&page) && !self.unchecked_document(&page)
            && inventory_epoch == (self.frame_epoch, self.page_scope_unknown, self.page_scope_epochs.get(&page).copied()) {
            if let Some(live) = listed["targetInfos"].as_array().and_then(|infos| infos.iter().map(|info| info["targetId"].as_str().filter(|id| frame_text_known(id))).collect::<Option<BTreeSet<_>>>()) {
                for (id, owner, absent) in membership {
                    absent.set(!nodes.contains_key(&id) && !nodes.contains_key(&owner) && !live.contains(id.as_str()) && !live.contains(owner.as_str()));
                }
            }
        }
        if !isolated {
            for (id, owner_page) in next_owners { self.page_scope_owners.insert(id, owner_page); }
        }
        for (target, root) in &target_roots {
            self.note_iframe_own_frame(target, root);
            self.note_iframe_own_frame(target, target);
        }
        if held.is_empty() { self.extension_frames.remove(&page); } else { self.extension_frames.insert(page.clone(), held); }
        if !isolated {
            for (id, evidence) in &frames {
                self.record_tree_frame(id, &evidence[1], &evidence[2]);
                self.note_parent(id, &evidence[4]);
            }
        }
        if let Some(watch) = &mut self.snapshot_navigation { watch.observe(&page, root, &frames); }
        let proof = (page.clone(), epoch, unknown);
        let state = DocumentState { frames, worker:None, scope:None, epoch:self.document_epochs.get(&page).copied().unwrap_or(0), page_scope:Some(proof.clone()), runtime_scope_epoch:None };
        if selected_only && state.frames.values().any(|frame| self.unproven_child(frame)) {
            self.cached_documents.remove(&target);
            self.cached_documents.remove(&page);
            if self.document_paused(&target) { return Err(self.unverified()) }
        } else if !isolated && target == page && !self.document_paused(&page) {
            for (id, evidence) in &state.frames {
                if !ordinary_error_roots.contains_key(id) { self.frame_decisions.insert(id.clone(), false); }
                if !evidence[0].is_empty() { self.document_versions.insert((page.clone(), id.clone()), evidence[0].clone()); }
            }
            let mut cached = state.clone();
            cached.page_scope = None;
            self.cached_documents.insert(page, cached);
        }
        #[cfg(test)]
        self.runtime_prepare_probe("page-proof-complete", json!({"paused":self.document_paused(&proof.0)}));
        Ok((proof, state))
    }

    fn page_scope_pending_page(&self, info: &Value) -> bool {
        let id = info.get("targetId").and_then(Value::as_str).unwrap_or("");
        info.get("type").and_then(Value::as_str) == Some("page") && info.get("url").and_then(Value::as_str) == Some("")
            && self.guards.contains_key(id) && !self.protected_targets.contains(id)
            && self.documents.get(id).is_some_and(|doc| !doc.previous && frame_text_known(&doc.url) && !self.guard.url(&doc.url))
            && !self.info_protected(info)
    }

    fn protected_top_child_tree(&mut self, selected: &Value, candidates: &[Value], deadline: Instant) -> Result<Option<Value>, String> {
        let mut chain = Vec::new();
        let mut current = selected;
        let mut seen = BTreeSet::new();
        while current["type"] == "iframe" {
            if !seen.insert(current["targetId"].as_str().ok_or_else(|| self.unverified())?) || seen.len() > MAX_TARGETS { return Err(self.unverified()) }
            chain.push(current);
            let parent = current["parentId"].as_str().or_else(|| {
                let frame = current["parentFrameId"].as_str()?;
                Some(self.iframe_own_frames.get(frame).map(String::as_str).unwrap_or(frame))
            });
            let mut matches = candidates.iter().filter(|info| info["targetId"].as_str() == parent && parent.is_some());
            let Some(next) = matches.next() else { return Ok(None) };
            if matches.next().is_some() { return Err(self.unverified()) }
            current = next;
        }
        if current["type"] != "page" || !(self.target_own_protected(current) || self.guard.inheriting(current["url"].as_str().unwrap_or(""))) { return Ok(None) }
        let target = current["targetId"].as_str().ok_or_else(|| self.unverified())?;
        let mut tree = self.page_scope_tree(target, deadline)?;
        let frame = &tree["frameTree"]["frame"];
        if frame.get("parentId").is_some() || frame.get("unreachableUrl").is_some_and(|v| v != "")
            || !frame["securityOrigin"].as_str().and_then(bare_origin).is_some_and(|origin| self.guard.url(&origin))
            || self.guard.error_page_url(frame["url"].as_str().unwrap_or("")) { return Ok(None) }
        for child in chain.into_iter().rev() {
            let mut parent_nodes = BTreeMap::new();
            self.page_scope_nodes(&tree["frameTree"], None, &mut parent_nodes).ok_or_else(|| self.unverified())?;
            if self.guard.extension_frame(child["url"].as_str().unwrap_or("")) { return Err(self.refusal()) }
            let id = child["targetId"].as_str().ok_or_else(|| self.unverified())?;
            tree = self.page_scope_tree(id, deadline)?;
            let parent = tree.pointer("/frameTree/frame/parentId").and_then(Value::as_str);
            let listed = child["parentFrameId"].as_str();
            if parent.zip(listed).is_some_and(|(a, b)| a != b) || parent.or(listed).is_some_and(|id| !parent_nodes.contains_key(id))
                || parent.or(listed).is_none() && child["parentId"].as_str().is_none() { return Err(self.unverified()) }
        }
        Ok(Some(tree))
    }

    fn page_scope_inventory(&mut self, selected: &str, selected_info: &Value, candidates: &[Value], deadline: Instant, selected_only: bool, mut child_tree: Option<Value>) -> Result<(Vec<Value>, BTreeMap<String, Value>), String> {
        let isolated = child_tree.is_some();
        let pages = candidates.iter().filter(|info| if isolated { info["targetId"] == selected } else { info["type"] == "page" && (selected_info["type"] == "iframe" || info["targetId"] == selected) });
        let mut found = None;
        for page in pages {
            let id = page.get("targetId").and_then(Value::as_str).ok_or_else(|| self.unverified())?;
            #[cfg(test)]
            self.runtime_prepare_probe("inventory-page-admission", json!({
                "url_known":page.get("url").and_then(Value::as_str).is_some_and(frame_text_known),
                "pending_admitted":self.page_scope_pending_page(page),"info_protected":self.info_protected(page),
                "target_protected":self.protected_targets.contains(id),"guard_present":self.guards.contains_key(id),
                "document_known":self.documents.contains_key(id),"previous_protected":self.documents.get(id).is_some_and(|doc| doc.previous)}));
            if (page.get("url").and_then(Value::as_str).is_none_or(|url| !frame_text_known(url)) && !self.page_scope_pending_page(page)) || self.info_protected(page) || self.protected_targets.contains(id) { continue }
            let mut tree = match child_tree.take() { Some(tree) => tree, None => self.page_scope_tree(id, deadline)? };
            if isolated {
                let frame = &mut tree["frameTree"]["frame"];
                if self.frame_node_protected(frame) || frame["parentId"].as_str().zip(page["parentFrameId"].as_str()).is_some_and(|(actual, expected)| actual != expected) { return Err(self.refusal()) }
                if frame["url"] == "about:srcdoc" && matches!(frame["securityOrigin"].as_str(), Some("://" | "null")) {
                    let confirmed = self.guards.get(id).is_some_and(|session| self.opaque_srcdoc_context(session, frame));
                    if !confirmed { return Err(self.unverified()) }
                    frame["securityOrigin"] = json!("://");
                }
                frame.as_object_mut().ok_or_else(|| self.unverified())?.remove("parentId");
            }
            let root = tree.get("frameTree").ok_or_else(|| self.unverified())?;
            #[cfg(test)]
            self.runtime_prepare_probe("inventory-root-placement", json!({"parent_present":root.pointer("/frame/parentId").is_some()}));
            if root.pointer("/frame/parentId").is_some() { return Err(self.refusal()) }
            let mut nodes = BTreeMap::new();
            #[cfg(test)]
            self.runtime_prepare_probe("inventory-nodes", json!({}));
            self.page_scope_nodes(root, None, &mut nodes).ok_or_else(|| self.unverified())?;
            let mut infos = vec![page.clone()];
            let mut trees = BTreeMap::from([(id.to_string(), tree)]);
            let mut pending = candidates.iter().filter(|info| info["type"] == "iframe" && !(isolated && info["targetId"] == selected)).cloned().collect::<Vec<_>>();
            loop {
                let from = infos.len();
                let mut remaining = Vec::new();
                for mut info in pending {
                    if isolated && info.get("parentFrameId").is_none() {
                        if let Some(root) = info["parentId"].as_str().and_then(|owner| trees.get(owner)).and_then(|tree| tree.pointer("/frameTree/frame/id")) {
                            info["parentFrameId"] = root.clone();
                        }
                    }
                    let target = info.get("targetId").and_then(Value::as_str).ok_or_else(|| self.unverified())?;
                    let parent = info.get("parentFrameId").and_then(Value::as_str);
                    if parent.is_none_or(|parent| !nodes.contains_key(parent)) { remaining.push(info); continue }
                    let parent = parent.unwrap();
                    if !selected_only && !info["url"].as_str().is_some_and(frame_text_known) { return Err(self.unverified()) }
                    if self.info_protected(&info) || self.protected_targets.contains(target) {
                        nodes.entry(target.to_string()).or_insert_with(|| json!({"id":target,"parentId":parent}));
                    } else {
                        let mut tree = self.page_scope_tree(target, deadline)?;
                        let frame = tree.pointer_mut("/frameTree/frame").ok_or_else(|| self.unverified())?;
                        if frame.get("parentId").is_some_and(|id| id.as_str() != Some(parent)) { return Err(self.refusal()) }
                        frame["parentId"] = json!(parent);
                        self.page_scope_nodes(&tree["frameTree"], Some(parent), &mut nodes).ok_or_else(|| self.unverified())?;
                        trees.insert(target.to_string(), tree);
                    }
                    infos.push(info);
                    if infos.len() > MAX_TARGETS { return Err(self.refusal()) }
                }
                pending = remaining;
                if infos.len() == from { break }
            }
            #[cfg(test)]
            self.runtime_prepare_probe("inventory-unplaced-frames", json!({"unplaced_owned":pending.iter().any(|info| info.get("targetId").and_then(Value::as_str).is_some_and(|target| nodes.contains_key(target) || self.page_scope_owner(target).as_deref() == Some(id)))}));
            if pending.iter().any(|info| info.get("targetId").and_then(Value::as_str).is_some_and(|target| nodes.contains_key(target) || self.page_scope_owner(target).as_deref() == Some(id))
                || isolated && info["parentId"].as_str().is_some_and(|parent| infos.iter().any(|included| included["targetId"] == parent))) { return Err(self.refusal()) }
            if id == selected || infos.iter().any(|info| info.get("targetId").and_then(Value::as_str) == Some(selected)) {
                if found.is_some() { return Err(self.refusal()) }
                found = Some((infos, trees));
            }
        }
        #[cfg(test)]
        self.runtime_prepare_probe("inventory-complete", json!({"selected_found":found.is_some()}));
        found.ok_or_else(|| self.unverified())
    }

    fn page_scope_tree(&mut self, target: &str, deadline: Instant) -> Result<Value, String> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() { return Err(self.refusal()) }
        #[cfg(test)]
        self.runtime_prepare_probe("renderer-proof-session", json!({"guard_present":self.guards.contains_key(target),"metadata_session_present":self.page_scope_sessions.contains_key(target)}));
        let session = match self.guards.get(target).or_else(|| self.page_scope_sessions.get(target)).cloned() {
            Some(session) => session,
            None => {
                self.guarding.insert(target.to_string());
                let attached = self.raw_call("Target.attachToTarget", json!({"targetId":target,"flatten":true}), None, left);
                self.guarding.remove(target);
                let result = attached.map_err(|_| self.unverified())?;
                let session = result.get("sessionId").and_then(Value::as_str).filter(|id| !id.is_empty()).ok_or_else(|| self.unverified())?.to_string();
                self.guard_sessions.insert(session.clone());
                self.session_targets.insert(session.clone(), target.to_string());
                self.page_scope_sessions.insert(target.to_string(), session.clone());
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() || self.raw_call("Page.enable", json!({}), Some(&session), left).is_err() {
                    self.page_scope_sessions.remove(target);
                    let _ = self.send("Target.detachFromTarget", json!({"sessionId":session}), None);
                    return Err(self.refusal());
                }
                session
            }
        };
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() { return Err(self.refusal()) }
        #[cfg(test)]
        self.runtime_prepare_probe("renderer-frame-read", json!({"budget_remaining":!left.is_zero()}));
        let page = self.page_scope_owner(target).unwrap_or_else(|| target.to_string());
        let epoch = self.page_scope_epochs.get(&page).copied().unwrap_or(0);
        let mut tree = match self.raw_call("Page.getFrameTree", json!({}), Some(&session), left) {
            Ok(tree) => tree,
            Err(error) => {
                if self.page_scope_epochs.get(&page).copied().unwrap_or(0) != epoch {
                    return Err(self.page_changed());
                }
                return Err(if error == self.refusal() { error } else { self.unverified() });
            }
        };
        self.verify_document_order(&tree, Some(&session))?;
        #[cfg(test)]
        self.runtime_prepare_probe("renderer-frame-versions", json!({}));
        let inherited = self.page_scope_versions(target, &tree)?;
        let root = &tree["frameTree"]["frame"];
        let opaque_srcdoc = root["url"] == "about:srcdoc" && matches!(root["securityOrigin"].as_str(), Some("://" | "null"))
            && self.targets.get(target).is_some_and(|info| info["type"] == "iframe") && !self.opaque_srcdoc_context(&session, root);
        if inherited || opaque_srcdoc {
            #[cfg(test)]
            self.runtime_prepare_probe("inherited-origin-replay", json!({}));
            self.context_proofs.retain(|(owner, _), _| owner != &session);
            for method in ["Runtime.disable", "Runtime.enable"] {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() { return Err(self.refusal()) }
                if self.raw_call(method, json!({}), Some(&session), left).is_err() {
                    if self.protected_targets.contains(target) { return Ok(tree) }
                    return Err(self.refusal());
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() { return Err(self.refusal()) }
            let epoch = self.page_scope_epochs.get(&page).copied().unwrap_or(0);
            tree = match self.raw_call("Page.getFrameTree", json!({}), Some(&session), left) {
                Ok(tree) => tree,
                Err(_) => {
                    if self.page_scope_epochs.get(&page).copied().unwrap_or(0) != epoch {
                        return Err(self.page_changed());
                    }
                    return Err(self.unverified());
                }
            };
            self.verify_document_order(&tree, Some(&session))?;
        }
        Ok(tree)
    }

    fn page_scope_nodes(&self, node: &Value, parent: Option<&str>, nodes: &mut BTreeMap<String, Value>) -> Option<()> {
        let frame = node.get("frame")?;
        let id = frame.get("id")?.as_str().filter(|id| frame_text_known(id))?;
        if nodes.len() >= MAX_FRAMES || parent.is_some_and(|parent| frame.get("parentId").is_some_and(|id| id.as_str() != Some(parent))) { return None }
        let mut frame = frame.clone();
        if let Some(parent) = parent { frame["parentId"] = json!(parent); }
        if let Some(previous) = nodes.get(id) {
            if previous.get("parentId") != frame.get("parentId") || self.frame_node_protected(previous) && !self.frame_node_protected(&frame) { return None }
        }
        nodes.insert(id.to_string(), frame);
        if let Some(children) = node.get("childFrames") {
            for child in children.as_array()? { self.page_scope_nodes(child, Some(id), nodes)?; }
        }
        Some(())
    }

    fn page_scope_join(id: &str, nodes: &BTreeMap<String, Value>, visited: &mut BTreeSet<String>) -> Option<Value> {
        if !visited.insert(id.to_string()) { return None }
        let frame = nodes.get(id)?;
        let mut children = Vec::new();
        for (child, frame) in nodes {
            if frame.get("parentId").and_then(Value::as_str) == Some(id) { children.push(Self::page_scope_join(child, nodes, visited)?); }
        }
        Some(json!({"frame":frame,"childFrames":children}))
    }

    fn opaque_srcdoc_context(&self, session: &str, frame: &Value) -> bool {
        self.context_proofs.iter().any(|((owner, _), proof)| owner == session && proof.default && frame["id"] == proof.frame
            && proof.loader.as_deref().is_some_and(|loader| !loader.is_empty() && frame["loaderId"] == loader) && matches!(proof.origin.as_str(), "null" | "://"))
    }

    fn page_scope_versions(&mut self, target: &str, tree: &Value) -> Result<bool, String> {
        let root = tree.get("frameTree").ok_or_else(|| self.unverified())?;
        let mut queue = vec![(root, false)];
        let mut inherited = false;
        let mut count = 0;
        while let Some((node, child)) = queue.pop() {
            count += 1;
            if count > MAX_FRAMES { return Err(self.refusal()) }
            let frame = node.get("frame").ok_or_else(|| self.unverified())?;
            let id = frame.get("id").and_then(Value::as_str).ok_or_else(|| self.unverified())?;
            if let Some(loader) = frame.get("loaderId").and_then(Value::as_str) {
                self.document_versions.insert((target.to_string(), id.to_string()), loader.to_string());
            }
            inherited |= (child || frame.get("parentId").is_some()) && frame.get("securityOrigin").and_then(Value::as_str) == Some("://")
                && self.guard.inheriting(frame.get("url").and_then(Value::as_str).unwrap_or("")) && self.page_scope_origin(frame).is_none();
            if let Some(children) = node.get("childFrames") {
                for child in children.as_array().ok_or_else(|| self.unverified())? { queue.push((child, true)); }
            }
        }
        Ok(inherited)
    }

    pub(super) fn page_scope_origin<'a>(&'a self, frame: &Value) -> Option<&'a str> {
        if frame.get("securityOrigin").and_then(Value::as_str) != Some("://")
            || !self.guard.inheriting(frame.get("url").and_then(Value::as_str).unwrap_or("")) { return None }
        let id = frame.get("id")?.as_str()?;
        let loader = frame.get("loaderId")?.as_str()?;
        self.context_proofs.iter().find(|((session, _), proof)| {
            self.guard_sessions.contains(session) && proof.default && proof.frame == id && proof.loader.as_deref() == Some(loader)
                && frame_text_known(&proof.origin)
        }).map(|(_, proof)| proof.origin.as_str())
    }

    pub(super) fn page_scope_owner(&self, id: &str) -> Option<String> {
        let mut current = id;
        let mut visited = BTreeSet::new();
        while visited.insert(current.to_string()) && visited.len() <= MAX_FRAMES {
            if let Some(page) = self.page_scope_owners.get(current) { return Some(page.clone()) }
            if let Some(info) = self.targets.get(current) {
                if info.get("type").and_then(Value::as_str) == Some("page") { return Some(current.to_string()) }
                if let Some(parent) = info.get("parentFrameId").and_then(Value::as_str) { current = parent; continue; }
            }
            current = self.frame_parents.get(current)?;
        }
        None
    }

    pub(super) fn page_scope_changed(&mut self, method: &str, params: &Value, session: Option<&str>) {
        let mut pages = BTreeSet::new();
        if matches!(method, "Page.frameNavigated" | "Page.frameAttached" | "Page.frameDetached" | "Page.navigatedWithinDocument") {
            if method == "Page.frameNavigated" {
                let frame = &params["frame"];
                let id = frame.get("id").and_then(Value::as_str).unwrap_or("");
                if self.frames.get(id).is_some_and(|known| known.first() == frame.get("url").and_then(Value::as_str).map(String::from).as_ref()
                    && known.get(1) == frame.get("securityOrigin").and_then(Value::as_str).map(String::from).as_ref())
                    && session.and_then(|session| self.session_target(session)).is_some_and(|target| self.document_versions.get(&(target, id.to_string())).map(String::as_str) == frame.get("loaderId").and_then(Value::as_str)) { return }
            }
            if let Some(page) = session.and_then(|session| self.session_target(session)).and_then(|target| self.page_scope_owner(&target)) { pages.insert(page); }
        } else if matches!(method, "Target.targetCreated" | "Target.targetInfoChanged" | "Target.targetDestroyed") {
            let info = params.get("targetInfo");
            let id = info.and_then(|info| info.get("targetId")).or_else(|| params.get("targetId")).and_then(Value::as_str).unwrap_or("");
            let previous = self.targets.get(id);
            if info.or(previous).and_then(|info| info.get("type")).and_then(Value::as_str) != Some("iframe") { return }
            if info.is_some_and(|info| previous.is_some_and(|previous| ["url", "parentFrameId", "parentId"].iter().all(|key| previous.get(*key) == info.get(*key)))) { return }
            if let Some(page) = self.page_scope_owner(id) { pages.insert(page); }
            if let Some(page) = info.and_then(|info| info.get("parentFrameId")).and_then(Value::as_str).and_then(|parent| self.page_scope_owner(parent)) { pages.insert(page); }
            if pages.is_empty() && method == "Target.targetInfoChanged" && info.is_some_and(|info| previous.is_some_and(|previous| {
                info.get("parentFrameId").and_then(Value::as_str).is_some_and(frame_text_known) && previous.get("parentFrameId") == info.get("parentFrameId")
            })) { return }
        } else { return }
        if pages.is_empty() { self.page_scope_unknown += 1; }
        for page in pages {
            let frame = params.pointer("/frame/id").or_else(|| params.get("frameId")).and_then(Value::as_str);
            let main_navigation = matches!(method, "Page.frameNavigated" | "Page.navigatedWithinDocument") && self.documents.get(&page).is_some_and(|doc| frame == Some(doc.frame_id.as_str()));
            if !main_navigation { *self.runtime_scope_epochs.entry(page.clone()).or_default() += 1; }
            *self.page_scope_epochs.entry(page).or_default() += 1;
        }
    }
}
