const IDP: &str = "https://ims-na1.adobelogin.com";
const IDP_STAGE: &str = "https://ims-na1-stg1.adobelogin.com";
const CUSTOM: &str = "https://idp.example.test";
const ADOBE_AUTH: &str = "https://auth.services.adobe.com";
const ADOBE_ID: &str = "https://adobeid-na1.services.adobe.com";

struct CookieJarBackend { inbox: VecDeque<String>, jar: Value }
impl Transport for CookieJarBackend {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let message: Value = serde_json::from_str(text).unwrap();
        let result = match message["method"].as_str().unwrap() {
            "Network.getAllCookies" | "Network.getCookies" | "Storage.getCookies" | "Page.getCookies" => json!({"cookies":self.jar}),
            _ => json!({}),
        };
        self.inbox.push_back(json!({"id":message["id"],"result":result}).to_string());
        Ok(())
    }
    fn recv_text(&mut self, _: Instant) -> Result<Option<String>, String> { Ok(self.inbox.pop_front()) }
}

fn mixed_jar() -> Value {
    json!([
        {"name":"seven","value":"SEVEN_HOST_SECRET","domain":"seven.sliccy.ai","path":"/"},
        {"name":"vault","value":"VAULT_HOST_SECRET","domain":".vault.sliccy.ai","path":"/"},
        {"name":"parent","value":"SLICCY_PARENT_SECRET","domain":".sliccy.ai","path":"/"},
        {"name":"bare","value":"SLICCY_BARE_SECRET","domain":"sliccy.ai","path":"/"},
        {"name":"seven_chip","value":"SLICCY_PARTITION_SECRET","domain":"widget.example.test","path":"/","partitionKey":{"topLevelSite":"https://sliccy.ai","hasCrossSiteAncestor":true}},
        {"name":"seven_chip_site","value":"SLICCY_SITE_PARTITION_SECRET","domain":"widget.example.test","path":"/","partitionKey":"https://sliccy.ai"},
        {"name":"host","value":"IDP_HOST_KEPT","domain":"ims-na1.adobelogin.com","path":"/"},
        {"name":"dotted","value":"IDP_DOTTED_KEPT","domain":".ims-na1.adobelogin.com","path":"/"},
        {"name":"idp_parent","value":"IDP_PARENT_KEPT","domain":".adobelogin.com","path":"/"},
        {"name":"stage","value":"IDP_STAGE_KEPT","domain":"IMS-NA1-STG1.ADOBELOGIN.COM.","path":"/"},
        {"name":"idp_chip","value":"IDP_PARTITION_KEPT","domain":"widget.example.test","path":"/","partitionKey":{"topLevelSite":"https://adobelogin.com","hasCrossSiteAncestor":true}},
        {"name":"idp_chip_site","value":"IDP_SITE_PARTITION_KEPT","domain":"widget.example.test","path":"/","partitionKey":"https://adobelogin.com"},
        {"name":"custom","value":"CUSTOM_IDP_KEPT","domain":"idp.example.test","path":"/"},
        {"name":"auth","value":"ADOBE_AUTH_KEPT","domain":"auth.services.adobe.com","path":"/"},
        {"name":"adobe","value":"ADOBE_PARENT_KEPT","domain":".adobe.com","path":"/"},
        {"name":"ordinary","value":"ORDINARY_KEPT","domain":".example.test","path":"/"},
        {"name":"partitioned","value":"PARTITION_KEPT","domain":"widget.example.test","path":"/","partitionKey":{"topLevelSite":"https://example.test","hasCrossSiteAncestor":true}}
    ])
}

const PROTECTED_JAR_SECRETS: [&str; 6] = ["SEVEN_HOST_SECRET", "VAULT_HOST_SECRET", "SLICCY_PARENT_SECRET", "SLICCY_BARE_SECRET", "SLICCY_PARTITION_SECRET", "SLICCY_SITE_PARTITION_SECRET"];
const SIGN_IN_JAR_KEPT: [&str; 7] = ["IDP_HOST_KEPT", "IDP_DOTTED_KEPT", "IDP_PARENT_KEPT", "IDP_STAGE_KEPT", "IDP_PARTITION_KEPT", "IDP_SITE_PARTITION_KEPT", "CUSTOM_IDP_KEPT"];
const ORDINARY_JAR_KEPT: [&str; 4] = ["ADOBE_AUTH_KEPT", "ADOBE_PARENT_KEPT", "ORDINARY_KEPT", "PARTITION_KEPT"];

fn jar_backend() -> Cdp {
    let mut cdp = Cdp::from_transport(Box::new(CookieJarBackend { inbox: VecDeque::new(), jar: mixed_jar() }));
    cdp.fixture_session("S");
    cdp
}

fn jar_values(result: &Value) -> Vec<String> {
    result["cookies"].as_array().unwrap().iter().map(|cookie| cookie["value"].as_str().unwrap().to_string()).collect()
}

#[test]
fn cookie_readers_keep_sign_in_cookies_and_drop_exactly_the_protected_ones() {
    let expected: Vec<String> = mixed_jar().as_array().unwrap().iter()
        .map(|cookie| cookie["value"].as_str().unwrap().to_string())
        .filter(|value| !PROTECTED_JAR_SECRETS.contains(&value.as_str()))
        .collect();
    assert_eq!(expected.len(), SIGN_IN_JAR_KEPT.len() + ORDINARY_JAR_KEPT.len());
    for (method, params) in [
        ("Network.getAllCookies", json!({})),
        ("Network.getCookies", json!({})),
        ("Network.getCookies", json!({"urls":[format!("{IDP}/ims/authorize"), format!("{CUSTOM}/"), "https://example.test/"]})),
        ("Network.getCookies", json!({"urls":[format!("{IDP}/ims/authorize"), "https://seven.sliccy.ai/"]})),
        ("Storage.getCookies", json!({})),
        ("Page.getCookies", json!({})),
        ("Page.getCookies", json!({"urls":[format!("{IDP_STAGE}/")]})),
    ] {
        let mut cdp = jar_backend();
        let result = cdp.call(method, params.clone(), Some("S")).unwrap();
        assert_eq!(jar_values(&result), expected, "{method} {params}");
    }
}

#[test]
fn parent_domain_cookies_of_an_extra_protected_host_are_dropped_beside_sign_in_ones() {
    let jar = json!([
        {"name":"tray","value":"TRAY_HOST_SECRET","domain":"tray.leader.test","path":"/"},
        {"name":"parent","value":"LEADER_PARENT_SECRET","domain":".leader.test","path":"/"},
        {"name":"bare","value":"LEADER_BARE_SECRET","domain":"leader.test","path":"/"},
        {"name":"sibling","value":"SIBLING_KEPT","domain":"other.leader.test","path":"/"},
        {"name":"idp_parent","value":"IDP_PARENT_KEPT","domain":".adobelogin.com","path":"/"},
        {"name":"custom","value":"CUSTOM_IDP_KEPT","domain":"idp.example.test","path":"/"}
    ]);
    for method in ["Network.getAllCookies", "Network.getCookies", "Storage.getCookies", "Page.getCookies"] {
        let mut cdp = Cdp::from_transport(Box::new(CookieJarBackend { inbox: VecDeque::new(), jar: jar.clone() }));
        cdp.protect_origins(&["https://tray.leader.test"]);
        cdp.fixture_session("S");
        let result = cdp.call(method, json!({}), Some("S")).unwrap();
        assert_eq!(jar_values(&result), ["SIBLING_KEPT", "IDP_PARENT_KEPT", "CUSTOM_IDP_KEPT"], "{method}");
    }
}

