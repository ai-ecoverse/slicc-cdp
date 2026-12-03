use super::*;
use slicc_browsers::engine::{DocumentClass, OriginRead, TargetFacts};

pub(super) struct RecoveryRequest {
    frame: String,
    url: String,
    committed: bool,
    redirected: bool,
}

pub(super) struct AbortableNavigation {
    committed: String,
    pending: String,
    checking: bool,
}

impl Cdp {
    pub(super) fn note_abortable_start(&mut self, session: &str, target: &str, loader: Option<&str>, url: &str) {
        let previous = self.abortable_loaders.remove(session);
        let Some(loader) = loader.filter(|_| self.guard.url(url)) else { return };
        if self.guards.get(target).is_none_or(|guard| guard != session) { return }
        let doc = &self.documents[target];
        if doc.previous || doc.probed || !doc.unreachable_url.is_empty() || !Self::ordinary_http_document_url_for(&self.guard, &doc.url) { return }
        let committed = if doc.navigating { previous.map(|start| start.committed) } else { Some(doc.loader_id.clone()) };
        if let Some(committed) = committed.filter(|old| !old.is_empty() && old != loader) {
            self.abortable_loaders.insert(session.into(), AbortableNavigation { committed, pending:loader.into(), checking:false });
        }
    }

    pub(super) fn confirm_navigation_abort(&mut self, session: &str, method: &str, params: &Value) {
        let Some(id) = params["requestId"].as_str() else { return };
        let Some(start) = self.abortable_loaders.get(session).filter(|s| !s.checking && s.pending == id && params["type"] == "Document") else { return };
        let Some(target) = self.session_target(session) else { return };
        if self.guards.get(&target).is_none_or(|guard| guard != session) { return }
        let Some(doc) = self.documents.get(&target).filter(|d| d.navigating && d.loader_id == id) else { return };
        if method == "Network.responseReceived" {
            if params["response"]["status"] != 204 && params["response"]["status"] != 205 || params["loaderId"] != id || params["frameId"] != doc.frame_id { return }
        } else if params["canceled"] != true || params["errorText"] != "net::ERR_ABORTED" || params.get("blockedReason").is_some() { return }
        let committed = start.committed.clone();
        self.abortable_loaders.get_mut(session).unwrap().checking = true;
        let epoch = self.frame_epoch;
        let read = self.raw_exchange("Page.getFrameTree", json!({}), Some(session), DOCUMENT_CHECK, false);
        if !self.abortable_loaders.get(session).is_some_and(|s| s.checking && s.pending == id) { return }
        self.abortable_loaders.get_mut(session).unwrap().checking = false;
        let Ok(tree) = read else { return };
        let frame = &tree["frameTree"]["frame"];
        if self.frame_epoch != epoch || self.guards.get(&target).is_none_or(|guard| guard != session) || frame.get("parentId").is_some()
            || frame["loaderId"] != committed || self.tree_node_refused(&tree["frameTree"], false) || !self.document_frame_verified(frame) { return }
        let Some(doc) = self.documents.get_mut(&target).filter(|d| d.navigating && d.loader_id == id && frame["id"] == d.frame_id
            && frame["securityOrigin"] == d.origin && frame["url"].as_str() == Some(d.url.split('#').next().unwrap_or(""))) else { return };
        doc.navigating = false;
        doc.navigation_url.clear();
        doc.loader_id = committed.clone();
        self.document_versions.insert((target, doc.frame_id.clone()), committed);
        self.abortable_loaders.remove(session);
    }

    pub(super) fn note_recovery_request(&mut self, session: &str, params: &Value) {
        let Some(id) = params["requestId"].as_str().filter(|id| self.sealed_requests.contains(*id)) else { return };
        let key = (session.to_string(), id.to_string());
        self.recovery_requests.remove(&key);
        if params["type"] != "Document" || params["loaderId"] != id { return }
        let Some(frame) = params["frameId"].as_str().filter(|s| !s.is_empty()) else { return };
        if let Some(url) = params.pointer("/request/url").and_then(Value::as_str).filter(|url| Self::ordinary_http_document_url_for(&self.guard, url)) {
            let url = url.split('#').next().unwrap_or(url).to_string();
            self.recovery_requests.insert(key, RecoveryRequest { frame:frame.into(), url, committed:false, redirected:params.get("redirectResponse").is_some() });
        }
    }

