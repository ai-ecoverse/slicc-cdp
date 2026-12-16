struct UrlReadWire {
    peer: Box<dyn Transport>,
    sent: std::rc::Rc<std::cell::RefCell<Vec<Value>>>,
    inbox: VecDeque<String>,
}

impl Transport for UrlReadWire {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let call: Value = serde_json::from_str(text).unwrap();
        let url = call["params"]["url"].as_str().unwrap_or("").to_string();
        let result = match call["method"].as_str() {
            Some("Page.getResourceContent") => json!({"content":format!("content of {url}"),"base64Encoded":false}),
            Some("Page.searchInResource") => json!({"result":[{"lineNumber":0,"lineContent":format!("match in {url}")}]}),
            _ => return self.peer.send_text(text),
        };
        self.sent.borrow_mut().push(call.clone());
        self.inbox.push_back(json!({"id":call["id"],"sessionId":call["sessionId"],"result":result}).to_string());
        Ok(())
    }

    fn recv_text(&mut self, deadline: Instant) -> Result<Option<String>, String> {
        match self.inbox.pop_front() {
            Some(reply) => Ok(Some(reply)),
            None => self.peer.recv_text(deadline),
        }
    }
}

const URL_READ_PAGE: &str = "https://example.test/";
const URL_READ_VAULT_CHILD: &str = "https://vault.sliccy.ai/child?token=URLREADTOKEN";

fn url_read_state(kind: &str) -> (Value, PopupFrame) {
    let root = json!({"id":"T","loaderId":"L0","url":URL_READ_PAGE,"securityOrigin":"https://example.test","mimeType":"text/html"});
    match kind {
        "sealed" => (own_info(POPUP_SEVEN, "blocked"), PopupFrame::Frame(own_error_frame("L1", POPUP_SEVEN))),
        "failed-read" => (own_info("about:blank", "blank"), PopupFrame::Error),
        "locked" => (own_info(URL_READ_PAGE, "ordinary"), PopupFrame::Tree(json!({"frameTree":{"frame":root,"childFrames":[
            {"frame":{"id":"V","parentId":"T","loaderId":"LV","url":URL_READ_VAULT_CHILD,"securityOrigin":"https://vault.sliccy.ai"}}]}}))),
        _ => (own_info(URL_READ_PAGE, "ordinary"), PopupFrame::Frame(root)),
    }
}

fn url_read_client(kind: &str) -> (Cdp, String, std::rc::Rc<std::cell::RefCell<Vec<Value>>>) {
    let (info, frame) = url_read_state(kind);
    let state = own_state(info.clone(), frame);
    let mut cdp = own_client_from(state, &info);
    let session = cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).unwrap()["sessionId"].as_str().unwrap().to_string();
    let sent = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let peer = std::mem::replace(&mut cdp.ws, Box::new(Pending { inbox: VecDeque::new(), answer: |_| vec![] }));
    cdp.ws = Box::new(UrlReadWire { peer, sent: sent.clone(), inbox: VecDeque::new() });
    let current = match kind {
        "sealed" => cdp.sealed_session(&session),
        "failed-read" => cdp.failed_origin_reads.contains("T") && cdp.content_blocked(&session),
        "locked" => cdp.document_locked(&session) && !cdp.sealed_session(&session),
        _ => !cdp.content_blocked(&session) && !cdp.document_locked(&session),
    };
    assert!(current, "{kind} fixture");
    (cdp, session, sent)
}

fn url_read_params(method: &str, url: &str) -> Value {
    if method == "Page.searchInResource" { json!({"frameId":"T","url":url,"query":"match"}) } else { json!({"frameId":"T","url":url}) }
}

fn url_read_reply(method: &str, url: &str) -> Value {
    if method == "Page.searchInResource" {
        json!({"result":[{"lineNumber":0,"lineContent":format!("match in {url}")}]})
    } else {
        json!({"content":format!("content of {url}"),"base64Encoded":false})
    }
}

fn url_read_outcome(cdp: &mut Cdp, sent: &std::cell::RefCell<Vec<Value>>, entry: &str, method: &str, session: &str, url: &str) -> Value {
    let params = url_read_params(method, url);
    let from = sent.borrow().len();
    let result = match entry {
        "call" => cdp.call(method, params.clone(), Some(session)),
        "call_for" => cdp.call_for(method, params.clone(), Some(session), Duration::from_secs(2)),
        "call_batch" => cdp.call_batch(method, vec![params.clone(), params.clone()], Some(session)).map(Value::from),
        "notify" => cdp.notify(method, params.clone(), Some(session)).map(|()| json!("notified")),
        _ => return json!({"settled":cdp.settled_refusal(method, &params, Some(session))}),
    };
    let forwarded: Vec<Value> = sent.borrow()[from..].iter().filter(|c| c["method"] == method).map(|c| c["params"].clone()).collect();
    match result {
        Ok(value) => json!({"forwarded":forwarded,"ok":value}),
        Err(error) => json!({"forwarded":forwarded,"err":error}),
    }
}

#[test]
fn resource_url_reads_match_the_document_and_resource_checks() {
    let ordinary_urls = [
        URL_READ_PAGE,
        "https://example.test/app.js",
        "https://example.test/site.css",
        "https://example.test/image.png",
        "https://example.test/font.woff2?v=1",
        "https://cdn.example.test/never-published.js",
    ];
    let mut rows = Vec::new();
    for method in ["Page.getResourceContent", "Page.searchInResource"] {
        for entry in ["call", "call_for", "call_batch", "notify", "settled"] {
            for kind in ["ordinary", "sealed", "failed-read", "locked"] {
                let (mut cdp, session, sent) = url_read_client(kind);
                let refusal = cdp.refusal();
                for url in ordinary_urls.iter().copied().chain([POPUP_SEVEN, URL_READ_VAULT_CHILD]) {
                    rows.push((method, entry, kind, url, url, refusal.clone(), url_read_outcome(&mut cdp, &sent, entry, method, &session, url)));
                }
                let tainted = "https://example.test/app.js";
                cdp.protect_resource(&session, tainted);
                rows.push((method, entry, kind, "tainted", tainted, refusal, url_read_outcome(&mut cdp, &sent, entry, method, &session, tainted)));
            }
        }
    }
    let mut unexpected = Vec::new();
    let mut refusals = std::collections::BTreeSet::new();
    for (method, entry, kind, label, url, refusal, outcome) in &rows {
        let open = *kind == "ordinary" && *label != "tainted" && !url.contains("sliccy.ai");
        let params = url_read_params(method, url);
        let reply = url_read_reply(method, url);
        let expected = match (*entry, open) {
            ("settled", _) => json!({"settled":null}),
            ("call_batch", true) => json!({"forwarded":[params.clone(), params],"ok":[reply.clone(), reply]}),
            ("notify", true) => json!({"forwarded":[params],"ok":"notified"}),
            (_, true) => json!({"forwarded":[params],"ok":reply}),
            (_, false) => json!({"forwarded":[],"err":refusal}),
        };
        if outcome["err"].is_string() { refusals.insert(outcome["err"].as_str().unwrap().to_string()); }
        if outcome != &expected { unexpected.push(format!("{method} {entry} {kind} {label}: {outcome} (expected {expected})")); }
    }
    assert_eq!(rows.len(), 2 * 5 * 4 * 9);
    assert_eq!(refusals.into_iter().collect::<Vec<_>>(), vec!["slicc: refused: target is on seven's origin\n".to_string()]);
    assert!(unexpected.is_empty(), "{}", unexpected.join("\n"));
}