#[test]
fn page_get_cookies_forwards_unchanged_and_preserves_unsupported_method_errors() {
    use std::cell::RefCell;
    use std::rc::Rc;

    struct Recording {
        inbox: VecDeque<String>,
        sent: Rc<RefCell<Vec<Value>>>,
        reply: Value,
    }

    impl Transport for Recording {
        fn send_text(&mut self, text: &str) -> Result<(), String> {
            let message: Value = serde_json::from_str(text).unwrap();
            self.sent.borrow_mut().push(message.clone());
            let mut reply = self.reply.clone();
            reply["id"] = message["id"].clone();
            if let Some(session) = message.get("sessionId") {
                reply["sessionId"] = session.clone();
            }
            self.inbox.push_back(reply.to_string());
            Ok(())
        }

        fn recv_text(&mut self, _: Instant) -> Result<Option<String>, String> {
            Ok(self.inbox.pop_front())
        }
    }

    let urls = json!([format!("{IDP}/ims/authorize"), "https://example.test/"]);
    let params = json!({"urls": urls.clone()});
    let sent = Rc::new(RefCell::new(Vec::new()));
    let mut unsupported = Cdp::from_transport(Box::new(Recording {
        inbox: VecDeque::new(),
        sent: Rc::clone(&sent),
        reply: json!({"error":{"code":-32601,"message":"'Page.getCookies' wasn't found"}}),
    }));
    unsupported.fixture_session("S");
    let err = unsupported
        .call("Page.getCookies", params.clone(), Some("S"))
        .unwrap_err();
    assert!(
        err.starts_with("Page.getCookies: 'Page.getCookies' wasn't found"),
        "unsupported-method error must keep the original method name: {err}"
    );
    let wire = sent.borrow().clone();
    assert_eq!(wire.len(), 1, "{wire:?}");
    assert_eq!(wire[0]["method"], "Page.getCookies", "{wire:?}");
    assert_eq!(wire[0]["params"]["urls"], urls, "{wire:?}");
    assert_eq!(wire[0]["sessionId"], "S", "{wire:?}");

    sent.borrow_mut().clear();
    let mut supported = Cdp::from_transport(Box::new(Recording {
        inbox: VecDeque::new(),
        sent: Rc::clone(&sent),
        reply: json!({"result":{"cookies":mixed_jar()}}),
    }));
    supported.fixture_session("S");
    let result = supported
        .call("Page.getCookies", params.clone(), Some("S"))
        .unwrap();
    let text = result.to_string();
    for secret in PROTECTED_JAR_SECRETS {
        assert!(!text.contains(secret), "supported Page.getCookies leaked {secret}: {text}");
    }
    for kept in SIGN_IN_JAR_KEPT.iter().chain(ORDINARY_JAR_KEPT.iter()) {
        assert!(text.contains(kept), "supported Page.getCookies dropped {kept}: {text}");
    }
    let wire = sent.borrow().clone();
    assert_eq!(wire.len(), 1, "{wire:?}");
    assert_eq!(wire[0]["params"], params, "{wire:?}");
}

#[test]
fn sign_in_cookie_writes_are_forwarded_and_protected_writes_stay_refused() {
    for (method, params) in [
        ("Network.setCookie", json!({"name":"x","value":"y","url":format!("{IDP}/")})),
        ("Network.setCookie", json!({"name":"x","value":"y","url":"http://ims-na1.adobelogin.com:8443/"})),
        ("Network.setCookie", json!({"name":"x","value":"y","domain":".adobelogin.com","path":"/"})),
        ("Network.setCookie", json!({"name":"x","value":"y","domain":"IMS-NA1.ADOBELOGIN.COM.","path":"/"})),
        ("Network.setCookie", json!({"name":"x","value":"y","url":"https://example.test/","partitionKey":{"topLevelSite":"https://adobelogin.com","hasCrossSiteAncestor":true}})),
        ("Network.setCookie", json!({"name":"x","value":"y","url":format!("{CUSTOM}/")})),
        ("Network.setCookies", json!({"cookies":[{"name":"a","value":"b","url":"https://example.test/"},{"name":"x","value":"y","domain":"ims-na1-stg1.adobelogin.com"}]})),
        ("Network.deleteCookies", json!({"name":"x","url":format!("{IDP}/")})),
        ("Network.deleteCookies", json!({"name":"x","url":"https://auth.adobelogin.com/"})),
        ("Network.deleteCookies", json!({"name":"x","domain":"adobelogin.com"})),
        ("Network.deleteCookies", json!({"name":"x","domain":"example.test","partitionKey":{"topLevelSite":"https://adobelogin.com","hasCrossSiteAncestor":true}})),
        ("Page.deleteCookie", json!({"cookieName":"x","url":format!("{IDP_STAGE}/")})),
        ("Storage.setCookies", json!({"cookies":[{"name":"x","value":"y","domain":".adobelogin.com","path":"/"}]})),
        ("Storage.setCookies", json!({"cookies":[{"name":"x","value":"y","domain":"idp.example.test","path":"/"}]})),
    ] {
        let result = url_backend("about:blank").call(method, params.clone(), Some("S"));
        assert!(result.is_ok(), "{method} {params}: {result:?}");
    }
    for (method, params) in [
        ("Network.setCookie", json!({"name":"x","value":"y","url":"https://seven.sliccy.ai/"})),
        ("Network.setCookie", json!({"name":"x","value":"y","domain":".sliccy.ai","path":"/"})),
        ("Network.setCookie", json!({"name":"x","value":"y","url":"https://example.test/","partitionKey":{"topLevelSite":"https://sliccy.ai","hasCrossSiteAncestor":true}})),
        ("Network.setCookies", json!({"cookies":[{"name":"a","value":"b","url":format!("{IDP}/")},{"name":"x","value":"y","domain":"vault.sliccy.ai"}]})),
        ("Network.deleteCookies", json!({"name":"x","domain":"sliccy.ai"})),
        ("Storage.setCookies", json!({"cookies":[{"name":"x","value":"y","domain":".adobelogin.com","path":"/"},{"name":"x","value":"y","domain":".sliccy.ai","path":"/"}]})),
    ] {
        let result = url_backend("about:blank").call(method, params.clone(), Some("S"));
        assert!(result.unwrap_err().starts_with("slicc: refused:"), "{method} {params}");
    }
    for method in ["Network.clearBrowserCookies", "Storage.clearCookies"] {
        assert!(url_backend("about:blank").call(method, json!({}), Some("S")).unwrap_err().starts_with("slicc: refused:"), "{method}");
    }
}

fn idp_request(id: &str, url: &str) -> Value {
    json!({"method":"Network.requestWillBeSent","sessionId":"S","params":{"requestId":id,"type":"XHR","documentURL":"https://example.test/","request":{"url":url,"method":"GET","headers":{"Cookie":"sid=IDP_REQUEST_KEPT"}}}})
}