    pub(super) fn confirm_recovery_request(&mut self, session: &str, frame: &Value) {
        let Some(id) = frame["loaderId"].as_str().filter(|id| !id.is_empty()) else { return };
        self.recovery_requests.retain(|(peer, loader), _| peer != session || loader == id);
        if !self.sealed_requests.contains(id) { return }
        let ordinary = self.document_frame_verified(frame) && !self.frame_node_protected(frame)
            && self.session_target(session).and_then(|t| self.targets.get(&t)).is_some_and(|info| info["type"] == "page");
        if let Some(receipt) = self.recovery_requests.get_mut(&(session.into(), id.into())) {
            receipt.committed = ordinary && frame["id"] == receipt.frame && frame["url"] == receipt.url;
        }
    }

    pub(super) fn retained_payload(&self, method: &str, params: &Value, session: &str) -> bool {
        let Some(id) = shield::request_key(params).filter(|id| self.sealed_requests.contains(id)) else { return false };
        if !matches!(method, "Network.responseReceivedExtraInfo" | "Network.dataReceived" | "Network.getResponseBody" | "Network.searchInResponseBody" | "Network.streamResourceContent" | "Audits.getEncodedResponse") { return true }
        let committed = |s: &str| self.recovery_requests.get(&(s.into(), id.clone())).filter(|r| r.committed && !(r.redirected && method == "Network.responseReceivedExtraInfo"));
        let Some(client) = committed(session) else { return true };
        let observer = self.session_target(session).and_then(|t| self.guards.get(&t)).and_then(|s| committed(s));
        !(observer.is_some_and(|r| r.frame == client.frame && r.url == client.url) && !self.document_locked(session) && self.ordinary_response_body(session, &id))
    }

    pub(super) fn document_class_for(&self, info: &Value, doc: Option<&MainDocument>) -> DocumentClass {
        let target = info["targetId"].as_str().unwrap_or("");
        let context = self.own_target_context_origins(target).find(|s| self.guard.url(s));
        let inherited = doc.is_none() && self.failed_origin_reads.contains(target) && !self.guard.url(info["url"].as_str().unwrap_or(""));
        self.root_class(info, doc.map(|d| d.url.as_str()).or(inherited.then_some("about:blank")), doc.map(|d| d.unreachable_url.as_str()), doc.map(|d| d.origin.as_str()), context)
    }

    pub(super) fn root_frame_class(&self, info: &Value, frame: &Value) -> DocumentClass {
        self.root_class(info, frame["url"].as_str(), frame["unreachableUrl"].as_str(), frame["securityOrigin"].as_str(), self.page_scope_origin(frame))
    }

    pub(super) fn root_class(&self, info: &Value, document: Option<&str>, failed: Option<&str>, origin: Option<&str>, context: Option<&str>) -> DocumentClass {
        let target = info["targetId"].as_str().unwrap_or("");
        let read = if self.failed_origin_reads.contains(target) { OriginRead::Failed } else { OriginRead::None };
        let reported = info["url"].as_str().unwrap_or("");
        let url = match document {
            Some(doc) if !self.guard.error_page_url(doc) => doc,
            _ => reported,
        };
        let facts = TargetFacts { url:url.into(), kind:info["type"].as_str().map(str::to_owned), document_url:document.map(str::to_owned),
            unreachable_url:failed.map(str::to_owned), context_origin:context.map(str::to_owned), ..TargetFacts::default() };
        self.guard.document_class(&facts.with_security_origin(origin.map(str::to_owned)).with_origin_read(read))
    }

