use super::*;
use slicc_browsers::engine::{
    Command, DispatchFacts, FrameContext, MeasuredFrame, MeasuredPage, MeasuredReply, Observation, OriginRead,
    PageFrame, Projection, Reply,
};

impl Cdp {
    pub(super) fn observe_failed_root(&mut self, event: &Value) {
        use slicc_browsers::engine::FailedNavigation;
        let Some(s) = event["sessionId"].as_str().filter(|s| self.guard_sessions.contains(*s)) else { return };
        let p = &event["params"];
        match event["method"].as_str() {
            Some("Page.frameNavigated") if p["frame"].get("parentId").is_none() => {
                self.failed_roots.remove(s);
                let f = &p["frame"];
                let Some(target_id) = self.session_target(s).filter(|t| self.guards.get(t).is_some_and(|g| g == s)) else { return };
                let (Some(frame), Some(loader), Some(failed)) = (f["id"].as_str(), f["loaderId"].as_str(), f["unreachableUrl"].as_str()) else { return };
                let record = FailedNavigation { target_id, frame_id:frame.into(), loader_id:loader.into(), failed_url:failed.into() };
                if self.guard.engine().is_some_and(|e| e.verify_error_root(&record.target_id, f, &record)) { self.failed_roots.insert(s.into(), record); }
            }
            Some("Page.documentOpened") if p["frame"].get("parentId").is_none() => {
                if self.failed_roots.get(s).is_some_and(|r| !self.guard.engine().is_some_and(|e| e.verify_error_root(&r.target_id, &p["frame"], r))) { self.failed_roots.remove(s); }
            }
            Some("Page.frameDetached") if self.failed_roots.get(s).is_some_and(|r| p["frameId"] == r.frame_id) => { self.failed_roots.remove(s); }
            Some("Inspector.targetCrashed") => { self.failed_roots.remove(s); }
            _ => {}
        }
    }

    pub(super) fn needs_tree_projection(&self, session: &str, result: &Value) -> bool {
        self.document_locked(session) || self.sealed_frame(&result["frameTree"]["frame"], false).is_some()
    }

    fn measured_tree(&self, tree: &Value, target: &str) -> Option<(MeasuredPage, bool)> {
        let mut page = MeasuredPage::default();
        let mut protected = Vec::new();
        let mut nodes = vec![(tree.get("frameTree")?, None)];
        while let Some((node, parent)) = nodes.pop() {
            let raw = node.get("frame")?;
            let id = raw["id"].as_str().filter(|s| frame_text_known(s))?;
            let loader = raw["loaderId"].as_str().filter(|s| frame_text_known(s))?;
            if page.frames.len() >= 4096 || raw.get("parentId").map(Value::as_str) != parent.map(Some) {
                return None;
            }
            if ["securityOrigin", "unreachableUrl"]
                .iter()
                .any(|key| raw.get(key).is_some_and(|v| !v.is_string()))
            {
                return None;
            }
            if self.frame_in_tree_protected(raw, parent.is_some()) {
                protected.push(id);
            }
            let url = raw["url"].as_str()?;
            let mut frame = PageFrame::new(id, url);
            frame.parent_id = parent.map(str::to_owned);
            frame.loader_id = Some(loader.into());
            frame.security_origin = raw.get("securityOrigin").and_then(Value::as_str).map(str::to_owned);
            frame.unreachable_url = raw.get("unreachableUrl").and_then(Value::as_str).map(str::to_owned);
            let context = self
                .context_proofs
                .values()
                .filter(|p| p.default && p.frame == id && p.loader.as_deref() == Some(loader))
                .max_by_key(|p| self.guard.url(&p.origin));
            frame.default_context = context.map(|p| FrameContext {
                frame_id: id.into(),
                loader_id: loader.into(),
                origin: p.origin.clone(),
            });
            if let Some(root) = self.observed_frame_root(raw) {
                frame.security_origin = Some(root.origin.clone());
            }
            let owner = if parent.is_none() {
                target
            } else {
                self.iframe_own_frames.get(id).map(String::as_str).unwrap_or(id)
            };
            let mut measured = MeasuredFrame::from(frame);
            if self.failed_origin_reads.contains(owner) {
                measured.origin_read = OriginRead::Failed;
            }
            page.frames.push(measured);
            if let Some(children) = node.get("childFrames") {
                nodes.extend(children.as_array()?.iter().map(|child| (child, Some(id))));
            }
        }
        let measured = self.guard.engine()?.measured_page(&page).ok()?;
        if protected
            .iter()
            .any(|id| !measured.frames.get(*id).is_some_and(|f| f.sealed || f.frame.protected))
        {
            return None;
        }
        Some((page, measured.mixed))
    }