#[test]
fn sign_in_request_and_response_cookie_headers_are_delivered_in_events() {
    for url in [format!("{IDP}/ims/check"), "http://ims-na1-stg1.adobelogin.com:8080/x".to_string(), "https://auth.adobelogin.com/x".to_string(), format!("{CUSTOM}/x"), "wss://ims-na1.adobelogin.com/socket".to_string()] {
        let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
        cdp.absorb(idp_request("R", &url));
        cdp.absorb(json!({"method":"Network.requestWillBeSentExtraInfo","sessionId":"S","params":{"requestId":"R","headers":{"cookie":"sid=IDP_EXTRA_KEPT","X-Control":"kept"},
            "associatedCookies":[{"blockedReasons":[],"cookie":{"name":"sid","value":"IDP_ASSOCIATED_KEPT","domain":".adobelogin.com","path":"/"}},
                {"blockedReasons":[],"cookie":{"name":"chip","value":"IDP_PARTITION_ASSOCIATED_KEPT","domain":"widget.example.test","path":"/","partitionKey":{"topLevelSite":"https://adobelogin.com","hasCrossSiteAncestor":true}}},
                {"blockedReasons":[],"cookie":{"name":"seven","value":"SEVEN_ASSOCIATED_SECRET","domain":".sliccy.ai","path":"/"}},
                {"blockedReasons":[],"cookie":{"name":"chip","value":"SEVEN_PARTITION_SECRET","domain":"widget.example.test","path":"/","partitionKey":{"topLevelSite":"https://sliccy.ai","hasCrossSiteAncestor":true}}}]}}));
        cdp.absorb(json!({"method":"Network.responseReceived","sessionId":"S","params":{"requestId":"R","type":"XHR","response":{"url":url,"status":200,
            "headers":{"Set-Cookie":"sid=IDP_RESPONSE_KEPT; Domain=.adobelogin.com","Content-Type":"text/plain"},
            "headersText":"HTTP/1.1 200 OK\r\nSet-Cookie: sid=IDP_TEXT_KEPT\r\nContent-Type: text/plain\r\n",
            "requestHeaders":{"Cookie":"sid=IDP_REQUEST_HEADERS_KEPT"},"requestHeadersText":"GET / HTTP/1.1\r\nCookie: sid=IDP_REQUEST_TEXT_KEPT\r\n"}}}));
        cdp.absorb(json!({"method":"Network.responseReceivedExtraInfo","sessionId":"S","params":{"requestId":"R","statusCode":200,
            "headers":{"set-cookie":"sid=IDP_EXTRA_RESPONSE_KEPT"},"headersText":"HTTP/1.1 200 OK\nset-cookie: sid=IDP_EXTRA_TEXT_KEPT\n",
            "blockedCookies":[{"blockedReasons":["SameSiteLax"],"cookieLine":"sid=IDP_BLOCKED_KEPT"},{"blockedReasons":["SameSiteLax"],"cookieLine":"sid=SEVEN_BLOCKED_SECRET; Domain=.sliccy.ai"}],
            "exemptedCookies":[{"exemptionReason":"None","cookieLine":"sid=IDP_EXEMPT_KEPT","cookie":{"name":"sid","value":"IDP_EXEMPT_KEPT","domain":"ims-na1.adobelogin.com","path":"/"}},
                {"exemptionReason":"None","cookie":{"name":"sid","value":"VAULT_EXEMPT_SECRET","domain":"vault.sliccy.ai","path":"/"}}]}}));
        cdp.absorb(json!({"method":"Network.webSocketWillSendHandshakeRequest","sessionId":"S","params":{"requestId":"R","request":{"headers":{"Cookie":"sid=IDP_SOCKET_KEPT"}}}}));
        cdp.absorb(json!({"method":"Network.loadingFinished","sessionId":"S","params":{"requestId":"R","timestamp":1.0}}));
        let text = serde_json::to_string(cdp.events()).unwrap();
        assert!(!text.contains("_SECRET"), "{url}: {text}");
        for kept in ["IDP_REQUEST_KEPT", "IDP_EXTRA_KEPT", "IDP_ASSOCIATED_KEPT", "IDP_PARTITION_ASSOCIATED_KEPT", "IDP_RESPONSE_KEPT", "IDP_TEXT_KEPT", "IDP_REQUEST_HEADERS_KEPT", "IDP_REQUEST_TEXT_KEPT", "IDP_EXTRA_RESPONSE_KEPT", "IDP_EXTRA_TEXT_KEPT", "IDP_BLOCKED_KEPT", "IDP_EXEMPT_KEPT", "IDP_SOCKET_KEPT"] {
            assert!(text.contains(kept), "{url} dropped {kept}: {text}");
        }
        assert!(!text.contains("[redacted]"), "{url}: {text}");
        let extra = cdp.events().iter().find(|event| event["method"] == "Network.requestWillBeSentExtraInfo").unwrap();
        assert_eq!(extra["params"]["associatedCookies"].as_array().unwrap().len(), 2, "{url}: {text}");
        let response_extra = cdp.events().iter().find(|event| event["method"] == "Network.responseReceivedExtraInfo").unwrap();
        assert_eq!(response_extra["params"]["blockedCookies"].as_array().unwrap().len(), 1, "{url}: {text}");
        assert_eq!(response_extra["params"]["exemptedCookies"].as_array().unwrap().len(), 1, "{url}: {text}");
    }
}

#[test]
fn sign_in_redirect_hops_and_fetch_pauses_keep_their_cookie_headers() {
    let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
    cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":"S","params":{"requestId":"R","type":"Document","documentURL":"https://example.test/callback",
        "request":{"url":"https://example.test/callback","method":"GET","headers":{}},
        "redirectResponse":{"url":format!("{IDP}/ims/authorize"),"status":302,"headers":{"Set-Cookie":"sid=IDP_REDIRECT_KEPT; Domain=.adobelogin.com","Location":"https://example.test/callback"}}}}));
    cdp.absorb(json!({"method":"Fetch.requestPaused","sessionId":"S","params":{"requestId":"P","resourceType":"XHR","request":{"url":format!("{IDP}/ims/check"),"method":"GET","headers":{"Cookie":"sid=IDP_PAUSED_KEPT","Accept":"*/*"}},
        "responseStatusCode":200,"responseHeaders":[{"name":"Set-Cookie","value":"sid=IDP_PAUSED_RESPONSE_KEPT"},{"name":"Content-Type","value":"text/plain"}]}}));
    let text = serde_json::to_string(cdp.events()).unwrap();
    assert!(text.contains("IDP_REDIRECT_KEPT") && text.contains("Location") && !text.contains("[redacted]"), "{text}");
    let paused = cdp.next_paused(Some("S"), Duration::ZERO).unwrap().expect("the IdP request stays drivable");
    assert_eq!(paused.url, format!("{IDP}/ims/check"));
    assert!(paused.headers.contains(&("Cookie".to_string(), "sid=IDP_PAUSED_KEPT".to_string())) && paused.headers.len() == 2, "{:?}", paused.headers);
    assert_eq!(paused.response_headers, Some(vec![("Set-Cookie".to_string(), "sid=IDP_PAUSED_RESPONSE_KEPT".to_string()), ("Content-Type".to_string(), "text/plain".to_string())]));
}

#[test]
fn partitioned_cookies_under_a_sign_in_site_are_delivered_and_under_a_protected_site_are_stripped() {
    for (site, value, kept) in [("https://adobelogin.com", "IDP_PARTITION_VALUE", true), ("https://sliccy.ai", "SEVEN_PARTITION_VALUE", false)] {
        let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
        cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":"S","params":{"requestId":"O","type":"XHR","documentURL":"https://example.test/","request":{"url":"https://widget.example.test/frame","method":"GET","headers":{}}}}));
        cdp.absorb(json!({"method":"Network.requestWillBeSentExtraInfo","sessionId":"S","params":{"requestId":"O","headers":{},
            "associatedCookies":[{"blockedReasons":[],"cookie":{"name":"chip","value":value,"domain":"widget.example.test","path":"/","partitionKey":{"topLevelSite":site,"hasCrossSiteAncestor":true}}},
                {"blockedReasons":[],"cookie":{"name":"plain","value":"PLAIN_KEPT","domain":"widget.example.test","path":"/"}}]}}));
        let text = serde_json::to_string(cdp.events()).unwrap();
        assert_eq!(text.contains(value), kept, "{site}: {text}");
        assert!(text.contains("PLAIN_KEPT"), "{site}: {text}");
        assert_eq!(cdp.events().len(), 2, "{site}: {text}");
    }
}

#[test]
fn an_event_without_a_url_still_loses_its_cookie_headers() {
    let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
    cdp.absorb(json!({"method":"Network.webSocketWillSendHandshakeRequest","sessionId":"S","params":{"requestId":"UNKNOWN","request":{"headers":{"Cookie":"sid=UNATTRIBUTED_SECRET","X-Control":"kept"}}}}));
    let text = serde_json::to_string(cdp.events()).unwrap();
    assert!(!text.contains("UNATTRIBUTED_SECRET") && text.contains("X-Control"), "{text}");
}

