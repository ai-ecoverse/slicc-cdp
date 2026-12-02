use super::*;
use slicc_browsers::engine::{DocumentClass, OriginRead, TargetFacts};

impl Cdp {
    pub(super) fn document_class_for(&self, info: &Value, doc: Option<&MainDocument>) -> DocumentClass {
        let target = info["targetId"].as_str().unwrap_or("");
        let reported = info["url"].as_str().unwrap_or("");
        let url = doc.map_or(reported, |d| if self.guard.error_page_url(&d.url) { reported } else { &d.url });
        let facts = TargetFacts {
            url: url.to_string(), kind: info["type"].as_str().map(str::to_owned),
            document_url: doc.map(|d| d.url.clone()), unreachable_url: doc.map(|d| d.unreachable_url.clone()),
            context_origin: self.own_target_context_origins(target).find(|s| self.guard.url(s)).map(str::to_owned),
            ..TargetFacts::default()
        };
        let read = if self.failed_origin_reads.contains(target) { OriginRead::Failed } else { OriginRead::None };
        self.guard.document_class(&facts.with_security_origin(doc.map(|d| d.origin.clone())).with_origin_read(read))
    }

    pub(super) fn sealed_class(&self, target: &str) -> Option<DocumentClass> {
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
        if let Some(class) = self.sealed_frame(frame, child).filter(|_| child) {
            self.sealed_children.insert(id.to_string(), class.class.origin.unwrap_or_default());
        } else { self.sealed_children.remove(id); }
    }

    pub(super) fn project_sealed_tree(&self, method: &str, session: Option<&str>, result: &mut Value) {
        if self.sealed_frame(&result["frameTree"]["frame"], false).is_none() && !session.is_some_and(|s| self.sealed_session(s)) { return }
        if let Some(fields) = result.pointer_mut("/frameTree/frame").and_then(Value::as_object_mut) {
            fields.retain(|key, _| matches!(key.as_str(), "id" | "parentId" | "loaderId" | "url" | "unreachableUrl"));
            fields.insert("securityOrigin".into(), json!(""));
            fields.insert("name".into(), json!(""));
        }
        if method == "Page.getResourceTree" { result["frameTree"]["resources"] = json!([]); }
        self.sealed_urls(result);
    }

    pub(super) fn project_sealed_history(&self, target: Option<&str>, result: &mut Value) {
        let Some(class) = target.and_then(|t| self.sealed_class(t)) else { return };
        self.sealed_urls(result);
        let Some(index) = result["currentIndex"].as_u64().and_then(|i| usize::try_from(i).ok()) else { return };
        if let Some(entry) = result["entries"].get_mut(index).and_then(Value::as_object_mut) {
            for key in ["url", "userTypedURL", "title"] {
                if entry.contains_key(key) { entry.insert(key.into(), json!(if key == "title" { "" } else { class.origin.as_deref().unwrap_or("about:blank") })); }
            }
        }
    }

    pub(super) fn sealed_event_session(&self, session: &str) -> bool {
        self.sealed_session(session) || self.unchecked_documents.iter().any(|((_, peer, _), observed)| {
            peer == session && self.sealed_frame(&observed.frame, observed.frame.get("parentId").is_some()).is_some()
        }) || self.session_target(session).is_some_and(|target| {
            self.sealed_children.keys().any(|frame| self.page_scope_owner(frame).as_deref() == Some(&target)
                || self.frame_sessions.get(session).is_some_and(|ids| ids.contains(frame)))
        })
    }

    pub(super) fn sealed_session(&self, session: &str) -> bool {
        self.session_target(session).is_some_and(|target| self.sealed_class(&target).is_some())
    }

    pub(super) fn sealed_method_allowed(&self, method: &str) -> bool {
        matches!(method, "Page.getFrameTree" | "Page.getResourceTree") || self.guard.sealed_allowed(method)
    }

    pub(super) fn sealed_metadata(&self, info: &Value) -> Option<Value> {
        let target = info["targetId"].as_str()?;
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
                        if let Some(url) = item.as_str().filter(|url| self.guard.url(url)) {
                            *item = json!(self.guard.redaction_origin(url));
                        }
                    } else { self.sealed_urls(item); }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| self.sealed_urls(item)),
            _ => {}
        }
    }

    pub(super) fn note_origin_read(&mut self, target: &str, frame: Option<&Value>) {
        let inherited = self.documents.get(target).map(|d| d.url.as_str())
            .or_else(|| self.targets.get(target)?.get("url")?.as_str()).is_some_and(|url| self.guard.inheriting(url));
        if let Some(frame) = frame.filter(|frame| frame["id"].as_str().is_some_and(frame_text_known) && frame["url"].is_string() && frame["securityOrigin"].is_string()) {
            if self.failed_origin_reads.remove(target) && self.guard.inheriting(frame["url"].as_str().unwrap_or("")) { self.observe_probed_root(target, frame); }
            if self.targets.get(target).is_some_and(|i| i["type"] == "iframe") {
                let id = frame["id"].as_str().unwrap_or("");
                self.note_iframe_own_frame(target, id);
                self.note_child_seal(id, frame, true);
            }
        } else if inherited {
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
