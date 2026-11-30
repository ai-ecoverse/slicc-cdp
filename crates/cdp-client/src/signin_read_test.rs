struct SigninJarBackend { inbox: VecDeque<String>, jar: Value }
impl Transport for SigninJarBackend {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let message: Value = serde_json::from_str(text).unwrap();
        let result = match message["method"].as_str().unwrap() {
            "Network.getAllCookies" | "Network.getCookies" | "Storage.getCookies" | "Page.getCookies" => json!({"cookies":self.jar}),
            _ => json!({}),
        };
        let mut reply = json!({"id":message["id"],"result":result});
        if let Some(session) = message.get("sessionId") { reply["sessionId"] = session.clone(); }
        self.inbox.push_back(reply.to_string());
        Ok(())
    }
    fn recv_text(&mut self, _: Instant) -> Result<Option<String>, String> { Ok(self.inbox.pop_front()) }
}

fn signin_mixed_jar() -> Value {
    json!([
        {"name":"seven","value":"SEVEN_SECRET","domain":"seven.sliccy.ai","path":"/"},
        {"name":"vault","value":"VAULT_SECRET","domain":"vault.sliccy.ai","path":"/"},
        {"name":"bios","value":"BIOS_SECRET","domain":"bios.sliccy.ai","path":"/"},
        {"name":"parent","value":"SLICCY_PARENT_SECRET","domain":"sliccy.ai","path":"/"},
        {"name":"dotted","value":"SLICCY_DOTTED_SECRET","domain":".sliccy.ai","path":"/"},
        {"name":"chip","value":"SLICCY_PARTITION_SECRET","domain":"widget.example.test","path":"/","partitionKey":{"topLevelSite":"https://sliccy.ai","hasCrossSiteAncestor":true}},
        {"name":"host","value":"SIGNIN_HOST_VALUE","domain":"ims-na1.adobelogin.com","path":"/"},
        {"name":"signin","value":"SIGNIN_PARENT_VALUE","domain":".adobelogin.com","path":"/"},
        {"name":"signinchip","value":"SIGNIN_PARTITION_VALUE","domain":"widget.example.test","path":"/","partitionKey":{"topLevelSite":"https://adobelogin.com","hasCrossSiteAncestor":true}},
        {"name":"ordinary","value":"ORDINARY_VALUE","domain":".example.test","path":"/"}
    ])
}

const SIGNIN_PROTECTED_VALUES: &[&str] = &["SEVEN_SECRET", "VAULT_SECRET", "BIOS_SECRET", "SLICCY_PARENT_SECRET", "SLICCY_DOTTED_SECRET", "SLICCY_PARTITION_SECRET"];
const SIGNIN_OPEN_VALUES: &[&str] = &["SIGNIN_HOST_VALUE", "SIGNIN_PARENT_VALUE", "SIGNIN_PARTITION_VALUE", "ORDINARY_VALUE"];

fn signin_listing_protected() -> crate::protected::Protected {
    crate::protected::Protected::default().with_credential_origins(
        &["https://ims-na1.adobelogin.com", "https://ims-na1-stg1.adobelogin.com", "https://seven.sliccy.ai", "https://vault.sliccy.ai", "https://bios.sliccy.ai", "https://sliccy.ai", "https://ai", "https://bad_host.unlisted.test"],
        "slicc: refused: this origin holds sign-in credentials",
    )
}

fn signin_client(guard: crate::protected::Protected, har: bool) -> (Cdp, &'static str) {
    let mut cdp = Cdp::from_transport(Box::new(SigninJarBackend { inbox: VecDeque::new(), jar: signin_mixed_jar() }));
    cdp.guard = guard;
    if !har {
        cdp.fixture_session("S");
        return (cdp, "S");
    }
    cdp.fixture_session("H");
    cdp.session_targets.insert("H".into(), "T".into());
    cdp.targets.insert("T".into(), json!({"targetId":"T","type":"page","url":"https://example.test/"}));
    cdp.har_auto_attach("H").unwrap();
    assert!(cdp.notices.is_empty(), "{:?}", cdp.notices);
    (cdp, "H")
}

fn signin_guards() -> Vec<(&'static str, crate::protected::Protected)> {
    vec![("catalog list", crate::protected::Protected::default()), ("list naming protected origins", signin_listing_protected())]
}