#[test]
fn sign_in_storage_commands_are_forwarded_and_protected_storage_stays_refused() {
    let key = format!("{IDP}/");
    for (method, params) in [
        ("DOMStorage.getDOMStorageItems", json!({"storageId":{"securityOrigin":IDP,"isLocalStorage":true}})),
        ("DOMStorage.getDOMStorageItems", json!({"storageId":{"storageKey":key,"isLocalStorage":false}})),
        ("DOMStorage.getDOMStorageItems", json!({"storageId":{"storageKey":"https://widget.example.test/^0https://adobelogin.com","isLocalStorage":true}})),
        ("DOMStorage.getDOMStorageItems", json!({"storageId":{"securityOrigin":CUSTOM,"isLocalStorage":true}})),
        ("IndexedDB.requestDatabaseNames", json!({"storageKey":"https://widget.example.test/^0https://ims-na1.adobelogin.com"})),
        ("DOMStorage.setDOMStorageItem", json!({"storageId":{"securityOrigin":"https://IMS-NA1.ADOBELOGIN.COM.:8443","isLocalStorage":true},"key":"k","value":"v"})),
        ("DOMStorage.removeDOMStorageItem", json!({"storageId":{"securityOrigin":IDP,"isLocalStorage":true},"key":"k"})),
        ("DOMStorage.clear", json!({"storageId":{"securityOrigin":"http://ims-na1-stg1.adobelogin.com","isLocalStorage":true}})),
        ("IndexedDB.requestDatabaseNames", json!({"securityOrigin":IDP})),
        ("IndexedDB.requestDatabaseNames", json!({"storageKey":format!("{IDP_STAGE}/")})),
        ("IndexedDB.requestData", json!({"storageKey":key,"databaseName":"d","objectStoreName":"o","indexName":"","skipCount":0,"pageSize":10})),
        ("IndexedDB.deleteDatabase", json!({"storageKey":key,"databaseName":"d"})),
        ("CacheStorage.requestCacheNames", json!({"securityOrigin":IDP})),
        ("CacheStorage.requestEntries", json!({"cacheId":format!("{IDP}/|cache"),"skipCount":0,"pageSize":10})),
        ("CacheStorage.deleteCache", json!({"cacheId":format!("{IDP}/|cache")})),
        ("Storage.getUsageAndQuota", json!({"origin":IDP})),
        ("Storage.clearDataForOrigin", json!({"origin":IDP,"storageTypes":"cookies,local_storage,indexeddb,cache_storage"})),
        ("Storage.clearDataForOrigin", json!({"origin":IDP,"storageTypes":"all"})),
        ("Storage.clearDataForStorageKey", json!({"storageKey":key,"storageTypes":"all"})),
        ("FileSystem.getDirectory", json!({"bucketFileSystemLocator":{"storageKey":key,"pathComponents":[]}})),
    ] {
        let result = url_backend("about:blank").call(method, params.clone(), Some("S"));
        assert!(result.is_ok(), "{method} {params}: {result:?}");
    }
    for (method, field) in [
        ("Storage.getSharedStorageEntries", "ownerOrigin"),
        ("Storage.getSharedStorageMetadata", "ownerOrigin"),
        ("Storage.trackCacheStorageForOrigin", "origin"),
    ] {
        let sign_in = url_backend("about:blank").call(method, json!({field: IDP}), Some("S"));
        let ordinary = url_backend("about:blank").call(method, json!({field: "https://shop.example.test"}), Some("S"));
        assert_eq!(sign_in, ordinary, "{method}");
    }
    for (method, params) in [
        ("DOMStorage.getDOMStorageItems", json!({"storageId":{"securityOrigin":"https://seven.sliccy.ai","isLocalStorage":true}})),
        ("DOMStorage.getDOMStorageItems", json!({"storageId":{"storageKey":"https://widget.example.test/^0https://sliccy.ai","isLocalStorage":true}})),
        ("IndexedDB.requestDatabaseNames", json!({"storageKey":"https://vault.sliccy.ai/"})),
        ("IndexedDB.requestDatabaseNames", json!({"storageKey":"https://widget.example.test/^0https://ims-na1.adobelogin.com^31"})),
        ("CacheStorage.requestCacheNames", json!({"securityOrigin":"https://vault.sliccy.ai"})),
        ("Storage.clearDataForOrigin", json!({"origin":"https://seven.sliccy.ai","storageTypes":"all"})),
        ("FileSystem.getDirectory", json!({"bucketFileSystemLocator":{"storageKey":"https://seven.sliccy.ai/","pathComponents":[]}})),
        ("Storage.getTrustTokens", json!({})),
    ] {
        assert!(url_backend("about:blank").call(method, params.clone(), Some("S")).unwrap_err().starts_with("slicc: refused:"), "{method} {params}");
    }
}

#[test]
fn sign_in_clear_data_for_origin_reaches_chrome() {
    use std::cell::RefCell;
    use std::rc::Rc;

    struct Recording {
        inbox: VecDeque<String>,
        sent: Rc<RefCell<Vec<String>>>,
    }

    impl Transport for Recording {
        fn send_text(&mut self, text: &str) -> Result<(), String> {
            let message: Value = serde_json::from_str(text).unwrap();
            if let Some(method) = message.get("method").and_then(Value::as_str) {
                self.sent.borrow_mut().push(method.to_string());
            }
            self.inbox
                .push_back(json!({"id": message["id"], "result": {}}).to_string());
            Ok(())
        }

        fn recv_text(&mut self, _: Instant) -> Result<Option<String>, String> {
            Ok(self.inbox.pop_front())
        }
    }

    let sent = Rc::new(RefCell::new(Vec::new()));
    let mut cdp = Cdp::from_transport(Box::new(Recording {
        inbox: VecDeque::new(),
        sent: Rc::clone(&sent),
    }));
    let clear = "Storage.clearDataForOrigin";
    for params in [
        json!({"origin": IDP, "storageTypes": "all"}),
        json!({"origin": IDP_STAGE, "storageTypes": "all"}),
        json!({"origin": CUSTOM, "storageTypes": "all"}),
    ] {
        sent.borrow_mut().clear();
        assert!(cdp.call(clear, params.clone(), None).is_ok(), "{params}");
        assert!(sent.borrow().iter().any(|method| method == clear), "{params}: {:?}", sent.borrow());
    }
    sent.borrow_mut().clear();
    assert!(cdp.call(clear, json!({"origin":"https://vault.sliccy.ai","storageTypes":"all"}), None).is_err());
    assert!(!sent.borrow().iter().any(|method| method == clear), "{:?}", sent.borrow());
}

#[test]
fn storage_events_naming_a_sign_in_origin_are_delivered_and_protected_ones_dropped() {
    let key = format!("{IDP}/");
    for event in [
        json!({"method":"DOMStorage.domStorageItemAdded","sessionId":"S","params":{"storageId":{"securityOrigin":IDP,"isLocalStorage":true},"key":"token","newValue":"IDP_STORAGE_KEPT"}}),
        json!({"method":"DOMStorage.domStorageItemUpdated","sessionId":"S","params":{"storageId":{"storageKey":key,"isLocalStorage":true},"key":"token","oldValue":"a","newValue":"IDP_STORAGE_KEPT"}}),
        json!({"method":"Storage.cacheStorageContentUpdated","params":{"origin":IDP,"storageKey":key,"bucketId":"b","cacheName":"IDP_STORAGE_KEPT"}}),
        json!({"method":"Storage.indexedDBContentUpdated","params":{"origin":IDP_STAGE,"storageKey":format!("{IDP_STAGE}/"),"bucketId":"b","databaseName":"IDP_STORAGE_KEPT","objectStoreName":"o"}}),
        json!({"method":"Storage.sharedStorageAccessed","params":{"accessTime":1,"type":"documentSet","mainFrameId":"F","ownerOrigin":IDP,"params":{"key":"IDP_STORAGE_KEPT"}}}),
        json!({"method":"Storage.indexedDBContentUpdated","params":{"origin":"https://widget.example.test","storageKey":"https://widget.example.test/^0https://adobelogin.com","bucketId":"b","databaseName":"IDP_STORAGE_KEPT","objectStoreName":"o"}}),
        json!({"method":"DOMStorage.domStorageItemAdded","sessionId":"S","params":{"storageId":{"securityOrigin":CUSTOM,"isLocalStorage":true},"key":"token","newValue":"IDP_STORAGE_KEPT"}}),
    ] {
        let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
        cdp.absorb(event.clone());
        assert_eq!(cdp.events(), &[event.clone()], "{event}");
    }
    for event in [
        json!({"method":"DOMStorage.domStorageItemAdded","sessionId":"S","params":{"storageId":{"securityOrigin":"https://seven.sliccy.ai","isLocalStorage":true},"key":"token","newValue":"SEVEN_STORAGE_SECRET"}}),
        json!({"method":"Storage.indexedDBContentUpdated","params":{"origin":"https://seven.sliccy.ai","storageKey":"https://seven.sliccy.ai/","bucketId":"b","databaseName":"SEVEN_STORAGE_SECRET","objectStoreName":"o"}}),
    ] {
        let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
        cdp.absorb(event.clone());
        assert!(!serde_json::to_string(cdp.events()).unwrap().contains("SEVEN_STORAGE_SECRET"), "{event}");
    }
}

