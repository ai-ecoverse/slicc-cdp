const RECEIPT_URL: &str = "https://example.test/coverage.js";

fn receipt_event(session: &str, loader: &str, url: &str, status: Option<u16>) -> Value {
    coverage_network_event(session, "receipt", "Script", "T", loader, url, status)
}

fn observed_receipt(
    cdp: &Cdp,
    session: &str,
    loader: &str,
    url: &str,
) -> Option<super::coverage_responses::Receipt> {
    cdp.coverage_response(session, "T", loader, super::coverage::Kind::Script, url)
}

#[test]
fn coverage_receipt_accepts_only_a_final_2xx_status() {
    for (status, expected) in [
        (199, false),
        (200, true),
        (299, true),
        (300, false),
        (404, false),
    ] {
        let (mut cdp, _, session) = coverage_seed();
        let observer = &cdp.guards["T"].clone();
        cdp.absorb(receipt_event(observer, "L0", RECEIPT_URL, None));
        cdp.absorb(receipt_event(observer, "L0", RECEIPT_URL, Some(status)));
        assert_eq!(
            observed_receipt(&cdp, &session, "L0", RECEIPT_URL).is_some(),
            expected,
            "status {status}"
        );
    }
}

#[test]
fn coverage_receipt_requires_one_final_response_per_request_id() {
    let (mut cdp, _, session) = coverage_seed();
    let observer = &cdp.guards["T"].clone();
    cdp.absorb(receipt_event(observer, "L0", RECEIPT_URL, None));
    let response = receipt_event(observer, "L0", RECEIPT_URL, Some(200));
    cdp.absorb(response.clone());
    let receipt = observed_receipt(&cdp, &session, "L0", RECEIPT_URL).unwrap();
    assert!(cdp.coverage_response_current(&session, &receipt));
    cdp.absorb(response);
    assert!(!cdp.coverage_response_current(&session, &receipt));
    assert!(observed_receipt(&cdp, &session, "L0", RECEIPT_URL).is_none());
}

#[test]
fn coverage_receipt_requires_a_matching_pending_redirect_for_reused_request_ids() {
    let next = "https://ordinary.example/coverage.js";
    for (first_completed, redirect_from, expected) in [
        (false, RECEIPT_URL, true),
        (false, "https://other.example/coverage.js", false),
        (true, RECEIPT_URL, false),
    ] {
        let (mut cdp, _, session) = coverage_seed();
        let observer = &cdp.guards["T"].clone();
        cdp.absorb(receipt_event(observer, "L0", RECEIPT_URL, None));
        if first_completed {
            cdp.absorb(receipt_event(observer, "L0", RECEIPT_URL, Some(200)));
        }
        let mut hop = receipt_event(observer, "L0", next, None);
        hop["params"]["redirectResponse"] =
            json!({"url":redirect_from,"status":302,"headers":{"Location":next}});
        cdp.absorb(hop);
        cdp.absorb(receipt_event(observer, "L0", next, Some(200)));
        assert_eq!(
            observed_receipt(&cdp, &session, "L0", RECEIPT_URL).is_some(),
            expected,
            "{first_completed} {redirect_from}"
        );
    }
}

#[test]
fn coverage_receipt_stays_with_its_observer_session() {
    let (mut cdp, _, session) = coverage_seed();
    let observer = &cdp.guards["T"].clone();
    cdp.absorb(receipt_event(&session, "L0", RECEIPT_URL, None));
    cdp.absorb(receipt_event(&session, "L0", RECEIPT_URL, Some(200)));
    assert!(!cdp.coverage_responses.contains_key(&session));
    assert!(observed_receipt(&cdp, &session, "L0", RECEIPT_URL).is_none());
    cdp.absorb(receipt_event(observer, "L0", RECEIPT_URL, None));
    cdp.absorb(receipt_event(observer, "L0", RECEIPT_URL, Some(200)));
    let receipt = observed_receipt(&cdp, &session, "L0", RECEIPT_URL).unwrap();
    assert!(cdp.coverage_response_current(&session, &receipt));
    cdp.fixture_session_for("another-client", "another-target");
    assert!(!cdp.coverage_response_current("another-client", &receipt));
    assert!(cdp.coverage_response_current(&session, &receipt));
}