fn signin_cookie_event_batch(cdp: &mut Cdp, session: &str, id: &str, url: &str) {
    cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":session,"params":{"requestId":id,"type":"XHR","documentURL":"https://example.test/","request":{"url":url,"method":"GET","headers":{"Accept":"*/*"}}}}));
    cdp.absorb(json!({"method":"Network.requestWillBeSentExtraInfo","sessionId":session,"params":{"requestId":id,"headers":{"Cookie":"host=SIGNIN_EXTRA_COOKIE","X-Control":"kept"},
        "associatedCookies":[
            {"blockedReasons":[],"cookie":{"name":"host","value":"SIGNIN_ASSOCIATED_VALUE","domain":".adobelogin.com","path":"/"}},
            {"blockedReasons":[],"cookie":{"name":"ordinary","value":"ORDINARY_ASSOCIATED_VALUE","domain":".example.test","path":"/"}},
            {"blockedReasons":[],"cookie":{"name":"seven","value":"SEVEN_ASSOCIATED_SECRET","domain":"seven.sliccy.ai","path":"/"}},
            {"blockedReasons":[],"cookie":{"name":"parent","value":"SLICCY_ASSOCIATED_SECRET","domain":".sliccy.ai","path":"/"}}
        ]}}));
    cdp.absorb(json!({"method":"Network.responseReceived","sessionId":session,"params":{"requestId":id,"type":"XHR","response":{"url":url,"status":200,
        "headers":{"Set-Cookie":"host=SIGNIN_RESPONSE_SET_COOKIE; Domain=.adobelogin.com","Content-Type":"text/plain"}}}}));
    cdp.absorb(json!({"method":"Network.responseReceivedExtraInfo","sessionId":session,"params":{"requestId":id,"statusCode":200,
        "headers":{"set-cookie":"host=SIGNIN_EXTRA_SET_COOKIE"},
        "blockedCookies":[
            {"blockedReasons":["SameSiteLax"],"cookieLine":"host=SIGNIN_BLOCKED_LINE; Domain=.adobelogin.com"},
            {"blockedReasons":["SameSiteLax"],"cookieLine":"parent=SLICCY_BLOCKED_SECRET; Domain=.sliccy.ai"}
        ],
        "exemptedCookies":[
            {"exemptionReason":"None","cookieLine":"host=SIGNIN_EXEMPT_LINE","cookie":{"name":"host","value":"SIGNIN_EXEMPT_LINE","domain":"ims-na1.adobelogin.com","path":"/"}},
            {"exemptionReason":"None","cookieLine":"vault=VAULT_EXEMPT_SECRET","cookie":{"name":"vault","value":"VAULT_EXEMPT_SECRET","domain":"vault.sliccy.ai","path":"/"}}
        ]}}));
    cdp.absorb(json!({"method":"Network.loadingFinished","sessionId":session,"params":{"requestId":id,"timestamp":1.0}}));
}