#[test]
fn audit_cookie_issues_naming_protected_origins_are_dropped_and_sign_in_ones_delivered() {
    let issue = |details: Value| json!({"method":"Audits.issueAdded","sessionId":"S","params":{"issue":{"code":"CookieIssue","details":{"cookieIssueDetails":details}}}});
    for details in [
        json!({"request":{"requestId":"R","url":"https://seven.sliccy.ai/api"},"rawCookieLine":"sid=ISSUE_SECRET","operation":"SetCookie"}),
        json!({"cookie":{"name":"sid","domain":"sliccy.ai","path":"/"},"rawCookieLine":"sid=ISSUE_SECRET","operation":"SetCookie"}),
        json!({"cookieUrl":"https://vault.sliccy.ai/","rawCookieLine":"sid=ISSUE_SECRET","operation":"SetCookie"}),
        json!({"rawCookieLine":"sid=ISSUE_SECRET; Domain=sliccy.ai","operation":"SetCookie"}),
        json!({"rawCookieLine":"sid=ISSUE_SECRET","operation":"SetCookie"}),
        json!({"cookieUrl":"not a url","rawCookieLine":"sid=ISSUE_SECRET","operation":"SetCookie"}),
    ] {
        let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
        cdp.absorb(issue(details.clone()));
        assert!(cdp.events().is_empty(), "{details}: {:?}", cdp.events());
    }
    let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
    cdp.absorb(json!({"method":"Audits.issueAdded","sessionId":"S","params":{"issue":{"code":"DeprecationIssue","details":{"deprecationIssueDetails":{"sourceCodeLocation":{"url":"https://seven.sliccy.ai/app.js","lineNumber":1,"columnNumber":1},"type":"X"}}}}}));
    assert!(cdp.events().is_empty(), "{:?}", cdp.events());
    for details in [
        json!({"request":{"requestId":"R","url":format!("{IDP}/ims/check")},"rawCookieLine":"sid=SIGN_IN_ISSUE","cookieWarningReasons":[],"cookieExclusionReasons":[],"operation":"SetCookie"}),
        json!({"cookie":{"name":"sid","domain":".adobelogin.com","path":"/"},"rawCookieLine":"sid=SIGN_IN_ISSUE","operation":"SetCookie"}),
        json!({"cookieUrl":format!("{IDP_STAGE}/"),"rawCookieLine":"sid=SIGN_IN_ISSUE","operation":"SetCookie"}),
        json!({"rawCookieLine":"sid=SIGN_IN_ISSUE; Domain=.adobelogin.com","operation":"SetCookie"}),
        json!({"cookieUrl":format!("{CUSTOM}/"),"rawCookieLine":"sid=SIGN_IN_ISSUE","operation":"SetCookie"}),
        json!({"request":{"requestId":"R","url":"https://shop.example.test/api"},"rawCookieLine":"sid=ORDINARY_ISSUE","operation":"SetCookie"}),
        json!({"rawCookieLine":"sid=ORDINARY_ISSUE; Domain=.adobe.com","operation":"SetCookie"}),
    ] {
        let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
        cdp.absorb(issue(details.clone()));
        assert_eq!(cdp.events().len(), 1, "{details}");
    }
}

fn idp_page(url: &str) -> Cdp {
    let mut cdp = url_backend(url);
    cdp.session_targets.insert("S".into(), "T".into());
    cdp.absorb(json!({"method":"Target.targetInfoChanged","params":{"targetInfo":{"targetId":"T","type":"page","url":url,"title":"Sign in"}}}));
    let origin = url::Url::parse(url).unwrap().origin().ascii_serialization();
    cdp.absorb(json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":url,"securityOrigin":origin}}}));
    cdp
}

#[test]
fn sign_in_origin_pages_stay_drivable() {
    for url in ["https://example.test/login".to_string(), format!("{IDP}/ims/authorize/v2?client_id=public&state=s"), format!("{IDP_STAGE}/ims/authorize/v2"), "https://x.ims-na1.adobelogin.com/login".to_string(), format!("{ADOBE_AUTH}/en_US/index.html?callback=c"), format!("{ADOBE_ID}/ims")] {
        let mut cdp = idp_page(&url);
        assert!(!cdp.target_protected("T", false).unwrap(), "{url}");
        assert!(!cdp.session_blocked("S"), "{url}");
        let listed = cdp.call("Target.getTargets", json!({}), None).unwrap();
        assert_eq!(listed["targetInfos"][0]["url"], json!(url));
        let found = cdp.call("Target.getTargetInfo", json!({"targetId":"T"}), None).unwrap();
        assert_eq!(found["targetInfo"]["url"], json!(url));
        observe_document(&mut cdp);
        for (method, params) in [
            ("Runtime.evaluate", json!({"expression":"document.querySelector('#username').value = 'user'"})),
            ("DOM.getDocument", json!({})),
            ("Input.dispatchMouseEvent", json!({"type":"mousePressed","x":5,"y":5,"button":"left","clickCount":1})),
            ("Input.insertText", json!({"text":"user@example.test"})),
            ("Input.dispatchKeyEvent", json!({"type":"keyDown","key":"Enter"})),
            ("Page.captureScreenshot", json!({})),
            ("Page.reload", json!({})),
            ("Page.navigate", json!({"url":url})),
        ] {
            let result = cdp.call(method, params.clone(), Some("S"));
            assert!(result.is_ok(), "{url} {method}: {result:?}");
        }
        assert!(cdp.call("Target.createTarget", json!({"url":url}), None).is_ok(), "{url}");
        assert!(cdp.call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None).is_ok(), "{url}");
        let mut seen = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
        seen.absorb(json!({"method":"Network.requestWillBeSent","sessionId":"S","params":{"requestId":"D","type":"Document","documentURL":url,"request":{"url":url,"method":"GET","headers":{}}}}));
        assert_eq!(seen.events().len(), 1, "{url}");
        assert_eq!(seen.events()[0]["params"]["request"]["url"], json!(url));
    }
    let guard = crate::protected::Protected::default();
    for url in [format!("{IDP}/ims/authorize?code=c"), format!("{IDP_STAGE}/"), format!("{CUSTOM}/"), format!("{ADOBE_AUTH}/"), format!("{ADOBE_ID}/")] {
        assert!(!guard.url(&url) && !guard.url_read_only(&url), "{url}");
        assert!(!guard.target(&url, false, crate::protected::Opener::None), "{url}");
        assert!(!guard.pattern(&format!("{url}*")), "{url}");
        assert!(!guard.redaction_host("ims-na1.adobelogin.com"));
        assert_eq!(crate::shield::redact_text(&guard, &url).0, url);
    }
}

fn ordinary_request(cdp: &mut Cdp, id: &str, url: &str) {
    cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":"S","params":{"requestId":id,"type":"XHR","documentURL":"https://shop.example.test/","request":{"url":url,"method":"GET","headers":{}}}}));
}

fn line_entry(list: &str, line: &str) -> Value {
    match list {
        "associatedCookies" => json!({"blockedReasons":[],"cookieLine":line}),
        "blockedCookies" => json!({"blockedReasons":["SameSiteLax"],"cookieLine":line}),
        _ => json!({"exemptionReason":"None","cookieLine":line}),
    }
}

fn extra_lists(method: &str, list: &str, entries: Vec<Value>) -> Value {
    let mut params = json!({"requestId":"R","headers":{}});
    if method == "Network.responseReceivedExtraInfo" { params["statusCode"] = json!(200); }
    params[list] = Value::Array(entries);
    json!({"method":method,"sessionId":"S","params":params})
}

