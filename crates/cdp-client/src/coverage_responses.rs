use super::*;

#[derive(Default)]
pub(super) struct Responses {
    pub(super) inline: coverage_inline::Watch,
}

impl Cdp {
    pub(super) fn observe_coverage_response(&mut self, event: &Value) {
        let Some(session) = event["sessionId"].as_str() else {
            return;
        };
        let p = &event["params"];
        if !self.guard_sessions.contains(session) {
            if event["method"] == "Network.requestWillBeSent"
                && p["type"] == "Script"
                && self.client_sessions.contains(session)
            {
                if let Some(watch) = self
                    .session_target(session)
                    .and_then(|t| self.guards.get(&t))
                    .and_then(|g| self.coverage_responses.get_mut(g))
                {
                    watch.inline.network("Network.requestWillBeSent", p);
                }
            }
            return;
        }
        let Some(page) = self.coverage_responses.get_mut(session) else {
            return;
        };
        match event["method"].as_str() {
            Some("Network.requestWillBeSent") => page.inline.network("Network.requestWillBeSent", p),
            Some("Page.frameNavigated" | "Page.documentOpened") => {
                let Some(frame) = p["frame"]["id"].as_str().filter(|f| frame_text_known(f)) else {
                    page.inline.stop();
                    return;
                };
                let keep = p["frame"]["loaderId"].as_str().filter(|_| {
                    event["method"] == "Page.frameNavigated" && p["type"] != "BackForwardCacheRestore"
                });
                page.inline.retire(frame, keep);
                page.inline.commit(&p["frame"]);
            }
            Some("Page.frameDetached") => {
                let Some(frame) = p["frameId"].as_str().filter(|f| frame_text_known(f)) else {
                    page.inline.stop();
                    return;
                };
                page.inline.retire(frame, None);
            }
            Some("Inspector.targetCrashed") => page.inline.stop(),
            _ => {}
        }
    }
}