    pub(super) fn root_read_consistent(&self, target: &str, frame: &Value) -> bool {
        let Some(doc) = self.documents.get(target).filter(|doc| !doc.probed && !doc.navigating) else { return true };
        let info = self.targets.get(target).unwrap_or(&Value::Null);
        if !self.failed_origin_reads.contains(target) && !self.document_class_for(info, Some(doc)).sealed && !self.root_frame_class(info, frame).sealed { return true }
        frame["id"].as_str() == Some(&doc.frame_id) && (doc.loader_id.is_empty() || frame["loaderId"].as_str() == Some(&doc.loader_id))
            && frame["url"].as_str() == Some(&doc.url) && frame["unreachableUrl"].as_str().unwrap_or("") == doc.unreachable_url
    }

    pub(super) fn sealed_class(&self, target: &str) -> Option<DocumentClass> {
        if let Some(class) = self.pending_seals(target).find_map(|(child, _, class)| (!child).then_some(class)) { return Some(class) }
        let doc = self.documents.get(target);
        if !self.failed_origin_reads.contains(target) && !doc.is_some_and(|d| self.guard.error_page_url(&d.url)) { return None }
        let class = self.document_class_for(self.targets.get(target).unwrap_or(&Value::Null), doc);
        class.sealed.then_some(class)
    }

    pub(super) fn sealed_frame(&self, frame: &Value, iframe: bool) -> Option<DocumentClass> {
        let url = frame["url"].as_str()?;
        let id = frame["id"].as_str()?;
        let owner = self.iframe_own_frames.get(id).map(String::as_str).unwrap_or(id);
        let read = if self.failed_origin_reads.contains(owner) { OriginRead::Failed } else { OriginRead::None };
        if !self.guard.error_page_url(url) && read != OriginRead::Failed { return None }
        let facts = TargetFacts {
            url: url.to_string(), kind: iframe.then(|| "iframe".into()), unreachable_url: frame["unreachableUrl"].as_str().map(str::to_owned),
            context_origin: self.page_scope_origin(frame).map(str::to_owned), ..TargetFacts::default()
        };
        let class = self.guard.document_class(&facts.with_security_origin(frame["securityOrigin"].as_str().map(str::to_owned)).with_origin_read(read));
        class.sealed.then_some(class)
    }

    pub(super) fn note_child_seal(&mut self, id: &str, frame: &Value, child: bool) {
        self.targets.seen(id);
        if let Some(class) = self.sealed_frame(frame, child).filter(|_| child) {
            self.sealed_children.insert(id.to_string(), class.class.origin.unwrap_or_default());
        } else { self.sealed_children.remove(id); }
    }

    pub(super) fn project_sealed_tree(&self, method: &str, session: Option<&str>, result: &mut Value) {
        if self.sealed_frame(&result["frameTree"]["frame"], false).is_none() && !session.is_some_and(|s| self.document_locked(s)) { return }
        if let Some(fields) = result.pointer_mut("/frameTree/frame").and_then(Value::as_object_mut) {
            fields.retain(|key, _| matches!(key.as_str(), "id" | "parentId" | "loaderId" | "url" | "unreachableUrl"));
            fields.insert("securityOrigin".into(), json!(""));
            fields.insert("name".into(), json!(""));
        }
        if method == "Page.getResourceTree" { result["frameTree"]["resources"] = json!([]); }
        self.sealed_urls(result);
    }