fn kept_lines() -> Vec<&'static str> {
    vec![
        "adobe=ADOBE_LINE_KEPT; Domain=.adobe.com; Path=/",
        "sid=ORDINARY_LINE_KEPT; Domain=shop.example.test",
        "plain=PLAIN_LINE_KEPT; Path=/",
        "quoted=QUOTED_LINE_KEPT; Domain=\"example.test\"",
        "repeated=REPEATED_LINE_KEPT; Domain=example.test; domain=shop.example.test",
        "idp=IDP_LINE_KEPT; Domain=.adobelogin.com; Path=/; Secure",
        "idp_quoted=IDP_QUOTED_LINE_KEPT; Domain=\".adobelogin.com\"",
        "idp_host=IDP_HOST_LINE_KEPT; Domain = ims-na1.adobelogin.com",
        "custom=CUSTOM_LINE_KEPT; Domain=idp.example.test",
    ]
}

#[test]
fn cookie_lines_in_every_extra_info_list_are_dropped_when_their_domain_covers_a_protected_host() {
    let hidden = [
        "id=LINE_SECRET; Domain=.sliccy.ai; Path=/; Secure",
        "id=LINE_SECRET; Domain=\".sliccy.ai\"",
        "id=LINE_SECRET; DOMAIN=.SLICCY.AI",
        "id=LINE_SECRET; Domain=sliccy.ai.",
        "id=LINE_SECRET; Domain = vault.sliccy.ai",
        "id=LINE_SECRET; Domain=example.test; Domain=.sliccy.ai",
        "id=LINE_SECRET; Domain=.adobelogin.com; Domain=seven.sliccy.ai",
        "id=LINE_SECRET; Domain=sliccy.ai",
        "LINE_SECRET; Domain=example.test",
        "=LINE_SECRET; Domain=example.test",
        "id=LINE_SECRET\nother; Domain=example.test",
    ];
    for method in ["Network.requestWillBeSentExtraInfo", "Network.responseReceivedExtraInfo"] {
        for list in ["associatedCookies", "blockedCookies", "exemptedCookies"] {
            for line in hidden {
                let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
                ordinary_request(&mut cdp, "R", "https://shop.example.test/api");
                let mut entries: Vec<Value> = kept_lines().into_iter().map(|kept| line_entry(list, kept)).collect();
                entries.push(line_entry(list, line));
                cdp.absorb(extra_lists(method, list, entries));
                let text = serde_json::to_string(cdp.events()).unwrap();
                assert!(!text.contains("LINE_SECRET"), "{method} {list} {line:?}: {text}");
                let delivered = cdp.events().iter().find(|event| event["method"] == method).unwrap_or_else(|| panic!("{method} {list} {line:?}: {text}"));
                assert_eq!(delivered["params"][list].as_array().unwrap().len(), kept_lines().len(), "{method} {list} {line:?}: {text}");
            }
        }
    }
}

#[test]
fn cookie_objects_and_malformed_entries_in_every_extra_info_list_fail_closed() {
    for list in ["associatedCookies", "blockedCookies", "exemptedCookies"] {
        for entry in [
            json!({"blockedReasons":[],"cookie":{"name":"id","value":"ENTRY_SECRET","domain":".sliccy.ai","path":"/"}}),
            json!({"blockedReasons":[],"cookie":{"name":"id","value":"ENTRY_SECRET","domain":"seven.sliccy.ai","path":"/"}}),
            json!({"blockedReasons":[],"cookie":{"name":"id","value":"ENTRY_SECRET","domain":"widget.example.test","path":"/","partitionKey":{"topLevelSite":"https://sliccy.ai","hasCrossSiteAncestor":true}}}),
            json!({"blockedReasons":[],"cookie":{"name":"id","value":"ENTRY_SECRET","path":"/"}}),
            json!({"blockedReasons":[],"cookie":{"name":"id","value":"ENTRY_SECRET","domain":"shop.example.test"},"cookieLine":"id=ENTRY_SECRET; Domain=.sliccy.ai"}),
            json!({"blockedReasons":[],"cookieLine":["id=ENTRY_SECRET"]}),
            json!({"blockedReasons":[],"note":"ENTRY_SECRET"}),
        ] {
            let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
            ordinary_request(&mut cdp, "R", "https://shop.example.test/api");
            let kept = json!({"blockedReasons":[],"cookie":{"name":"sid","value":"ORDINARY_OBJECT_KEPT","domain":"shop.example.test","path":"/"}});
            let idp = json!({"blockedReasons":[],"cookie":{"name":"sid","value":"IDP_OBJECT_KEPT","domain":".adobelogin.com","path":"/"}});
            let idp_chip = json!({"blockedReasons":[],"cookie":{"name":"chip","value":"IDP_CHIP_KEPT","domain":"widget.example.test","path":"/","partitionKey":{"topLevelSite":"https://adobelogin.com","hasCrossSiteAncestor":true}}});
            cdp.absorb(extra_lists("Network.responseReceivedExtraInfo", list, vec![kept, idp, idp_chip, entry.clone()]));
            let text = serde_json::to_string(cdp.events()).unwrap();
            assert!(!text.contains("ENTRY_SECRET") && text.contains("ORDINARY_OBJECT_KEPT") && text.contains("IDP_OBJECT_KEPT") && text.contains("IDP_CHIP_KEPT"), "{list} {entry}: {text}");
        }
    }
}

#[test]
fn a_cookie_line_without_domain_is_judged_by_the_request_host() {
    for (url, kept) in [("https://shop.example.test/api", true), ("https://ims-na1.adobelogin.com/ims/check", true), ("https://idp.example.test/x", true), ("https://seven.sliccy.ai/x", false)] {
        for list in ["associatedCookies", "blockedCookies", "exemptedCookies"] {
            let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
            ordinary_request(&mut cdp, "R", url);
            cdp.absorb(extra_lists("Network.responseReceivedExtraInfo", list, vec![line_entry(list, "host=HOST_ONLY_VALUE; Path=/")]));
            let text = serde_json::to_string(cdp.events()).unwrap();
            assert_eq!(text.contains("HOST_ONLY_VALUE"), kept, "{url} {list}: {text}");
        }
    }
    let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
    cdp.absorb(json!({"method":"Network.responseReceivedExtraInfo","sessionId":"S","params":{"requestId":"UNKNOWN","statusCode":200,"headers":{},"blockedCookies":[line_entry("blockedCookies", "host=UNKNOWN_BASE_VALUE")]}}));
    assert!(!serde_json::to_string(cdp.events()).unwrap().contains("UNKNOWN_BASE_VALUE"));
}

#[test]
fn set_cookie_domain_attributes_are_parsed_quoted_dotted_and_repeated() {
    let guard = crate::protected::Protected::default();
    let base = "https://shop.example.test/api";
    for line in [
        "a=b; Domain=\".sliccy.ai\"",
        "a=b; DOMAIN=.SLICCY.AI.",
        "a=b; Domain=sliccy.ai.",
        "a=b; Domain=example.test; Domain=.sliccy.ai",
        "a=b; domain=sliccy.ai; Domain=example.test",
        "a=b; Domain=\"sliccy.ai\"",
        "a=b\n Domain=.adobelogin.com",
        "a=b;\n Domain=.adobelogin.com",
        "a=b\n DOMAIN=.adobelogin.com",
        "a=b;\nDomain=.adobelogin.com",
    ] {
        assert!(crate::shield::set_cookie_hidden(&guard, line, base), "{line}");
        assert!(crate::shield::cookie_line_hidden(&guard, line, base), "{line}");
    }
    for line in ["a=b; Domain=\"example.test\"", "a=b; Domain=.adobe.com", "a=b; Domain=example.test.; Domain=shop.example.test", "a=b; Path=/", "sid=; Max-Age=0; Path=/", "a=b; Domain=\".adobelogin.com\"", "a=b; DOMAIN=.ADOBELOGIN.COM.", "a=b; Domain=example.test; Domain=ims-na1.adobelogin.com", "a=b; Domain=idp.example.test"] {
        assert!(!crate::shield::set_cookie_hidden(&guard, line, base), "{line}");
    }
}

