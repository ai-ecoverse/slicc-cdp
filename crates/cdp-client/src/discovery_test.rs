fn discovery_client() -> (ChildShared, Cdp) {
    let (browser, mut cdp, _) = child_subscribed();
    browser.borrow_mut().navigate("P", "P", &format!("{CHILD_ORDINARY}/doc"));
    child_pump(&mut cdp, 60);
    (browser, cdp)
}

fn discovery_calls(browser: &ChildShared) -> Vec<Value> {
    browser.borrow().wire.iter().filter(|c| c["method"] == "Target.setDiscoverTargets").map(|c| c["params"].clone()).collect()
}

fn target_events(cdp: &Cdp, from: usize, id: &str) -> Vec<String> {
    cdp.events()[from..].iter().filter(|e| e.get("sessionId").is_none()
        && (e.pointer("/params/targetInfo/targetId") == Some(&json!(id)) || e.pointer("/params/targetId") == Some(&json!(id))))
        .map(|e| e["method"].as_str().unwrap_or("").to_string()).collect()
}

fn set_discovery(cdp: &mut Cdp, params: Value) {
    cdp.call("Target.setDiscoverTargets", params, None).unwrap();
    child_pump(cdp, 30);
}

#[test]
fn target_discovery_settings_stay_with_the_client_and_keep_the_browser_subscription() {
    for params in [json!({"discover":false}), json!({"discover":true,"filter":[{"type":"page"}]}), json!({"discover":true,"filter":[{"type":"worker","exclude":true},{}]})] {
        let (browser, mut cdp) = discovery_client();
        set_discovery(&mut cdp, params.clone());
        let calls = discovery_calls(&browser);
        assert!(calls.iter().all(|call| *call == json!({"discover":true}) || *call == json!({"discover":true,"filter":[{}]})), "{params}: {calls:?}");
        assert!(browser.borrow().discover, "{params}");
        let filter = browser.borrow().discover_filter.clone();
        assert!(filter == child_default_filter() || filter == vec![json!({})], "{params}: {filter:?}");
    }
}

#[test]
fn discovery_off_stops_target_events_for_the_client() {
    let (browser, mut cdp) = discovery_client();
    set_discovery(&mut cdp, json!({"discover":false}));
    let from = cdp.events().len();
    browser.borrow_mut().add_page("T2", &format!("{CHILD_ORDINARY}/one"));
    browser.borrow_mut().announce("T2");
    child_pump(&mut cdp, 60);
    browser.borrow_mut().rename("T2", &format!("{CHILD_ORDINARY}/two"));
    child_pump(&mut cdp, 60);
    browser.borrow_mut().destroy("T2");
    child_pump(&mut cdp, 60);
    assert_eq!(target_events(&cdp, from, "T2"), Vec::<String>::new());
    assert!(cdp.call("Target.getTargets", json!({}), None).is_ok());
}

#[test]
fn a_type_filter_limits_new_targets_and_keeps_updates_for_reported_ones() {
    let (browser, mut cdp) = discovery_client();
    set_discovery(&mut cdp, json!({"discover":true,"filter":[{"type":"page"}]}));
    let from = cdp.events().len();
    browser.borrow_mut().add_page("T2", "about:blank");
    browser.borrow_mut().announce("T2");
    browser.borrow_mut().add_target("SW", "service_worker", &format!("{CHILD_ORDINARY}/sw.js"), None);
    child_pump(&mut cdp, 60);
    assert_eq!(target_events(&cdp, from, "T2"), vec!["Target.targetCreated"]);
    assert_eq!(target_events(&cdp, from, "SW"), Vec::<String>::new());
    set_discovery(&mut cdp, json!({"discover":true,"filter":[{"type":"iframe"}]}));
    let from = cdp.events().len();
    browser.borrow_mut().rename("T2", &format!("{CHILD_ORDINARY}/two"));
    browser.borrow_mut().destroy("T2");
    child_pump(&mut cdp, 60);
    assert_eq!(target_events(&cdp, from, "T2"), vec!["Target.targetInfoChanged", "Target.targetDestroyed"]);
}

#[test]
fn discovery_on_reports_each_matching_target_once() {
    let (browser, mut cdp) = discovery_client();
    set_discovery(&mut cdp, json!({"discover":false}));
    browser.borrow_mut().add_page("T2", &format!("{CHILD_ORDINARY}/two"));
    browser.borrow_mut().announce("T2");
    browser.borrow_mut().add_target("SW", "service_worker", &format!("{CHILD_ORDINARY}/sw.js"), None);
    child_pump(&mut cdp, 60);
    let from = cdp.events().len();
    set_discovery(&mut cdp, json!({"discover":true,"filter":[{"type":"page"}]}));
    assert_eq!(target_events(&cdp, from, "T2"), vec!["Target.targetCreated"]);
    assert_eq!(target_events(&cdp, from, "P"), vec!["Target.targetCreated"]);
    assert_eq!(target_events(&cdp, from, "SW"), Vec::<String>::new());
    let from = cdp.events().len();
    set_discovery(&mut cdp, json!({"discover":true}));
    assert_eq!(target_events(&cdp, from, "T2"), Vec::<String>::new());
    assert_eq!(target_events(&cdp, from, "SW"), vec!["Target.targetCreated"]);
}