#[test]
fn inline_proof_needs_continuous_observation_of_the_committing_loader() {
    let url = "https://example.test/document";
    for (case, allowed) in [
        ("observed", true),
        ("late", false),
        ("already-committed", false),
        ("opened", false),
        ("tree-only", false),
        ("client-document", false),
        ("pending", false),
        ("failed", false),
        ("redirect-from", false),
        ("redirect-to", false),
        ("other-loader", true),
        ("client-first", false),
    ] {
        let (mut cdp, _, session) = coverage_seed();
        let guard = cdp.guards["T"].clone();
        let commit = json!({"method":"Page.frameNavigated","sessionId":guard,"params":{"frame":{
            "id":"T","loaderId":"NEW","url":url,"securityOrigin":"https://example.test"}}});
        if case == "already-committed" {
            cdp.absorb(commit.clone());
        }
        if case == "late" {
            cdp.coverage_responses
                .get_mut(&guard)
                .unwrap()
                .inline
                .stop();
        }
        coverage_network(
            &mut cdp,
            if case == "client-document" {
                &session
            } else {
                &guard
            },
            "NEW",
            "Document",
            "T",
            "NEW",
            url,
            false,
        );
        if case == "pending" || case == "failed" || case == "other-loader" {
            coverage_network(
                &mut cdp,
                &guard,
                "script",
                "Script",
                "T",
                if case == "other-loader" { "OLD" } else { "NEW" },
                url,
                false,
            );
        }
        if case == "failed" {
            cdp.absorb(json!({"method":"Network.loadingFailed","sessionId":guard,"params":{"requestId":"script","type":"Script"}}));
        }
        if case.starts_with("redirect-") {
            let (from, to) = if case == "redirect-from" {
                (url, RECEIPT_URL)
            } else {
                (RECEIPT_URL, url)
            };
            let mut hop = receipt_event(&guard, "NEW", to, None);
            hop["params"]["redirectResponse"] =
                json!({"url":from,"status":302,"headers":{"Location":to}});
            cdp.absorb(hop);
        }
        if case != "tree-only" {
            cdp.absorb(commit.clone());
        }
        if case == "opened" {
            let mut opened = commit;
            opened["method"] = json!("Page.documentOpened");
            cdp.absorb(opened);
        }
        if case == "late" {
            cdp.coverage_responses
                .get_mut(&guard)
                .unwrap()
                .inline
                .enable();
        }
        if case == "client-first" {
            coverage_network(
                &mut cdp, &session, "script", "Script", "T", "NEW", url, false,
            );
        }
        assert_eq!(
            cdp.coverage_inline(&session, "T", "NEW", url).is_some(),
            allowed,
            "{case}"
        );
    }
}

#[test]
fn coverage_receipt_navigation_retires_old_requests_and_resource_names() {
    for (transition, loader, next) in [
        ("Navigation", "L1", "https://ordinary.example/next.js"),
        ("BackForwardCacheRestore", "L0", RECEIPT_URL),
    ] {
        let (mut cdp, _, session) = coverage_seed();
        let observer = &cdp.guards["T"].clone();
        cdp.absorb(receipt_event(observer, "L0", RECEIPT_URL, None));
        cdp.absorb(receipt_event(observer, "L0", RECEIPT_URL, Some(200)));
        let old = observed_receipt(&cdp, &session, "L0", RECEIPT_URL).unwrap();
        cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":observer,"params":{"type":transition,
            "frame":{"id":"T","loaderId":loader,"url":"https://example.test/","securityOrigin":"https://example.test"}}}));
        assert!(
            !cdp.coverage_response_current(&session, &old),
            "{transition}"
        );
        cdp.absorb(receipt_event(observer, loader, next, None));
        cdp.absorb(receipt_event(observer, loader, next, Some(200)));
        let current = observed_receipt(&cdp, &session, loader, next).unwrap();
        assert!(cdp.coverage_response_current(&session, &current));
        assert!(
            !cdp.coverage_response_current(&session, &old),
            "request ID reused after {transition}"
        );
        if next != RECEIPT_URL {
            assert!(observed_receipt(&cdp, &session, "L0", RECEIPT_URL).is_none());
        }
    }
}