#[test]
fn signin_read_protected_row_events_and_commands_stay_guarded() {
    for (label, guard) in signin_guards() {
        let listing = label != "catalog list";
        for har in [false, true] {
            let (mut cdp, session) = signin_client(guard.clone(), har);
            for (method, params) in [
                ("Network.getAllCookies", json!({})),
                ("Network.getCookies", json!({})),
                ("Network.getCookies", json!({"urls":["https://vault.sliccy.ai/","https://seven.sliccy.ai/","https://ims-na1.adobelogin.com/"]})),
                ("Storage.getCookies", json!({})),
                ("Page.getCookies", json!({"urls":["https://bios.sliccy.ai/"]})),
            ] {
                let result = cdp.call(method, params.clone(), Some(session)).unwrap();
                let names: Vec<&str> = result["cookies"].as_array().unwrap().iter().map(|cookie| cookie["name"].as_str().unwrap()).collect();
                assert_eq!(names, ["host", "signin", "signinchip", "ordinary"], "{label} har={har} {method} {params}");
                let text = result.to_string();
                for value in SIGNIN_PROTECTED_VALUES { assert!(!text.contains(value), "{label} har={har} {method} {value}: {text}"); }
                for value in SIGNIN_OPEN_VALUES { assert!(text.contains(value), "{label} har={har} {method} {value}: {text}"); }
            }
            let signin = "slicc: refused: this origin holds sign-in credentials\n";
            for (method, params, listed) in [
                ("Network.setCookie", json!({"name":"x","value":"y","domain":".sliccy.ai","path":"/"}), signin),
                ("Network.setCookie", json!({"name":"x","value":"y","url":"https://vault.sliccy.ai/"}), super::COOKIES),
                ("Network.setCookies", json!({"cookies":[{"name":"x","value":"y","domain":"seven.sliccy.ai","path":"/"}]}), signin),
                ("Network.deleteCookies", json!({"name":"x","domain":"sliccy.ai"}), signin),
                ("Storage.setCookies", json!({"cookies":[{"name":"x","value":"y","domain":"example.test","path":"/","partitionKey":{"topLevelSite":"https://sliccy.ai","hasCrossSiteAncestor":true}}]}), signin),
            ] {
                let expected = if listing { listed } else { super::COOKIES };
                assert_eq!(cdp.call(method, params.clone(), Some(session)).unwrap_err(), expected, "{label} har={har} {method} {params}");
            }
            for method in ["Network.getCookies", "Page.getCookies"] {
                let err = cdp.call(method, json!({"urls":["http://exa mple.sliccy.ai/"]}), Some(session)).unwrap_err();
                assert_eq!(err, format!("{}\n", cdp.guard.refusal_for_url("http://exa mple.sliccy.ai/")), "{label} har={har} {method}");
            }
            signin_cookie_event_batch(&mut cdp, session, "R", "https://shop.example.test/api");
            let before = cdp.events().len();
            signin_cookie_event_batch(&mut cdp, session, "V", "https://vault.sliccy.ai/api");
            let text = serde_json::to_string(cdp.events()).unwrap();
            assert!(!text.contains("vault.sliccy.ai/api"), "{label} har={har}: {text}");
            assert!(cdp.events()[before..].iter().all(|event| event["params"]["requestId"] != "V" || event["method"] == "Network.loadingFailed"), "{label} har={har}: {text}");
            for value in ["SEVEN_ASSOCIATED_SECRET", "SLICCY_ASSOCIATED_SECRET", "SLICCY_BLOCKED_SECRET", "VAULT_EXEMPT_SECRET"] {
                assert!(!text.contains(value), "{label} har={har} {value}: {text}");
            }
            for value in ["SIGNIN_ASSOCIATED_VALUE", "ORDINARY_ASSOCIATED_VALUE", "SIGNIN_BLOCKED_LINE", "SIGNIN_EXEMPT_LINE", "SIGNIN_RESPONSE_SET_COOKIE", "SIGNIN_EXTRA_SET_COOKIE"] {
                assert!(text.contains(value), "{label} har={har} {value}: {text}");
            }
            assert_eq!(text.contains("SIGNIN_EXTRA_COOKIE"), !listing, "{label} har={har}: {text}");
        }
    }
}

#[test]
fn signin_read_protected_row_list_entries_nested_in_a_urlless_event_leave() {
    for (label, guard) in signin_guards() {
        let (mut cdp, session) = signin_client(guard, false);
        cdp.absorb(json!({"method":"Network.requestWillBeSentExtraInfo","sessionId":session,"params":{"headers":{"Cookie":"a=URLLESS_COOKIE"},"nested":{"associatedCookies":[
            {"blockedReasons":[],"cookie":{"name":"seven","value":"NESTED_SEVEN_SECRET","domain":"seven.sliccy.ai","path":"/"}},
            {"blockedReasons":[],"cookie":{"name":"ordinary","value":"NESTED_ORDINARY_VALUE","domain":".example.test","path":"/"}}
        ]}}}));
        let text = serde_json::to_string(cdp.events()).unwrap();
        assert!(!text.contains("NESTED_SEVEN_SECRET") && !text.contains("URLLESS_COOKIE"), "{label}: {text}");
        assert!(text.contains("NESTED_ORDINARY_VALUE"), "{label}: {text}");
    }
}

