use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Documents {
    frames: BTreeMap<String, (String, String)>,
    requests: BTreeMap<String, RequestPage>,
}

struct RequestPage {
    frame: String,
    loader: String,
    page: String,
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str().filter(|v| !v.is_empty())
}

impl Documents {
    pub(super) fn frame(&mut self, frame: &Value) {
        let Some(id) = field(frame, "id") else { return };
        if let (Some(loader), Some(url)) = (field(frame, "loaderId"), field(frame, "url")) {
            self.frames.insert(id.into(), (loader.into(), url.into()));
        } else {
            self.frames.remove(id);
        }
    }

    pub(super) fn tree(&mut self, tree: &Value) {
        self.frame(&tree["frame"]);
        if let Some(children) = tree["childFrames"].as_array() {
            for child in children {
                self.tree(child);
            }
        }
    }

    pub(super) fn detach(&mut self, params: &Value) {
        if let Some(id) = field(params, "frameId") {
            self.frames.remove(id);
        }
    }

    pub(super) fn request(&mut self, params: &Value) {
        let Some(id) = field(params, "requestId") else { return };
        if let Some(page) = field(params, "documentURL") {
            self.requests.insert(id.into(), RequestPage {
                frame: field(params, "frameId").unwrap_or_default().into(),
                loader: field(params, "loaderId").unwrap_or_default().into(),
                page: page.into(),
            });
        } else {
            self.requests.remove(id);
        }
    }

    pub(super) fn finish(&mut self, params: &Value) {
        if let Some(id) = field(params, "requestId") {
            self.requests.remove(id);
        }
    }

    pub(super) fn page<'a>(&'a self, params: &'a Value) -> Option<&'a str> {
        if params["type"] == "Document" {
            return field(&params["response"], "url");
        }
        let frame = field(params, "frameId");
        let loader = field(params, "loaderId");
        if let Some(request) = field(params, "requestId").and_then(|id| self.requests.get(id)) {
            let matches = |observed: Option<&str>, recorded: &str| {
                recorded.is_empty() || observed.is_none_or(|id| id == recorded)
            };
            if matches(frame, &request.frame) && matches(loader, &request.loader) {
                return Some(&request.page);
            }
        }
        let (committed, url) = self.frames.get(frame?)?;
        (loader? == committed).then_some(url)
    }
}

pub(super) fn document_response<'a>(events: &'a [Value], session_id: &str, frame: &Value) -> Option<&'a Value> {
    let id = field(frame, "id")?;
    let loader = field(frame, "loaderId")?;
    let event = events.iter().rev().find(|event| {
        let params = &event["params"];
        event["sessionId"] == session_id && event["method"] == "Network.responseReceived"
            && params["type"] == "Document" && params["frameId"] == id && params["loaderId"] == loader
    })?;
    event.pointer("/params/response")
}