#[test]
fn ordinary_empty_value_set_cookie_deletion_headers_stay_visible() {
    let guard = crate::protected::Protected::default();
    let deletion = "sid=; Max-Age=0; Path=/";
    let base = "https://shop.example.test/api";
    assert!(!crate::shield::set_cookie_hidden(&guard, deletion, base));
    assert!(crate::shield::cookie_line_hidden(&guard, deletion, base));
    let idp_line = "sid=; Max-Age=0; Path=/; Domain=.adobelogin.com";
    assert!(!crate::shield::set_cookie_hidden(&guard, idp_line, base), "{idp_line}");
    let line = "sid=; Max-Age=0; Path=/; Domain=.sliccy.ai";
    assert!(crate::shield::set_cookie_hidden(&guard, line, base), "{line}");
    assert!(crate::shield::cookie_line_hidden(&guard, line, base), "{line}");
    let mut events = vec![
        json!({"method": "Network.requestWillBeSent", "params": {"requestId": "R", "request": {"url": base, "headers": {}}}}),
        json!({"method": "Network.responseReceived", "params": {"requestId": "R", "response": {"url": base, "status": 200, "headers": {"Set-Cookie": deletion}}}}),
        json!({"method": "Network.responseReceivedExtraInfo", "params": {"requestId": "R", "statusCode": 200, "headers": {"set-cookie": deletion}}}),
    ];
    crate::shield::redact_cookie_events(&guard, &mut events, &json!({"cookies": []}));
    let text = serde_json::to_string(&events).unwrap();
    assert!(text.contains("sid=; Max-Age=0; Path=/"), "{text}");
    assert!(!text.contains("[redacted]"), "{text}");
    let mut hidden_events = vec![
        json!({"method": "Network.responseReceived", "params": {"requestId": "H", "response": {"url": base, "status": 200, "headers": {"Set-Cookie": idp_line}}}}),
        json!({"method": "Network.responseReceived", "params": {"requestId": "P", "response": {"url": base, "status": 200, "headers": {"Set-Cookie": line}}}}),
    ];
    crate::shield::redact_cookie_events(&guard, &mut hidden_events, &json!({"cookies": []}));
    let hidden = serde_json::to_string(&hidden_events).unwrap();
    assert_eq!(hidden.matches("[redacted]").count(), 1, "{hidden}");
    assert!(hidden.contains("Domain=.adobelogin.com") && !hidden.contains("Domain=.sliccy.ai"), "{hidden}");
}

fn response_writes(name: &str, line: &str) -> Vec<(&'static str, Cdp, Value)> {
    let raw = crate::net::base64_encode(format!("HTTP/1.1 200 OK\r\n{name}: {line}\r\n\r\n").as_bytes());
    let binary = crate::net::base64_encode(format!("{name}: {line}\0Content-Type: text/plain").as_bytes());
    vec![
        ("Fetch.fulfillRequest", handed("https://example.test/", "R"), json!({"requestId": "R", "responseCode": 200, "responseHeaders": [{"name": name, "value": line}]})),
        ("Fetch.fulfillRequest", handed("https://example.test/", "R"), json!({"requestId": "R", "responseCode": 200, "binaryResponseHeaders": binary})),
        ("Fetch.continueResponse", response_paused("https://example.test/api", "R"), json!({"requestId": "R", "responseCode": 200, "responseHeaders": [{"name": name, "value": line}]})),
        ("Network.continueInterceptedRequest", handed("https://example.test/", "I1"), json!({"interceptionId": "I1", "rawResponse": raw})),
        ("Network.continueInterceptedRequest", handed("https://example.test/", "I1"), json!({"interceptionId": "I1", "headers": {name: line}})),
    ]
}

#[test]
fn sign_in_response_side_set_cookie_writes_are_forwarded_and_protected_ones_refused() {
    for name in ["Set-Cookie", "Set-Cookie2", "SET-COOKIE2"] {
        for line in [
            "sid=PLANTED; Domain=.adobelogin.com; HttpOnly",
            "sid=PLANTED; Domain=ims-na1.adobelogin.com",
            "sid=PLANTED; DOMAIN=IMS-NA1-STG1.ADOBELOGIN.COM.",
            "sid=PLANTED; Domain=\".adobelogin.com\"",
            "sid=PLANTED; Domain=example.test; Domain=.adobelogin.com",
            "sid=PLANTED; Domain=idp.example.test",
            "sid=; Max-Age=0; Domain=.adobelogin.com",
        ] {
            for (method, mut cdp, params) in response_writes(name, line) {
                let result = cdp.call(method, params.clone(), Some("S"));
                assert!(result.is_ok(), "{method} {name} {line}: {result:?}");
            }
        }
        for line in [
            "sid=PLANTED; Domain=.sliccy.ai; HttpOnly",
            "sid=PLANTED; Domain=vault.sliccy.ai",
            "sid=PLANTED; Domain=.adobelogin.com; Domain=seven.sliccy.ai",
            "sid=; Max-Age=0; Domain=.sliccy.ai",
        ] {
            for (method, mut cdp, params) in response_writes(name, line) {
                assert_eq!(cdp.call(method, params.clone(), Some("S")).unwrap_err(), super::COOKIES, "{method} {name} {line}");
            }
        }
    }
    let mut cdp = response_paused(&format!("{IDP}/ims/check"), "R");
    assert!(cdp.call("Fetch.continueResponse", json!({"requestId": "R", "responseCode": 200, "responseHeaders": [{"name": "Set-Cookie", "value": "sid=PLANTED"}]}), Some("S")).is_ok());
}

#[test]
fn audit_raw_cookie_lines_follow_the_same_parse() {
    let issue = |details: Value| json!({"method":"Audits.issueAdded","sessionId":"S","params":{"issue":{"code":"CookieIssue","details":{"cookieIssueDetails":details}}}});
    let url = json!({"requestId":"R","url":"https://shop.example.test/api"});
    for line in ["RAW_SECRET", "=RAW_SECRET", "id=RAW_SECRET; Domain=\".sliccy.ai\"", "id=RAW_SECRET; Domain=example.test; DOMAIN=SLICCY.AI.", "id=RAW_SECRET\n Domain=.adobelogin.com", "id=RAW_SECRET;\n Domain=.adobelogin.com"] {
        let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
        cdp.absorb(issue(json!({"request":url,"rawCookieLine":line,"operation":"SetCookie"})));
        assert!(cdp.events().is_empty(), "{line}: {:?}", cdp.events());
    }
    for line in ["id=RAW_KEPT; Domain=\"example.test\"", "id=RAW_KEPT; Domain=.adobe.com", "id=RAW_KEPT; Domain=\".adobelogin.com\"", "id=RAW_KEPT; Domain=example.test; DOMAIN=ADOBELOGIN.COM."] {
        let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
        cdp.absorb(issue(json!({"request":url,"rawCookieLine":line,"operation":"SetCookie"})));
        assert_eq!(cdp.events().len(), 1, "{line}");
    }
}

#[test]
fn cookies_seen_only_in_extra_info_scrub_console_and_header_values_only_for_protected_hosts() {
    for (domain, secret, scrubbed) in [(".adobelogin.com", "TRACE_IDP_KEPT", false), ("idp.example.test", "TRACE_CUSTOM_KEPT", false), ("seven.sliccy.ai", "TRACE_SEVEN_SECRET", true)] {
        let mut cdp = Cdp::from_transport(Box::new(CookieJarBackend { inbox: VecDeque::new(), jar: json!([]) }));
        cdp.fixture_session("S");
        ordinary_request(&mut cdp, "R", "https://shop.example.test/api");
        cdp.absorb(json!({"method":"Network.requestWillBeSentExtraInfo","sessionId":"S","params":{"requestId":"R","headers":{},
            "associatedCookies":[{"blockedReasons":[],"cookie":{"name":"sid","value":secret,"domain":domain,"path":"/"}}]}}));
        cdp.absorb(json!({"method":"Runtime.consoleAPICalled","sessionId":"S","params":{"type":"log","executionContextId":1,"timestamp":1.0,"args":[{"type":"string","value":format!("token {secret}")}]}}));
        cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":"S","params":{"requestId":"R2","type":"XHR","documentURL":"https://shop.example.test/","request":{"url":"https://shop.example.test/next","method":"GET","headers":{"Cookie":format!("sid={secret}")}}}}));
        let before = serde_json::to_string(cdp.events()).unwrap();
        assert!(before.contains(secret), "{domain}: the fixture must queue the value: {before}");
        cdp.call("Network.getAllCookies", json!({}), Some("S")).unwrap();
        let after = serde_json::to_string(cdp.events()).unwrap();
        assert_eq!(!after.contains(secret), scrubbed, "{domain}: {after}");
        assert_eq!(after.contains("[redacted]"), scrubbed, "{domain}: {after}");
        assert!(after.contains("https://shop.example.test/next"), "{domain}: {after}");
    }
}

