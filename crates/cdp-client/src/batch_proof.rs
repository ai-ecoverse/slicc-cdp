use super::*;

pub(super) struct BatchProof {
    pub(super) checks: Vec<(String, DocumentState)>,
    pub(super) source: ReplySource,
    event_mark: Option<usize>,
    extension_frames: Option<Vec<String>>,
    child_epoch: Option<u64>,
}

impl Cdp {
    pub(super) fn batch_proof(&self, session: Option<&str>, checks: Vec<(String, DocumentState)>) -> BatchProof {
        let page = checks.first().and_then(|(_, state)| state.page_scope.as_ref()).map(|(page, _, _)| page);
        let extension_frames = page.and_then(|page| self.extension_frames.get(page)).cloned();
        let child_epoch = page.and_then(|page| self.runtime_scope_epochs.get(page)).copied();
        BatchProof { checks, source:self.reply_document(session), event_mark:self.pending_events.is_empty().then_some(self.events.len()), extension_frames, child_epoch }
    }

    pub(super) fn batch_page_changed(&self, session: Option<&str>, opening: &BatchProof, target: &str, state: &DocumentState) -> bool {
        let [(id, before)] = opening.checks.as_slice() else { return false };
        let Some(((page, _, unknown), (now, _, current_unknown))) = before.page_scope.as_ref().zip(state.page_scope.as_ref()) else { return false };
        let ReplySource::Document(start) = &opening.source else { return false };
        if id != target || page != target || now != page || unknown != current_unknown || start.target != target { return false }
        if opening.extension_frames.as_ref() != self.extension_frames.get(page) { return false }
        match self.reply_document(session) {
            ReplySource::Document(end) if start.same_route(&end) => {
                let frames_changed = before.frames.len() != state.frames.len() || before.frames.iter().any(|(id, old)| {
                    state.frames.get(id).is_none_or(|new| old[1] != new[1] || frame_text_known(&old[0]) && frame_text_known(&new[0]) && old[0] != new[0])
                });
                frames_changed || opening.event_mark.is_some_and(|mark| self.ordinary_root_move_since(mark, session, before))
            }
            ReplySource::PendingOrdinaryNavigation(end) => start.same_route(&end),
            _ => false,
        }
    }

    fn ordinary_root_move_since(&self, mark: usize, session: Option<&str>, before: &DocumentState) -> bool {
        let Some((id, root)) = before.frames.iter().find(|(_, frame)| frame[4].is_empty()) else { return false };
        self.events.get(mark..).unwrap_or_default().iter().any(|event| {
            if event["sessionId"].as_str() != session { return false }
            let params = &event["params"];
            match event["method"].as_str() {
                Some("Page.navigatedWithinDocument") => params["frameId"] == *id && params["url"].as_str().is_some_and(|url| {
                    self.ordinary_http_document_url(url) && url != root[1] && bare_origin(url) == bare_origin(&root[1])
                }),
                Some("Page.frameNavigated") => {
                    let f = &params["frame"];
                    f["id"] == *id && f.get("parentId").is_none() && f.get("unreachableUrl").is_none_or(|u| u == "")
                        && f["loaderId"].as_str().is_some_and(|loader| frame_text_known(loader) && loader != root[0])
                        && f["url"].as_str().is_some_and(|url| self.ordinary_http_document_url(url) && bare_origin(url).as_deref() == f["securityOrigin"].as_str())
                }
                _ => false,
            }
        })
    }

    fn ordinary_root_commit_observed(&self, target: &str) -> bool {
        let Some(guard) = self.guards.get(target) else { return false };
        let Some(doc) = self.documents.get(target) else { return false };
        if doc.navigating || doc.previous || doc.probed || !doc.unreachable_url.is_empty() || !frame_text_known(&doc.loader_id)
            || !self.ordinary_http_document_url(&doc.url) || bare_origin(&doc.url).as_deref() != Some(doc.origin.as_str())
            || !self.targets.get(target).and_then(|info| info["url"].as_str()).is_some_and(|url| self.ordinary_http_document_url(url)) { return false }
        let Some(observed) = self.unchecked_documents.get(&(target.into(), guard.clone(), doc.frame_id.clone())) else { return false };
        let frame = &observed.frame;
        frame.get("parentId").is_none() && frame["loaderId"] == doc.loader_id && frame["securityOrigin"] == doc.origin
            && frame.get("unreachableUrl").is_none_or(|url| url == "") && frame["url"].as_str().is_some_and(|url| self.ordinary_http_document_url(url))
            && self.unchecked_documents.iter().all(|((owner, _, _), other)| owner != target || other.frame == *frame)
    }

    pub(super) fn timed_out_batch_changed(&self, session: Option<&str>, opening: &BatchProof) -> bool {
        let [(target, expected)] = opening.checks.as_slice() else { return false };
        let Some((page, epoch, unknown)) = &expected.page_scope else { return false };
        let ReplySource::Document(start) = &opening.source else { return false };
        if target != page || start.target != *target || self.page_scope_unknown != *unknown || self.runtime_scope_epochs.get(page).copied() != opening.child_epoch
            || self.extension_frames.get(page) != opening.extension_frames.as_ref() { return false }
        let committed = match self.reply_document(session) {
            ReplySource::PendingOrdinaryNavigation(end) => return start.same_route(&end),
            ReplySource::Document(end) if start.same_route(&end) => false,
            ReplySource::Unverified if self.ordinary_root_commit_observed(target) => {
                let Some(end) = session.and_then(|s| self.document_stamp(s)).filter(|end| start.same_route(end)) else { return false };
                end.root.is_some_and(|(id, loader)| expected.frames.get(&id).is_some_and(|old| old[4].is_empty() && old[0] != loader))
            }
            _ => return false,
        };
        self.page_scope_epochs.get(page).copied().unwrap_or(0) != *epoch && (committed || opening.event_mark.is_some_and(|mark| self.ordinary_root_move_since(mark, session, expected)))
    }
}
