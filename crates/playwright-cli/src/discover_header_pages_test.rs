mod header_pages {
    use super::*;

    fn batch(state: &mut WatcherState, events: &[Value]) -> Vec<Value> {
        state.no_probe = true;
        let mut cdp = Cdp::from_transport(Box::new(FakeTransport));
        events_of(&process_event_batch(&mut cdp, state, events))
    }

    fn event(method: &str, params: Value) -> Value {
        json!({"sessionId":"S1", "method":method, "params":params})
    }

    fn request(id: &str, frame: &str, loader: &str, page: &str) -> Value {
        event("Network.requestWillBeSent", json!({
            "requestId":id, "frameId":frame, "loaderId":loader, "documentURL":page
        }))
    }

    fn auth(id: &str, frame: &str, loader: &str, kind: &str, url: &str) -> Value {
        event("Network.responseReceived", json!({
            "requestId":id, "frameId":frame, "loaderId":loader, "type":kind,
            "response":{"url":url,"status":401,"headers":{"www-authenticate":"Bearer"}}
        }))
    }

    #[test]
    fn reused_tab_reports_the_responding_document_before_load_even_after_redirect() {
        let mut state = nlweb_state();
        let final_url = "https://new.test/listed?code=abc";
        let mut redirected = request("R", "F1", "L2", final_url);
        redirected["params"]["redirectResponse"] = json!({"url":"https://start.test/", "status":302});
        let events = batch(&mut state, &[
            request("R", "F1", "L2", "https://start.test/"), redirected,
            event("Network.responseReceived", json!({
                "requestId":"R", "frameId":"F1", "loaderId":"L2", "type":"Document",
                "response":{"url":final_url,"status":200,"headers":{"Link":"</api>; rel=\"api-catalog\""}}
            })),
        ]);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["url"], "https://new.test/api");
        assert_eq!(events[0]["page"], final_url);
    }

    #[test]
    fn watched_subframe_uses_its_own_document_and_keeps_request_evidence_across_navigation() {
        let mut state = nlweb_state();
        let child = "https://child.test/first";
        let mut document = auth("doc", "child", "one", "Document", child);
        document["params"]["response"]["headers"]["Link"] = json!("</catalog>; rel=\"api-catalog\"");
        let doc = batch(&mut state, &[document]);
        assert_eq!(doc.len(), 1);
        assert_eq!(doc[0]["standard"], "auth-md");
        assert_eq!(doc[0]["page"], child);
        let events = batch(&mut state, &[
            request("resource", "child", "one", child),
            event("Page.frameNavigated", json!({"frame":{"id":"child", "parentId":"F1", "loaderId":"two", "url":"https://child.test/next"}})),
            auth("resource", "child", "one", "XHR", "https://api.test/old"),
            auth("midflight", "child", "two", "Fetch", "https://api.test/new"),
        ]);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["page"], child);
        assert_eq!(events[1]["page"], "https://child.test/next");
        assert_eq!(state.sessions["S1"].page_url, "https://example.com/");
    }

    #[test]
    fn watched_payment_keeps_the_header_page_until_the_body_finishes() {
        let mut state = nlweb_state();
        let page = "https://shop.test/checkout";
        let mut pay = payment_response("https://api.test/pay", "R", json!({"content-type":"application/json"}));
        pay["loaderId"] = json!("L");
        assert!(batch(&mut state, &[
            request("R", "F1", "L", page), event("Network.responseReceived", pay),
        ]).is_empty());
        let events = batch(&mut state, &[
            event("Page.frameNavigated", json!({"frame":{"id":"F1", "loaderId":"next", "url":"https://shop.test/later"}})),
            event("Network.loadingFailed", json!({"requestId":"R"})),
        ]);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["standard"], "x402");
        assert_eq!(events[0]["page"], page);
    }

    #[test]
    fn target_notices_do_not_relabel_headers_in_the_same_watch_batch() {
        let mut state = nlweb_state();
        let page = "https://store.test/first";
        let later = "https://store.test/second";
        let rows = batch(&mut state, &[
            event("Page.frameNavigated", json!({"frame":{"id":"F1", "loaderId":"L", "url":page}})),
            event("Target.targetInfoChanged", json!({"targetInfo":{"targetId":"T1", "url":later}})),
            auth("resource", "F1", "L", "Fetch", "https://api.test/"),
        ]);
        assert_eq!(rows[0]["page"], page);
        assert_eq!(state.sessions["S1"].page_url, later);
    }

    #[test]
    fn watching_an_already_loaded_child_requires_the_same_frame_and_loader() {
        let mut state = nlweb_state();
        state.sessions.get_mut("S1").unwrap().documents.tree(&json!({
            "frame":{"id":"F1","loaderId":"L","url":"https://top.test/"},
            "childFrames":[{"frame":{"id":"F2","loaderId":"child","url":"https://child.test/"}}]
        }));
        let rows = batch(&mut state, &[
            auth("1", "F2", "child", "Fetch", "https://api.test/1"),
            auth("2", "F2", "L", "Fetch", "https://api.test/2"),
            auth("3", "F2", "", "Fetch", "https://api.test/3"),
            event("Page.frameDetached", json!({"frameId":"F2"})),
            auth("4", "F2", "child", "Fetch", "https://api.test/4"),
        ]);
        let pages = rows.iter().map(|row| row["page"].as_str().unwrap()).collect::<Vec<_>>();
        assert_eq!(pages, ["https://child.test/", "", "", ""]);
    }

    #[test]
    fn unrelated_or_finished_requests_and_other_loaders_are_not_page_evidence() {
        let mut state = nlweb_state();
        let other = nlweb_state().sessions.remove("S1").unwrap();
        state.sessions.insert("S2".into(), other);
        let mut other_session = request("r", "F1", "old", "https://other.test/");
        other_session["sessionId"] = json!("S2");
        let events = batch(&mut state, &[
            other_session,
            auth("r", "F1", "old", "XHR", "https://api.test/1"),
            request("r", "F1", "old", "https://previous.test/"),
            auth("r", "child", "old", "Fetch", "https://api.test/2"),
            request("r", "F1", "old", "https://previous.test/"),
            auth("r", "F1", "new", "Fetch", "https://api.test/3"),
            request("r", "F1", "old", "https://previous.test/"),
            event("Network.loadingFinished", json!({"requestId":"r"})),
            auth("r", "F1", "old", "Fetch", "https://api.test/4"),
        ]);
        assert_eq!(events.len(), 4);
        assert!(events.iter().all(|e| e["page"] == ""), "{events:?}");
    }
}