#[test]
fn an_unfiltered_discovery_request_also_reports_tab_and_browser_targets() {
    let (browser, mut cdp) = discovery_client();
    browser.borrow_mut().add_target("TAB", "tab", &format!("{CHILD_ORDINARY}/doc"), None);
    child_pump(&mut cdp, 30);
    let from = cdp.events().len();
    set_discovery(&mut cdp, json!({"discover":true,"filter":[{}]}));
    child_pump(&mut cdp, 30);
    assert_eq!(discovery_calls(&browser).last(), Some(&json!({"discover":true,"filter":[{}]})));
    assert_eq!(target_events(&cdp, from, "TAB"), vec!["Target.targetCreated"]);
    assert_eq!(target_events(&cdp, from, "P"), Vec::<String>::new());
}

#[test]
fn discovery_off_with_a_filter_is_answered_like_the_browser() {
    let (browser, mut cdp) = discovery_client();
    let before = discovery_calls(&browser);
    let error = cdp.call("Target.setDiscoverTargets", json!({"discover":false,"filter":[{"type":"page"}]}), None).unwrap_err();
    assert!(error.contains("Filter should not be present with `discover` is off"), "{error}");
    assert_eq!(discovery_calls(&browser), before);
    let from = cdp.events().len();
    browser.borrow_mut().add_page("T2", "about:blank");
    browser.borrow_mut().announce("T2");
    child_pump(&mut cdp, 60);
    assert_eq!(target_events(&cdp, from, "T2"), vec!["Target.targetCreated"]);
}

#[test]
fn a_client_that_never_sets_discovery_keeps_receiving_target_events() {
    let (browser, mut cdp) = discovery_client();
    let from = cdp.events().len();
    browser.borrow_mut().add_page("T2", &format!("{CHILD_ORDINARY}/one"));
    browser.borrow_mut().announce("T2");
    child_pump(&mut cdp, 60);
    browser.borrow_mut().rename("T2", &format!("{CHILD_ORDINARY}/two"));
    child_pump(&mut cdp, 60);
    browser.borrow_mut().destroy("T2");
    child_pump(&mut cdp, 60);
    assert_eq!(target_events(&cdp, from, "T2"), vec!["Target.targetCreated", "Target.targetInfoChanged", "Target.targetDestroyed"]);
}

#[test]
fn a_first_discovery_request_turns_the_browser_subscription_on_once() {
    let browser: ChildShared = std::rc::Rc::new(std::cell::RefCell::new(ChildBrowser::default()));
    browser.borrow_mut().add_page("P", &format!("{CHILD_ORDINARY}/doc"));
    let mut cdp = Cdp::from_transport(Box::new(ChildWire(browser.clone())));
    cdp.protect_origins(&[CHILD_PROTECTED]);
    set_discovery(&mut cdp, json!({"discover":true}));
    assert_eq!(discovery_calls(&browser), vec![json!({"discover":true})]);
    assert_eq!(target_events(&cdp, 0, "P"), vec!["Target.targetCreated"]);
    set_discovery(&mut cdp, json!({"discover":true}));
    crate::cdp::attach(&mut cdp, "P").unwrap();
    assert_eq!(discovery_calls(&browser), vec![json!({"discover":true})]);
    assert_eq!(target_events(&cdp, 0, "P").iter().filter(|m| *m == "Target.targetCreated").count(), 1);
}

#[test]
fn a_worker_whose_url_turns_protected_is_cut_under_any_discovery_setting() {
    for params in [json!({"discover":false}), json!({"discover":true,"filter":[{"type":"page"}]}), json!({"discover":true,"filter":[{"type":"worker","exclude":true},{}]})] {
        let (browser, mut cdp, _) = child_subscribed();
        set_discovery(&mut cdp, params.clone());
        browser.borrow_mut().navigate("P", "P", "https://echo.example/doc");
        child_pump(&mut cdp, 60);
        let delivered = browser.borrow_mut().spawn("worker", "P", "");
        child_pump(&mut cdp, 60);
        assert_eq!(delivered.len(), 1, "{params}");
        let child = delivered[0].clone();
        assert!(cdp.call_enable("Network.enable", json!({}), Some(&child)).is_ok(), "{params}");
        browser.borrow_mut().rename("W", &format!("{CHILD_PROTECTED}/worker.js"));
        child_pump(&mut cdp, 80);
        assert!(cdp.session_blocked(&child) && cdp.is_protected_target("W"), "{params}");
        assert!(!browser.borrow().sessions.contains_key(&child), "{params}");
        let mark = cdp.events().len();
        browser.borrow_mut().emit(Some(&child), "Network.requestWillBeSent", json!({"requestId":"R","loaderId":"","documentURL":"","request":{"url":format!("{CHILD_ORDINARY}/x"),"method":"GET","headers":{}},"timestamp":1.0,"wallTime":1.0,"initiator":{"type":"script"},"type":"Fetch"}));
        child_pump(&mut cdp, 40);
        assert!(!cdp.events()[mark..].iter().any(|e| e["sessionId"] == child.as_str()), "{params}");
    }
}