    pub(super) fn history_origins(&self, target: Option<&str>, result: &Value) -> Result<Vec<Option<String>>, String> {
        let sealed = target.and_then(|t| if self.stale_probe(t) { Some("about:blank".into()) }
            else { self.sealed_class(t).map(|c| c.origin.clone().unwrap_or_else(|| "about:blank".into())) });
        let current = result["currentIndex"].as_u64().and_then(|i| usize::try_from(i).ok()).ok_or_else(|| self.unverified())?;
        let entries = result["entries"].as_array().filter(|entries| current < entries.len()).ok_or_else(|| self.unverified())?;
        entries.iter().enumerate().map(|(i, entry)| {
            let url = entry["url"].as_str().ok_or_else(|| self.unverified())?;
            let typed = entry.get("userTypedURL").map(|v| v.as_str().ok_or_else(|| self.unverified())).transpose()?;
            Ok(sealed.as_ref().filter(|_| i == current).cloned().or_else(|| {
                [Some(url), typed].into_iter().flatten().find_map(|text| {
                    if Self::carrier_data_payload_protected(&self.guard, text) { return Some("about:blank".into()) }
                    let http = shield::web_socket_as_http(text);
                    let url = if self.guard.url(text) { text } else { &http };
                    self.guard.url(url).then(|| self.guard.redaction_origin(url))
                })
            }))
        }).collect()
    }

    pub(super) fn observed_seal(&self, target: &str, frame: &Value) -> Option<DocumentClass> {
        if frame.get("parentId").is_some() { return self.sealed_frame(frame, true) }
        if !self.guard.error_page_url(frame["url"].as_str().unwrap_or("")) && !self.failed_origin_reads.contains(target) { return None }
        let class = self.root_frame_class(self.targets.get(target).unwrap_or(&Value::Null), frame);
        class.sealed.then_some(class)
    }