fn event_params<'a>(cdp: &'a Cdp, method: &str) -> &'a Value {
    &cdp.events()
        .iter()
        .find(|event| event["method"] == method)
        .unwrap_or_else(|| panic!("missing {method}"))["params"]
}

#[test]
fn sign_in_cookie_header_keys_and_lines_stay_like_any_host() {
    let mut extra_only = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
    extra_only.absorb(json!({"method":"Network.requestWillBeSentExtraInfo","sessionId":"S","params":{"requestId":"E",
        "headers":{"Cookie":"sid=IDP_HELD_EXTRA_KEPT","X-Control":"kept"},
        "headersText":"Cookie: sid=IDP_HELD_EXTRA_TEXT_KEPT\r\nX-Control: kept\r\n",
        "associatedCookies":[{"blockedReasons":[],"cookie":{"name":"sid","value":"IDP_HELD_ASSOCIATED_KEPT","domain":".adobelogin.com","path":"/"}}]}}));
    extra_only.absorb(json!({"method":"Network.requestWillBeSent","sessionId":"S","params":{"requestId":"E","type":"XHR","documentURL":"https://example.test/",
        "request":{"url":"https://shop.example.test/api","method":"GET","headers":{"Accept":"*/*"}}}}));
    let held = serde_json::to_string(event_params(&extra_only, "Network.requestWillBeSentExtraInfo")).unwrap();
    for kept in ["IDP_HELD_EXTRA_KEPT", "IDP_HELD_EXTRA_TEXT_KEPT", "IDP_HELD_ASSOCIATED_KEPT"] {
        assert!(held.contains(kept), "{kept}: {held}");
    }

    for url in [format!("{IDP}/ims/check"), format!("{CUSTOM}/login")] {
        let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
        cdp.absorb(json!({"method":"Network.requestWillBeSent","sessionId":"S","params":{"requestId":"R","type":"XHR","documentURL":"https://example.test/",
            "request":{"url":url,"method":"GET","headers":{"Cookie":"sid=IDP_REQUEST_KEPT","Accept":"*/*"}}}}));
        cdp.absorb(json!({"method":"Network.requestWillBeSentExtraInfo","sessionId":"S","params":{"requestId":"R",
            "headers":{"Cookie":"sid=IDP_EXTRA_KEPT","X-Control":"kept"},
            "headersText":"Cookie: sid=IDP_EXTRA_TEXT_KEPT\r\nX-Control: kept\r\n",
            "associatedCookies":[
                {"blockedReasons":[],"cookie":{"name":"sid","value":"IDP_ASSOCIATED_KEPT","domain":".adobelogin.com","path":"/"}},
                {"blockedReasons":[],"cookie":{"name":"sid","value":"SEVEN_ASSOCIATED_SECRET","domain":"seven.sliccy.ai","path":"/"}}
            ]}}));
        cdp.absorb(json!({"method":"Network.responseReceived","sessionId":"S","params":{"requestId":"R","type":"XHR","response":{"url":url,"status":200,
            "headers":{"Set-Cookie":"sid=IDP_RESPONSE_KEPT; Domain=.adobelogin.com","Content-Type":"text/plain"},
            "headersText":"HTTP/1.1 200 OK\r\nSet-Cookie: sid=IDP_TEXT_KEPT\r\nContent-Type: text/plain\r\n",
            "requestHeaders":{"Cookie":"sid=IDP_REQUEST_HEADERS_KEPT"},
            "requestHeadersText":"GET / HTTP/1.1\r\nCookie: sid=IDP_REQUEST_HEADERS_TEXT_KEPT\r\n"}}}));
        cdp.absorb(json!({"method":"Network.responseReceivedExtraInfo","sessionId":"S","params":{"requestId":"R","statusCode":200,
            "headers":{"set-cookie":"sid=IDP_EXTRA_RESPONSE_KEPT","X-Control":"kept"},
            "headersText":"HTTP/1.1 200 OK\nset-cookie: sid=IDP_EXTRA_RESPONSE_TEXT_KEPT\nX-Control: kept\n"}}));
        cdp.absorb(json!({"method":"Fetch.requestPaused","sessionId":"S","params":{"requestId":"P","resourceType":"XHR",
            "request":{"url":url,"method":"GET","headers":{"Cookie":"sid=IDP_PAUSED_KEPT","Accept":"*/*"}},
            "responseStatusCode":200,
            "responseHeaders":[{"name":"Set-Cookie","value":"sid=IDP_PAUSED_RESPONSE_KEPT"},{"name":"Content-Type","value":"text/plain"}]}}));
        let text = serde_json::to_string(cdp.events()).unwrap();
        for kept in [
            "IDP_REQUEST_KEPT", "IDP_EXTRA_KEPT", "IDP_EXTRA_TEXT_KEPT", "IDP_ASSOCIATED_KEPT", "IDP_RESPONSE_KEPT", "IDP_TEXT_KEPT",
            "IDP_REQUEST_HEADERS_KEPT", "IDP_REQUEST_HEADERS_TEXT_KEPT", "IDP_EXTRA_RESPONSE_KEPT", "IDP_EXTRA_RESPONSE_TEXT_KEPT",
        ] {
            assert!(text.contains(kept), "{url} {kept}: {text}");
        }
        assert!(!text.contains("SEVEN_ASSOCIATED_SECRET"), "{url}: {text}");
        let paused = cdp.next_paused(Some("S"), Duration::ZERO).unwrap().expect("Fetch.requestPaused stays drivable");
        assert!(paused.headers.iter().any(|(name, value)| name == "Cookie" && value == "sid=IDP_PAUSED_KEPT"), "{url}: {:?}", paused.headers);
        assert!(
            paused.response_headers.as_ref().is_some_and(|headers| headers.iter().any(|(name, value)| name == "Set-Cookie" && value == "sid=IDP_PAUSED_RESPONSE_KEPT")),
            "{url}: {:?}",
            paused.response_headers
        );
    }

    let mut protected = Cdp::from_transport(Box::new(CookieJarBackend {
        inbox: VecDeque::new(),
        jar: json!([]),
    }));
    protected.fixture_session("S");
    ordinary_request(&mut protected, "R", "https://shop.example.test/api");
    protected.absorb(json!({"method":"Network.requestWillBeSentExtraInfo","sessionId":"S","params":{"requestId":"R","headers":{},
        "associatedCookies":[{"blockedReasons":[],"cookie":{"name":"sid","value":"SEVEN_REDACT_SECRET","domain":"seven.sliccy.ai","path":"/"}}]}}));
    protected.absorb(json!({"method":"Network.requestWillBeSent","sessionId":"S","params":{"requestId":"R2","type":"XHR","documentURL":"https://shop.example.test/",
        "request":{"url":"https://shop.example.test/next","method":"GET","headers":{"Cookie":"sid=SEVEN_REDACT_SECRET"}}}}));
    protected.call("Network.getAllCookies", json!({}), Some("S")).unwrap();
    let redacted = serde_json::to_string(protected.events()).unwrap();
    assert!(!redacted.contains("SEVEN_REDACT_SECRET"), "{redacted}");
    assert!(redacted.contains("[redacted]"), "protected [redacted] semantics stay: {redacted}");
}