#[test]
fn signin_read_hosts_overlapping_a_protected_host_stay_guarded_on_events_and_reads() {
    let mut cdp = Cdp::from_transport(Box::new(SigninJarBackend { inbox: VecDeque::new(), jar: json!([
        {"name":"apex","value":"APEX_LISTED_SECRET","domain":".ai","path":"/"},
        {"name":"under","value":"UNDERSCORE_LISTED_SECRET","domain":"bad_host.unlisted.test","path":"/"},
        {"name":"signin","value":"SIGNIN_PARENT_VALUE","domain":".adobelogin.com","path":"/"}
    ]) }));
    cdp.guard = signin_listing_protected();
    cdp.fixture_session("S");
    let result = cdp.call("Network.getAllCookies", json!({}), Some("S")).unwrap();
    let names: Vec<&str> = result["cookies"].as_array().unwrap().iter().map(|cookie| cookie["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["signin"], "{result}");
    for (id, url, secret) in [("B", "https://bad_host.unlisted.test/login", "UNDERSCORE"), ("C", "https://deep.bad_host.unlisted.test/login", "DEEP")] {
        cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":"S","params":{"requestId":id,"type":"XHR","documentURL":"https://example.test/","request":{"url":url,"method":"GET","headers":{}}}}));
        cdp.absorb(json!({"method":"Network.requestWillBeSentExtraInfo","sessionId":"S","params":{"requestId":id,"headers":{"Cookie":format!("k={secret}_EVENT_COOKIE")}}}));
        cdp.absorb(json!({"method":"Network.responseReceived","sessionId":"S","params":{"requestId":id,"type":"XHR","response":{"url":url,"status":200,"headers":{"Set-Cookie":format!("k={secret}_EVENT_SET_COOKIE")}}}}));
        let text = serde_json::to_string(cdp.events()).unwrap();
        assert!(text.contains(url), "{url}: {text}");
        assert!(!text.contains(&format!("{secret}_EVENT")), "{url}: {text}");
    }
    let url = "https://ims-na1.adobelogin.com/ims/check";
    cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":"S","params":{"requestId":"I","type":"XHR","documentURL":"https://example.test/","request":{"url":url,"method":"GET","headers":{}}}}));
    cdp.absorb(json!({"method":"Network.requestWillBeSentExtraInfo","sessionId":"S","params":{"requestId":"I","headers":{"Cookie":"host=SIGNIN_EXTRA_COOKIE"},
        "associatedCookies":[{"blockedReasons":[],"cookie":{"name":"host","value":"SIGNIN_ASSOCIATED_VALUE","domain":".adobelogin.com","path":"/"}}]}}));
    cdp.absorb(json!({"method":"Network.responseReceived","sessionId":"S","params":{"requestId":"I","type":"XHR","response":{"url":url,"status":200,"headers":{"Set-Cookie":"host=SIGNIN_RESPONSE_SET_COOKIE; Domain=.adobelogin.com"}}}}));
    cdp.absorb(json!({"method":"Network.responseReceivedExtraInfo","sessionId":"S","params":{"requestId":"I","statusCode":200,"headers":{"set-cookie":"host=SIGNIN_EXTRA_SET_COOKIE"}}}));
    let text = serde_json::to_string(cdp.events()).unwrap();
    for value in ["SIGNIN_EXTRA_COOKIE", "SIGNIN_RESPONSE_SET_COOKIE", "SIGNIN_EXTRA_SET_COOKIE", "SIGNIN_ASSOCIATED_VALUE"] {
        assert!(text.contains(value), "{value}: {text}");
    }
}

#[test]
fn signin_read_redaction_after_a_cookie_read_hides_only_protected_values() {
    let (mut cdp, session) = signin_client(crate::protected::Protected::default(), false);
    cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":session,"params":{"requestId":"R","type":"XHR","documentURL":"https://example.test/","request":{"url":"https://example.test/api","method":"GET","headers":{}}}}));
    cdp.absorb(json!({"method":"Network.requestWillBeSentExtraInfo","sessionId":session,"params":{"requestId":"R","headers":{"Cookie":"seven=SEVEN_SECRET; host=SIGNIN_HOST_VALUE; ordinary=ORDINARY_VALUE"}}}));
    cdp.absorb(json!({"method":"Network.responseReceived","sessionId":session,"params":{"requestId":"R","type":"XHR","response":{"url":"https://example.test/api","status":200,"headers":{"Set-Cookie":"signin=SIGNIN_PARENT_VALUE; Domain=.adobelogin.com"}}}}));
    cdp.call("Network.getAllCookies", json!({}), Some(session)).unwrap();
    let extra = event_params(&cdp, "Network.requestWillBeSentExtraInfo").clone();
    assert_eq!(extra["headers"]["Cookie"], "[redacted]", "{extra}");
    let response = event_params(&cdp, "Network.responseReceived").clone();
    assert_eq!(response["response"]["headers"]["Set-Cookie"], "signin=SIGNIN_PARENT_VALUE; Domain=.adobelogin.com", "{response}");
    let text = serde_json::to_string(cdp.events()).unwrap();
    assert!(!text.contains("SEVEN_SECRET"), "{text}");
    let (mut cdp, session) = signin_client(crate::protected::Protected::default(), false);
    cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":session,"params":{"requestId":"R","type":"XHR","documentURL":"https://example.test/","request":{"url":"https://example.test/api","method":"GET","headers":{}}}}));
    cdp.absorb(json!({"method":"Network.requestWillBeSentExtraInfo","sessionId":session,"params":{"requestId":"R","headers":{"Cookie":"host=SIGNIN_HOST_VALUE; ordinary=ORDINARY_VALUE"}}}));
    cdp.call("Network.getAllCookies", json!({}), Some(session)).unwrap();
    let extra = event_params(&cdp, "Network.requestWillBeSentExtraInfo").clone();
    assert_eq!(extra["headers"]["Cookie"], "host=SIGNIN_HOST_VALUE; ordinary=ORDINARY_VALUE", "{extra}");
}

#[test]
fn signin_read_console_values_seen_only_in_a_protected_set_cookie_leave_after_a_cookie_read() {
    let (mut cdp, session) = signin_client(crate::protected::Protected::default(), false);
    cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":session,"params":{"requestId":"R","type":"XHR","documentURL":"https://example.test/","request":{"url":"https://example.test/api","method":"GET","headers":{}}}}));
    cdp.absorb(json!({"method":"Network.responseReceived","sessionId":session,"params":{"requestId":"R","type":"XHR","response":{"url":"https://example.test/api","status":200,
        "headers":{"Set-Cookie":"vaultonly=VAULT_ONLY_SET_COOKIE; Domain=vault.sliccy.ai; Path=/\nopen=OPEN_ONLY_SET_COOKIE; Domain=.example.test; Path=/"}}}}));
    cdp.absorb(json!({"method":"Runtime.consoleAPICalled","sessionId":session,"params":{"type":"log","args":[{"type":"string","value":"seen VAULT_ONLY_SET_COOKIE"}]}}));
    cdp.absorb(json!({"method":"Runtime.consoleAPICalled","sessionId":session,"params":{"type":"log","args":[{"type":"string","value":"seen OPEN_ONLY_SET_COOKIE"}]}}));
    assert!(cdp.events().iter().any(|event| event["method"] == "Runtime.consoleAPICalled" && event.to_string().contains("VAULT_ONLY_SET_COOKIE")));
    cdp.call("Network.getAllCookies", json!({}), Some(session)).unwrap();
    let consoles: Vec<String> = cdp.events().iter().filter(|event| event["method"] == "Runtime.consoleAPICalled").map(Value::to_string).collect();
    assert_eq!(consoles.len(), 1, "{consoles:?}");
    assert!(consoles[0].contains("OPEN_ONLY_SET_COOKIE") && !consoles[0].contains("VAULT_ONLY_SET_COOKIE"), "{consoles:?}");
}

#[test]
fn signin_read_extra_info_before_or_without_its_request() {
    for har in [false, true] {
        let (mut cdp, session) = signin_client(crate::protected::Protected::default(), har);
        cdp.absorb(json!({"method":"Network.requestWillBeSentExtraInfo","sessionId":session,"params":{"headers":{"Cookie":"host=NO_ID_COOKIE","X-Control":"kept"}}}));
        cdp.absorb(json!({"method":"Network.responseReceivedExtraInfo","sessionId":session,"params":{"statusCode":200,"headers":{"Set-Cookie":"host=NO_ID_SET_COOKIE","X-Control":"kept"}}}));
        let text = serde_json::to_string(cdp.events()).unwrap();
        assert_eq!(cdp.events().len(), 2, "har={har}: {text}");
        assert!(!text.contains("NO_ID_COOKIE") && !text.contains("NO_ID_SET_COOKIE") && text.matches("X-Control").count() == 2, "har={har}: {text}");
        cdp.absorb(json!({"method":"Network.requestWillBeSentExtraInfo","sessionId":session,"params":{"requestId":"E","headers":{"Cookie":"host=EARLY_SIGNIN_COOKIE"}}}));
        cdp.absorb(json!({"method":"Network.responseReceivedExtraInfo","sessionId":session,"params":{"requestId":"E","statusCode":200,"headers":{"Set-Cookie":"host=EARLY_SIGNIN_SET_COOKIE"}}}));
        assert_eq!(cdp.events().len(), 2, "har={har}: early ExtraInfo is held until its request");
        cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":session,"params":{"requestId":"E","type":"XHR","documentURL":"https://example.test/","request":{"url":"https://ims-na1.adobelogin.com/ims/check","method":"GET","headers":{}}}}));
        let text = serde_json::to_string(cdp.events()).unwrap();
        assert_eq!(cdp.events().len(), 5, "har={har}: {text}");
        assert!(text.contains("EARLY_SIGNIN_COOKIE") && text.contains("EARLY_SIGNIN_SET_COOKIE"), "har={har}: {text}");
        cdp.absorb(json!({"method":"Network.requestWillBeSentExtraInfo","sessionId":session,"params":{"requestId":"N","headers":{"Cookie":"host=ORPHAN_COOKIE"}}}));
        let text = serde_json::to_string(cdp.events()).unwrap();
        assert_eq!(cdp.events().len(), 5, "har={har}: an ExtraInfo whose request never arrives is never delivered: {text}");
        assert!(!text.contains("ORPHAN_COOKIE"), "har={har}: {text}");
    }
}