    fn pending_seals<'a>(&'a self, target: &'a str) -> impl Iterator<Item = (bool, &'a str, DocumentClass)> {
        self.unchecked_documents.iter().filter(move |((owner, _, _), _)| owner == target).filter_map(|((_, _, id), observed)| {
            let child = observed.frame.get("parentId").is_some();
            self.observed_seal(target, &observed.frame).map(|class| (child, id.as_str(), class))
        })
    }

    pub(super) fn protected_root_navigation(&self, session: &str) -> bool {
        self.session_target(session).and_then(|target| self.documents.get(&target))
            .is_some_and(|doc| doc.navigating && self.guard.url(&doc.navigation_url))
    }

    pub(super) fn sealed_event_session(&self, session: &str) -> bool {
        self.session_target(session).is_some_and(|target| self.sealed_session(session) || self.pending_seals(&target).next().is_some()
            || self.sealed_children.keys().any(|frame| !self.targets.absent_from(frame, &target) && self.lock_frame_owned(frame, &target)))
    }

    pub(super) fn mixed_control(&self, method: &str, session: &str, params: &Value) -> bool {
        let Some(target) = self.session_target(session) else { return false };
        let Some(root) = self.documents.get(&target).filter(|d| !d.previous && !d.navigating && !d.probed && !self.sealed_session(session)) else { return false };
        if !method.starts_with("Page.") && !method.starts_with("Network.") { return false }
        let id = params["frameId"].as_str().or_else(|| params.pointer("/frame/id").and_then(Value::as_str));
        let loader = params["loaderId"].as_str().or_else(|| params.pointer("/frame/loaderId").and_then(Value::as_str));
        let frame = match (id, loader) {
            (Some(id), Some(loader)) if self.frame_loaders.get(id).is_none_or(|l| l != loader) => None,
            (Some(id), _) => Some(id),
            (None, Some(loader)) if !loader.is_empty() && loader == root.loader_id => Some(root.frame_id.as_str()),
            _ => None,
        };
        frame.is_some_and(|id| (id == root.frame_id || self.frame_sessions.get(session).is_some_and(|ids| ids.contains(id)))
            && self.frame_verified(id) && !self.sealed_children.contains_key(id) && !self.pending_seals(&target).any(|(_, frame, _)| frame == id))
    }

    fn lock_frame_owned(&self, id: &str, page: &str) -> bool {
        self.documents.get(page).is_some_and(|doc| doc.frame_id == id) || self.page_scope_owner(id).as_deref() == Some(page)
            || self.frame_sessions.iter().any(|(peer, ids)| ids.contains(id) && self.session_target(peer).as_deref() == Some(page))
    }

    fn lock_frame(&self, id: &str, page: &str) -> bool {
        self.frame_protected(id) && !self.targets.get(id).is_some_and(|i| self.extension_iframe(i)) && self.lock_frame_owned(id, page)
    }

    fn lock_iframe(&self, id: &str, child: &Value, page: &str) -> bool {
        child["type"] == "iframe" && !self.extension_iframe(child)
            && child["parentFrameId"].as_str().is_some_and(|parent| self.lock_frame_owned(parent, page))
            && (self.protected_targets.contains(id) || self.info_protected(child))
    }

    pub(super) fn remote_lock_members(&self, page: &str) -> BTreeMap<String, String> {
        let mut members = BTreeMap::new();
        let remote: BTreeSet<_> = (&self.targets).into_iter().filter(|(id, info)| info["type"] == "iframe"
            && (self.lock_frame_owned(id, page) || info["parentFrameId"].as_str().is_some_and(|parent| self.lock_frame_owned(parent, page))))
            .map(|(id, _)| id).collect();
        for target in &remote { members.insert((*target).clone(), (*target).clone()); }
        for (frame, target) in &self.iframe_own_frames {
            if remote.contains(target) { members.insert(frame.clone(), target.clone()); }
        }
        for ((owner, frame), removal) in &self.removed_frames {
            if owner == page {
                if let document_order::FrameRemoval::IframeGone { target, .. } = removal {
                    members.entry(target.clone()).or_insert_with(|| target.clone());
                    members.entry(frame.clone()).or_insert_with(|| target.clone());
                }
            }
        }
        members
    }

    pub fn document_locked(&self, session: &str) -> bool {
        let Some(target) = self.session_target(session) else { return false };
        if self.sealed_event_session(session) || self.protected_root_navigation(session) { return true }
        let Some(info) = self.targets.get(&target) else { return false };
        let page = match info["type"].as_str() {
            Some("page") => target,
            Some("iframe") => match self.page_scope_owner(&target) {
                Some(page) if !self.is_protected_target(&page) => page,
                _ => return false,
            },
            _ => return false,
        };
        let root = self.documents.get(&page);
        if root.is_some_and(|doc| self.sealed(doc) || !doc.probed && !doc.loader_id.is_empty() && (
            self.root_origin_unplaceable(&doc.url, &doc.origin)
            || self.guard.inheriting(&doc.url) && doc.origin == "://" && !self.owns_blank(&page, &doc.frame_id, &doc.loader_id)
            || self.guard.data_document(&doc.url) && self.frames.get(&doc.frame_id).is_some_and(|known|
                known.first() == Some(&doc.url) && known.iter().skip(2).any(|origin| matches!(origin.as_str(), "" | "null")))
        )) { return true }
        self.frame_parents.keys().any(|id| !self.targets.absent_from(id, &page) && self.lock_frame(id, &page))
            || (&self.targets).into_iter().any(|(id, child)| !self.targets.absent_from(id, &page) && self.lock_iframe(id, child, &page))
    }

    pub(super) fn lock_refuses_content(&self, method: &str, params: &Value, session: Option<&str>) -> bool {
        (method == "Runtime.evaluate" || content_command(method, params) == Some(true)
            || matches!(method, "Page.reload" | "Page.navigate") && !self.sealed_method_allowed(method, params)) && session.is_some_and(|s| self.document_locked(s))
    }

    pub(super) fn locked_setup(&self, method: &str, session: Option<&str>) -> bool {
        self.guard.lock_setup(method) && session.is_some_and(|s| self.document_locked(s) && !self.blocked.contains(s)
            && self.session_target(s).is_some_and(|t| !self.protected_targets.contains(&t) && !self.abandoned.contains(&t) && self.targets.get(&t).is_some_and(|i| matches!(i["type"].as_str(), Some("page" | "iframe")))))
    }

    pub(super) fn failed_read_session(&self, session: &str) -> bool {
        self.session_target(session).is_some_and(|target| self.failed_origin_reads.contains(&target) && self.sealed_session(session))
    }

    pub(super) fn project_failed_payload(&self, value: &mut Value) -> bool {
        use slicc_browsers::engine::{DispatchFacts, MeasuredPage, PageFrame};
        let method = value["method"].as_str().unwrap_or("");
        if method.ends_with("ExtraInfo") { return false }
        let params = &value["params"];
        let mut page = MeasuredPage::default();
        if let Some(target) = value["sessionId"].as_str().and_then(|s| self.session_target(s)).filter(|t| self.failed_origin_reads.contains(t)) {
            let doc = self.documents.get(&target);
            let frame = PageFrame::new(doc.map_or(target.as_str(), |d| &d.frame_id), doc.map_or("about:blank", |d| &d.url));
            let mut frame = slicc_browsers::engine::MeasuredFrame::from(frame);
            frame.origin_read = OriginRead::Failed;
            frame.frame.security_origin = doc.map(|d| d.origin.clone());
            page.frames.push(frame);
        }
        let mut request = json!({});
        for key in ["requestId", "interceptionId"] {
            if let Some(id) = params[key].as_str().filter(|id| self.sealed_requests.contains(*id)) {
                request[key] = json!(id);
                request["sealed"] = json!(true);
            }
        }
        let facts = DispatchFacts { method:method.into(), params:params.clone(), page, addressed:Value::Null, context:json!({"request":request}) };
        let Some(projected) = self.guard.event_projection(&facts) else { return false };
        value["params"] = projected;
        true
    }

    pub(super) fn project_sealed_event(&self, value: &mut Value) -> bool {
        let method = value["method"].as_str().unwrap_or("");
        let fields: &[&str] = match method {
            "Page.frameNavigated" | "Page.documentOpened" => &["frame", "type"],
            "Page.lifecycleEvent" => &["frameId", "loaderId", "name", "timestamp"],
            "Page.frameAttached" | "Page.frameDetached" => &["frameId", "parentFrameId", "reason"],
            "Page.navigatedWithinDocument" | "Page.frameStartedNavigating" | "Page.frameRequestedNavigation" => &["frameId", "loaderId", "url", "navigationType"],
            "Page.domContentEventFired" | "Page.loadEventFired" => &["timestamp"],
            "Page.windowOpen" => &[],
            "Page.downloadWillBegin" => &["frameId", "guid"],
            "Network.requestWillBeSent" | "Network.responseReceived" if value["params"]["type"] == "Document" => &["requestId", "frameId", "loaderId", "type", "documentURL", "request", "response"],
            "Network.loadingFinished" | "Network.loadingFailed" => &["requestId", "timestamp"],
            _ => return false,
        };
        let neutral = match method { "Page.windowOpen" => Some("windowName"), "Page.downloadWillBegin" => Some("suggestedFilename"), _ => None };
        let Some(params) = value["params"].as_object_mut() else { return false };
        params.retain(|key, v| fields.contains(&key.as_str()) && (matches!(key.as_str(), "frame" | "request" | "response") || v.is_number() || v.is_string()));
        for key in ["request", "response"] {
            if let Some(details) = params.get_mut(key) {
                let Some(details) = details.as_object_mut() else { return false };
                details.retain(|field, v| field == "url" && v.is_string() || key == "response" && field == "status" && v.is_number());
            }
        }
        if let Some(field) = neutral { params.insert(field.into(), json!("")); }
        if let Some(frame) = params.get_mut("frame") {
            let Some(fields) = frame.as_object_mut() else { return false };
            fields.retain(|k,v| v.is_string() && matches!(k.as_str(), "id" | "parentId" | "loaderId" | "url" | "unreachableUrl"));
        }
        self.sealed_urls(&mut value["params"]);
        true
    }

    pub(super) fn sealed_session(&self, session: &str) -> bool {
        self.session_target(session).is_some_and(|target| self.stale_probe(&target) || self.sealed_class(&target).is_some())
    }

    pub(super) fn sealed_method_allowed(&self, method: &str, params: &Value) -> bool {
        (matches!(method, "Page.getFrameTree" | "Page.getResourceTree") || self.guard.sealed_allowed(method))
            && !(method == "Page.navigate" && params["url"].as_str().and_then(|text| url::Url::parse(text).ok()).is_some_and(|url|
                url.scheme() == "javascript" || url.scheme() == "about" && (url.path().eq_ignore_ascii_case("srcdoc")
                    || url.path().eq_ignore_ascii_case("blank") && (url.query().is_some() || url.fragment().is_some()))))
            && !(method == "Page.reload" && params.get("scriptToEvaluateOnLoad").is_some())
    }

    pub(super) fn sealed_metadata(&self, info: &Value) -> Option<Value> {
        let target = info["targetId"].as_str()?;
        if self.stale_probe(target) { return Some(shield::redacted(info)) }
        let class = self.sealed_class(target)?;
        if self.documents.get(target).is_some_and(|d| d.navigating) { return Some(shield::redacted(info)) }
        let mut out = info.clone();
        let origin = class.origin.as_deref().unwrap_or("about:blank");
        out["url"] = json!(origin);
        out["title"] = json!(origin);
        if out.get("name").is_some() { out["name"] = json!(""); }
        Some(out)
    }

    pub(super) fn sealed_urls(&self, value: &mut Value) {
        match value {
            Value::Object(fields) => {
                fields.remove("urlFragment");
                for (key, item) in fields {
                    if key.to_ascii_lowercase().ends_with("url") {
                        if let Some(url) = item.as_str().filter(|url| self.guard.url(url) || key == "unreachableUrl" && !url.is_empty()) {
                            *item = json!(self.guard.redaction_origin(url));
                        }
                    } else { self.sealed_urls(item); }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| self.sealed_urls(item)),
            _ => {}
        }
    }

    pub(super) fn inheriting_root(&self, target: &str) -> bool {
        self.documents.get(target).map(|d| d.url.as_str()).or_else(|| self.targets.get(target)?["url"].as_str()).is_some_and(|url| self.guard.inheriting(url))
    }

    pub(super) fn usable_origin_root(&self, target: &str, frame: &Value) -> bool {
        frame["id"].as_str().is_some_and(frame_text_known) && frame["url"].is_string()
            && (frame.get("parentId").is_none() || self.targets.get(target).is_some_and(|i| i["type"] == "iframe"))
            && self.root_read_consistent(target, frame) && frame["securityOrigin"].as_str().is_some_and(|origin| !self.failed_origin_reads.contains(target) || Self::reported_probe_origin(origin))
    }

    pub(super) fn note_origin_read(&mut self, target: &str, inherited: bool, frame: Option<&Value>) {
        if let Some(frame) = frame.filter(|f| self.usable_origin_root(target, f)) {
            if self.failed_origin_reads.remove(target) && self.guard.inheriting(frame["url"].as_str().unwrap_or("")) { self.observe_probed_root(target, frame); }
            if self.targets.get(target).is_some_and(|i| i["type"] == "iframe") {
                let id = frame["id"].as_str().unwrap_or("");
                self.note_iframe_own_frame(target, id);
                self.note_child_seal(id, frame, true);
            }
        } else if inherited || self.inheriting_root(target) {
            self.failed_origin_reads.insert(target.to_string());
        }
    }

    pub(super) fn retry_origin_read(&mut self, target: &str, left: Duration) {
        if let Some(session) = self.guards.get(target).cloned() {
            let epoch = self.frame_epoch;
            let tree = self.raw_exchange("Page.getFrameTree", json!({}), Some(&session), left.min(DOCUMENT_CHECK), false);
            if let Some(frame) = tree.ok().and_then(|t| t.pointer("/frameTree/frame").cloned()).filter(|f| self.main_frame_current(f, epoch)) {
                self.main_commit(&session, &frame);
            }
        } else if let Some(info) = self.targets.get(target).cloned() {
            self.read_probe_root(&info);
        }
    }
}