    pub(super) fn tree_proof(
        &mut self,
        method: &str,
        params: &Value,
        session: &str,
    ) -> Result<(DispatchFacts, Observation), String> {
        let stamp = self.document_stamp(session).ok_or_else(|| self.refusal())?;
        let target = &stamp.target;
        let private = self.guards.get(target).cloned().ok_or_else(|| self.refusal())?;
        if !self.guard.projected_tree_read(method)
            || self.targets.get(target).is_none_or(|info| info["type"] != "page")
            || session == private
            || self.guard_sessions.contains(session)
            || self.blocked.contains(session)
            || self.protected_targets.contains(target)
            || self.abandoned.contains(target)
            || self.session_target(&private).as_ref() != Some(target)
        {
            return Err(self.refusal());
        }
        let epoch = self.frame_epoch;
        let mut tree = self
            .raw_exchange("Page.getFrameTree", json!({}), Some(&private), DOCUMENT_CHECK, false)
            .map_err(|err| if transport_error(&err) { err } else { self.refusal() })?;
        let root = &tree["frameTree"]["frame"];
        let identity = document_order::root_loader(root).ok_or_else(|| self.refusal())?;
        if self.frame_epoch != epoch
            || self.document_stamp(session).as_ref() != Some(&stamp)
            || self.guards.get(target) != Some(&private)
            || self.session_target(&private).as_ref() != Some(target)
            || self.blocked.contains(session)
            || self.protected_targets.contains(target)
            || self.abandoned.contains(target)
            || self.targets.get(target).is_none_or(|info| info["type"] != "page")
            || self.frame_node_protected(root)
            || stamp.root.as_ref().is_some_and(|r| r != &identity)
        {
            return Err(self.refusal());
        }
        if let Some(commit) = self.failed_roots.get(&private) {
            if !self.guard.engine().is_some_and(|e| e.verify_error_root(target, root, commit)) { return Err(self.refusal()) }
            tree["frameTree"]["frame"]["unreachableUrl"] = json!(commit.failed_url);
        } else if self.guard.error_page_url(root["url"].as_str().unwrap_or("")) {
            return Err(self.refusal());
        }
        let (mut page, mixed) = self.measured_tree(&tree, target).ok_or_else(|| self.refusal())?;
        let locked = self.document_locked(session);
        let revision = serde_json::to_string(&(
            target,
            private,
            stamp.lifetime,
            stamp.epoch,
            stamp.seal_epoch,
            epoch,
            locked,
            &page.frames,
        ))
        .map_err(|_| self.refusal())?;
        page.revision = Some(revision.clone());
        let addressed = json!({"documentLocked":locked,"visibility":"public","level":"page","sessionId":session,"revision":revision,
            "boundFrames":[identity.0],"frame":{"sessionId":session,"revision":revision,"frameId":identity.0,"loaderId":identity.1}});
        let facts = DispatchFacts {
            method: method.into(),
            params: params.clone(),
            page,
            addressed,
            context: Value::Null,
        };
        if !matches!(
            self.guard.engine().and_then(|e| e.command(&facts).ok()),
            Some(Command::Allow {
                reply_filter: Some("frameTree")
            })
        ) {
            return Err(self.refusal());
        }
        Ok((facts, Observation { revision, mixed }))
    }

    pub(super) fn projected_tree_call(&mut self, method: &str, params: &Value, session: &str, timeout: Duration) -> Result<Value, String> {
        let (_, observed) = self.tree_proof(method, params, session)?;
        let wire = self.exchange_envelope(method, params.clone(), Some(session), timeout, false)?;
        self.project_tree_reply(method, params, session, wire, observed)
    }

    pub(super) fn project_tree_reply(
        &mut self,
        method: &str,
        params: &Value,
        session: &str,
        mut wire: Value,
        observed: Observation,
    ) -> Result<Value, String> {
        let (fresh, current) = self.tree_proof(method, params, session)?;
        if current.revision != observed.revision || current.mixed != observed.mixed { return Err(self.refusal()) }
        let result = wire.get_mut("result").map(Value::take).unwrap_or(Value::Null);
        if result.pointer("/frameTree/frame").is_some_and(|frame| self.frame_node_protected(frame)) {
            return Err(self.latch_frame_carrier_session(Some(session)));
        }
        let facts = MeasuredReply {
            method: fresh.method,
            params: fresh.params,
            page: fresh.page,
            addressed: fresh.addressed,
            result,
            backend_error: wire.get_mut("error").map(Value::take),
            observed: Some(observed),
            ..Default::default()
        };
        match self.guard.engine().and_then(|engine| engine.project_reply(facts).ok()) {
            Some(Projection::Reply(Reply::Result { mut result })) => {
                shield::redact_strings(&self.guard, &mut result);
                Ok(result)
            }
            _ => Err(self.refusal()),
        }
    }
}
