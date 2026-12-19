const ZONE_PROTECTED: [&str; 11] = ["seven.sliccy.ai", "main--seven.sliccy.ai", "www.sliccy.ai", "vault.sliccy.ai", "ordinary.sliccy.ai", "lars.sliccy.ai", "xn--sevn-dpa.sliccy.ai", "xn--a.sliccy.ai", "xn--1ug.sliccy.ai", "xn--4db870i.sliccy.ai", "\u{5d0}\u{1b3a}.sliccy.ai"];
const ZONE_ORDINARY: [&str; 9] = ["get.sliccy.ai", "mcpcat.sliccy.ai", "echo.sliccy.ai", "lease-pilot.sliccy.ai", "a.echo.sliccy.ai", "a.b.sliccy.ai", "sliccy.ai", "sliccy.ai.evil.test", "seven.sliccy.ai.evil.test"];

const READ: &str = "Network.getCookies";
const STORAGE_READ: &str = "DOMStorage.getDOMStorageItems";

struct ZoneBackend {
    url: String,
    inbox: VecDeque<String>,
}

impl Transport for ZoneBackend {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let message: Value = serde_json::from_str(text).unwrap();
        let info = json!({"targetId":"T","type":"page","url":self.url,"title":"ZONE_TITLE"});
        let result = match message["method"].as_str().unwrap() {
            "Target.getTargetInfo" => json!({"targetInfo":info}),
            "Target.getTargets" => json!({"targetInfos":[info]}),
            "Target.attachToTarget" => json!({"sessionId":"S"}),
            "Target.createTarget" => json!({"targetId":"T"}),
            "Network.getCookies" => json!({"cookies":[
                {"name":"parent","value":"PARENT_SECRET","domain":".sliccy.ai","path":"/"},
                {"name":"seven","value":"SEVEN_SECRET","domain":"seven.sliccy.ai","path":"/"},
                {"name":"preview","value":"PREVIEW_SECRET","domain":".main--seven.sliccy.ai","path":"/"},
                {"name":"own","value":"OWN_VALUE","domain":"get.sliccy.ai","path":"/"},
                {"name":"deep","value":"DEEP_VALUE","domain":".a.echo.sliccy.ai","path":"/"},
                {"name":"chip","value":"CHIP_SECRET","domain":"widget.example.test","path":"/","partitionKey":{"topLevelSite":"https://sliccy.ai","hasCrossSiteAncestor":true}}
            ]}),
            _ => json!({}),
        };
        self.inbox.push_back(json!({"id":message["id"],"result":result}).to_string());
        Ok(())
    }

    fn recv_text(&mut self, _deadline: Instant) -> Result<Option<String>, String> {
        Ok(self.inbox.pop_front())
    }
}

fn zone_backend(url: &str, blanket: bool) -> Cdp {
    let mut cdp = Cdp::from_transport(Box::new(ZoneBackend { url: url.into(), inbox: VecDeque::new() }));
    cdp.fixture_session("S");
    if blanket {
        cdp.guard = crate::protected::Protected::with_rules(crate::protected::blanket_rules(), &[]);
    }
    cdp
}

fn zone_refused(result: Result<Value, String>) -> bool {
    result.err().is_some_and(|error| error.starts_with("slicc: refused:"))
}

fn zone_send(cdp: &mut Cdp, method: &str, params: Value, session: Option<&str>) -> Result<Value, String> {
    cdp.call(method, params, session)
}

fn zone_surfaces(host: &str, blanket: bool) -> [bool; 6] {
    let url = format!("https://{host}/");
    let commands = [
        ("Page.navigate", json!({"url":url})),
        ("Target.createTarget", json!({"url":url})),
        ("Network.setCookie", json!({"name":"x","value":"y","domain":format!(".{host}"),"path":"/"})),
        ("Storage.setCookies", json!({"cookies":[{"name":"x","value":"y","domain":format!(".{host}"),"path":"/"}]})),
        ("DOMStorage.getDOMStorageItems", json!({"storageId":{"storageKey":url,"isLocalStorage":true}})),
    ];
    let refused: Vec<bool> = commands.into_iter().map(|(method, params)| zone_refused(zone_send(&mut zone_backend("about:blank", blanket), method, params, Some("S")))).collect();
    let attach = ("Target.attachToTarget", json!({"targetId":"T","flatten":true}));
    let attached = zone_refused(zone_send(&mut zone_backend(&url, blanket), attach.0, attach.1, None));
    [refused[0], refused[1], attached, refused[2], refused[3], refused[4]]
}

#[test]
fn the_cdp_guard_refuses_protected_zone_hosts_and_admits_ordinary_ones() {
    for host in ZONE_PROTECTED {
        assert_eq!(zone_surfaces(host, false), [true; 6], "{host}");
        assert_eq!(zone_surfaces(host, true), [true; 6], "{host}");
    }
    for host in ZONE_ORDINARY {
        let apex = host == "sliccy.ai";
        let blanket = host.ends_with("sliccy.ai");
        assert_eq!(zone_surfaces(host, false), [false, false, false, apex, apex, false], "{host}");
        assert_eq!(zone_surfaces(host, true), [blanket; 6], "{host}");
    }
}

#[test]
fn a_cookie_read_on_an_ordinary_zone_host_drops_the_parent_domain_cookies() {
    for host in ["get.sliccy.ai", "echo.sliccy.ai", "sliccy.ai", "a.b.sliccy.ai"] {
        let url = format!("https://{host}/");
        let read = zone_send(&mut zone_backend("about:blank", false), READ, json!({"urls":[url]}), Some("S")).unwrap();
        let names: Vec<&str> = read["cookies"].as_array().unwrap().iter().filter_map(|cookie| cookie["name"].as_str()).collect();
        assert_eq!(names, ["own", "deep"], "{host}");
        assert!(!read.to_string().contains("SECRET"), "{host}");
        let blanket = zone_send(&mut zone_backend("about:blank", true), READ, json!({"urls":[url]}), Some("S")).unwrap();
        assert_eq!(blanket["cookies"], json!([]), "{host}");
    }
    for host in ZONE_PROTECTED {
        let read = zone_send(&mut zone_backend("about:blank", false), READ, json!({"urls":[format!("https://{host}/")]}), Some("S"));
        assert!(read.as_ref().is_ok_and(|read| !read.to_string().contains("SECRET")) || zone_refused(read), "{host}");
    }
}

fn storage_backend(guard: &crate::protected::Protected) -> Cdp {
    let mut cdp = zone_backend("about:blank", false);
    cdp.guard = guard.clone();
    cdp
}

fn storage_events(origin: &str, key: &str) -> [Value; 5] {
    [
        json!({"method":"DOMStorage.domStorageItemAdded","sessionId":"S","params":{"storageId":{"storageKey":key,"isLocalStorage":true},"key":"k","newValue":"PARTITION_VALUE"}}),
        json!({"method":"DOMStorage.domStorageItemUpdated","sessionId":"S","params":{"storageId":{"storageKey":key,"isLocalStorage":false},"key":"k","oldValue":"a","newValue":"PARTITION_VALUE"}}),
        json!({"method":"Storage.cacheStorageContentUpdated","params":{"origin":origin,"storageKey":key,"bucketId":"b","cacheName":"PARTITION_VALUE"}}),
        json!({"method":"Storage.indexedDBContentUpdated","params":{"origin":origin,"storageKey":key,"bucketId":"b","databaseName":"PARTITION_VALUE","objectStoreName":"o"}}),
        json!({"method":"Storage.storageBucketCreatedOrUpdated","params":{"bucketInfo":{"bucket":{"storageKey":key,"name":"PARTITION_VALUE"},"id":"b","expiration":0,"quota":0,"persistent":false,"durability":"relaxed"}}}),
    ]
}

fn storage_delivered(guard: &crate::protected::Protected, event: &Value) -> bool {
    let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
    cdp.guard = guard.clone();
    cdp.absorb(event.clone());
    serde_json::to_string(cdp.events()).unwrap().contains("PARTITION_VALUE")
}

fn storage_key_paths(guard: &crate::protected::Protected, origin: &str, key: &str, refused: bool) {
    let widget = "https://widget.example.test";
    let commands = [
        (STORAGE_READ, json!({"storageId":{"storageKey":key,"isLocalStorage":true}})),
        ("IndexedDB.requestDatabaseNames", json!({"storageKey":key})),
        ("CacheStorage.requestEntries", json!({"cacheId":format!("{key}|cache"),"skipCount":0,"pageSize":10})),
        ("Storage.clearDataForStorageKey", json!({"storageKey":key,"storageTypes":"all"})),
        ("FileSystem.getDirectory", json!({"bucketFileSystemLocator":{"storageKey":key,"pathComponents":[]}})),
    ];
    for event in storage_events(origin, key) {
        assert_eq!(storage_delivered(guard, &event), !refused, "{event}");
    }
    for (method, params) in commands {
        let result = zone_send(&mut storage_backend(guard), method, params.clone(), Some("S"));
        assert!(if refused { zone_refused(result) } else { result.is_ok() }, "{method} {params}");
    }
    let frame_key = storage_backend(guard).after("Storage.getStorageKeyForFrame", &json!({"frameId":"F"}), Some("S"), json!({"storageKey":key}));
    let cache = json!({"cacheId":format!("{key}|cache"),"securityOrigin":widget,"storageKey":key,"cacheName":"PARTITION_VALUE"});
    let cache_names = storage_backend(guard).after("CacheStorage.requestCacheNames", &json!({"securityOrigin":widget}), Some("S"), json!({"caches":[cache]}));
    if refused {
        assert!(zone_refused(frame_key), "{key}");
        assert!(zone_refused(cache_names), "{key}");
    } else {
        assert_eq!(frame_key.unwrap(), json!({"storageKey":key}), "{key}");
        assert!(cache_names.unwrap().to_string().contains("PARTITION_VALUE"), "{key}");
    }
    assert_eq!(guard.storage_key(key), refused, "{key}");
}

#[test]
fn storage_events_commands_and_replies_take_the_engine_verdict_on_a_storage_key() {
    let widget = "https://widget.example.test";
    let corpus = slicc_browsers::protected::vectors();
    let guard = crate::protected::Protected::new(&corpus.origins.iter().map(String::as_str).collect::<Vec<_>>());
    let backend = || storage_backend(&guard);
    let events = storage_events;
    let delivered = |event: &Value| storage_delivered(&guard, event);
    let protected = [
        (widget, format!("{widget}/^0https://seven.sliccy.ai")),
        (widget, format!("{widget}/^0https://vault.sliccy.ai")),
        (widget, format!("{widget}/^0https://sliccy.ai")),
        ("https://seven.sliccy.ai", "https://seven.sliccy.ai/^0https://example.org".to_string()),
        ("https://seven.sliccy.ai", "https://seven.sliccy.ai/^412345^567890^6https://example.org".to_string()),
        ("https://vault.sliccy.ai", "https://vault.sliccy.ai/^31".to_string()),
    ];
    let ordinary = [
        format!("{widget}/"),
        format!("{widget}/^0https://example.org"),
        format!("{widget}/^31"),
        format!("{widget}/^112345^267890"),
        format!("{widget}/^412345^567890^6https://example.org"),
        format!("{widget}/^412345^567890^6"),
        format!("{widget}/^412345^567890^6https://seven.sliccy.ai"),
        format!("{widget}/^412345^567890^6https://vault.sliccy.ai"),
        format!("{widget}/^41^52^6chrome://newtab"),
        format!("{widget}/^0https://get.sliccy.ai"),
    ];
    let check = |origin: &str, key: &str, refused: bool| storage_key_paths(&guard, origin, key, refused);
    for (origin, key) in protected { check(origin, &key, true); }
    for key in ordinary { check(widget, &key, false); }
    for row in corpus.storage_keys { check(widget, &row.key, row.protected); }
    for params in [json!({}), json!({"storageKey":null}), json!({"cacheId":5}),
        json!({"storageKey":format!("{widget}/"),"securityOrigin":"null"}),
        json!({"origin":format!("{widget}/^0https://sliccy.ai")})] {
        assert!(!backend().storage_scope_verified(&params), "{params}");
    }
    assert!(backend().storage_scope_verified(&json!({"origin":widget})));
    for site in slicc_browsers::catalog().protected_origins.scheme_exceptions {
        assert_eq!(url::Url::parse(&site).unwrap().origin().ascii_serialization(), "null");
        for key in [format!("{site}/"), format!("{widget}/^0{site}"), format!("{site}/^0{widget}"), format!("{site}/^31"),
            format!("{site}/^11^22"), format!("{site}/^41^52^6"), format!("{site}/^41^52^6{widget}"), format!("{widget}/^41^52^6{site}")] {
            check(widget, &key, false);
        }
        assert!(!backend().storage_scope_verified(&json!({"securityOrigin":site})));
    }
    for result in [json!({}), json!({"storageKey":null}), json!({"storageKey":7}), json!({"storageKey":[format!("{widget}/")]})] {
        let mut cdp = zone_backend("about:blank", false);
        assert!(zone_refused(cdp.after("Storage.getStorageKeyForFrame", &json!({"frameId":"F"}), Some("S"), result.clone())), "{result}");
    }
    for result in [json!({}), json!(null), json!([]), json!("caches"), json!({"caches":null}), json!({"caches":{}})] {
        let mut cdp = zone_backend("about:blank", false);
        assert!(zone_refused(cdp.after("CacheStorage.requestCacheNames", &json!({"securityOrigin":widget}), Some("S"), result.clone())), "{result}");
    }
    let mut cdp = zone_backend("about:blank", false);
    assert_eq!(cdp.after("CacheStorage.requestCacheNames", &json!({"securityOrigin":widget}), Some("S"), json!({"caches":[]})).unwrap(), json!({"caches":[]}));
    for key in [json!(null), json!(7)] {
        for mut event in events(widget, "") {
            let path = if event["method"].as_str().unwrap().starts_with("DOMStorage.") { "/params/storageId/storageKey" } else if event["method"] == "Storage.storageBucketCreatedOrUpdated" { "/params/bucketInfo/bucket/storageKey" } else { "/params/storageKey" };
            *event.pointer_mut(path).unwrap() = key.clone();
            assert!(!delivered(&event), "{event}");
        }
    }
    for event in [
        json!({"method":"Storage.indexedDBContentUpdated","params":{"origin":widget,"bucketId":"b","databaseName":"PARTITION_VALUE","objectStoreName":"o"}}),
        json!({"method":"Storage.storageBucketCreatedOrUpdated","params":{"bucketInfo":{"bucket":{"name":"PARTITION_VALUE"},"id":"b"}}}),
    ] {
        assert!(!delivered(&event), "{event}");
    }
    let handshake = json!({"method":"Network.webSocketHandshakeResponseReceived","sessionId":"S","params":{"requestId":"W","timestamp":1.0,"response":{"status":101,"statusText":"Switching Protocols","headers":{"Upgrade":"websocket"},"requestHeaders":{"cacheId":"build-42","storageKey":"build-42","X-Marker":"PARTITION_VALUE"}}}});
    let mut cdp = Cdp::from_transport(Box::new(OrdinaryReviewTransport { inbox: VecDeque::new() }));
    cdp.absorb(handshake.clone());
    assert_eq!(cdp.events(), &[handshake]);
}

#[test]
fn a_storage_key_host_that_spells_an_asterisk_as_percent_2a_takes_the_verdict_of_its_real_host() {
    use slicc_browsers::engine::Role;
    let widget = "https://widget.example.test";
    let corpus = slicc_browsers::protected::vectors();
    let guard = crate::protected::Protected::new(&corpus.origins.iter().map(String::as_str).collect::<Vec<_>>());
    let role = |key: &str| guard.engine().unwrap().storage_key_class(key).role;
    for (key, expected) in [
        ("http://a%2Ab.example.test/".to_string(), Role::Ordinary),
        ("http://a%2Ab.example.test/^31".to_string(), Role::Ordinary),
        ("https://a%2Ab.echo.sliccy.ai/".to_string(), Role::Ordinary),
        (format!("{widget}/^0http://a%2Ab.test"), Role::Ordinary),
        ("https://get.sliccy.ai/^0https://a%2Ab.example.test".to_string(), Role::Ordinary),
        (format!("{widget}/^41^52^6https://a%2Ab.test:8443"), Role::Ordinary),
        (format!("{widget}/^41^52^6file://a%2Ab.test"), Role::Ordinary),
        ("https://a%2Ab.sliccy.ai/".to_string(), Role::Slicc),
        ("https://%2A%2A.sliccy.ai:8443/".to_string(), Role::Slicc),
        (format!("{widget}/^0https://%2A.sliccy.ai"), Role::Slicc),
        (format!("https://a%2Ab.sliccy.ai/^0{widget}"), Role::Slicc),
        ("chrome://a%2Ab/".to_string(), Role::Browser),
    ] {
        storage_key_paths(&guard, widget, &key, expected != Role::Ordinary);
        assert_eq!(role(&key), expected, "{key}");
    }
}

#[test]
fn a_storage_key_with_a_literal_asterisk_another_host_escape_or_a_file_host_is_unparseable() {
    use slicc_browsers::engine::Role;
    let widget = "https://widget.example.test";
    let corpus = slicc_browsers::protected::vectors();
    let guard = crate::protected::Protected::new(&corpus.origins.iter().map(String::as_str).collect::<Vec<_>>());
    for key in [
        "http://a*b.example.test/".to_string(),
        "https://*.example.test/".to_string(),
        format!("{widget}/^0http://a*b.test"),
        format!("{widget}/^41^52^6https://a*b.test"),
        "http://a%2ab.example.test/".to_string(),
        "http://a%252Ab.example.test/".to_string(),
        "http://a%20b.example.test/".to_string(),
        "http://a%2Ab%2Eexample.test/".to_string(),
        format!("{widget}/^41^52^6https://a%2ab.test"),
        format!("{widget}/^41^52^6https://a%252Ab.test"),
        "file://server/".to_string(),
        format!("{widget}/^0file://server"),
        "file://a%2Ab.test/".to_string(),
    ] {
        storage_key_paths(&guard, widget, &key, true);
        assert_eq!(guard.engine().unwrap().storage_key_class(&key).role, Role::Unparseable, "{key}");
    }
    for key in ["file:///".to_string(), format!("{widget}/^0file://")] {
        storage_key_paths(&guard, widget, &key, true);
        assert_eq!(guard.engine().unwrap().storage_key_class(&key).role, Role::File, "{key}");
    }
}

#[test]
fn partitioned_storage_under_the_apex_site_stays_refused() {
    for key in ["https://widget.example/^0https://sliccy.ai", "https://get.sliccy.ai/^0https://sliccy.ai", "https://widget.example/^0https://main--seven.sliccy.ai"] {
        let refused = zone_refused(zone_send(&mut zone_backend("about:blank", false), STORAGE_READ, json!({"storageId":{"storageKey":key,"isLocalStorage":true}}), Some("S")));
        assert!(refused, "{key}");
    }
    for key in ["https://widget.example/^0https://get.sliccy.ai", "https://widget.example/^0https://a.b.sliccy.ai", "https://lease-pilot.sliccy.ai/^31"] {
        let refused = zone_refused(zone_send(&mut zone_backend("about:blank", false), STORAGE_READ, json!({"storageId":{"storageKey":key,"isLocalStorage":true}}), Some("S")));
        assert!(!refused, "{key}");
    }
}

#[test]
fn an_ordinary_zone_tab_closes_and_a_seven_preview_on_its_os_stays_open() {
    for url in ["https://lease-pilot.sliccy.ai/", "https://lease-pilot.sliccy.ai/os/x", "https://get.sliccy.ai/os/", "https://echo.sliccy.ai/", "https://sliccy.ai/os/x", "https://a.b.sliccy.ai/os/x"] {
        let (mut cdp, sent, _, _) = close_probe(url);
        assert!(!super::kept_document(&cdp.guard, url), "{url}");
        assert_eq!(cdp.closable_tab("T"), Some(true), "{url}");
        allow_close(&mut cdp, &sent, url);
        let (mut cdp, sent, _, _) = close_probe(url);
        cdp.guard = crate::protected::Protected::with_rules(crate::protected::blanket_rules(), &["http://127.0.0.1:8085"]);
        if url.starts_with("https://lease-pilot.sliccy.ai/") {
            refuse_close(&mut cdp, &sent, url);
        } else {
            assert!(cdp.target_protected("T", false).unwrap(), "{url}");
        }
    }
    for url in ["https://main--seven.sliccy.ai/os/", "https://www.sliccy.ai/os/index.html", "https://vault-preview.sliccy.ai/"] {
        let (mut cdp, sent, _, _) = close_probe(url);
        assert!(super::kept_document(&cdp.guard, url), "{url}");
        refuse_close(&mut cdp, &sent, url);
    }
}

fn zone_twin_outcomes(url: &str) -> (Vec<String>, Vec<String>) {
    let (scheme, rest) = url.split_once("://").unwrap();
    let written = rest.trim_end_matches('/');
    let host = url::Url::parse(url).ok().and_then(|parsed| parsed.host_str().map(str::to_string)).unwrap_or_else(|| written.to_string());
    let origin = format!("{scheme}://{host}");
    let mask = |text: String| text.replace(url, "URL").replace(&format!("{origin}/"), "URL").replace(&origin, "ORIGIN").replace(written, "HOST").replace(&host, "HOST");
    let outcome = |result: Result<Value, String>| mask(format!("{result:?}"));
    let mut refused = Vec::new();
    let mut shown = Vec::new();
    let mut listed = url_backend(url);
    shown.push(serde_json::to_string(&listed.call("Target.getTargets", json!({}), None).unwrap()).unwrap());
    refused.push(format!("listed and protected {}", listed.is_protected_target("T")));
    refused.push(outcome(url_backend(url).call("Target.attachToTarget", json!({"targetId":"T","flatten":true}), None)));
    refused.push(outcome(url_backend(url).call("Page.navigateToHistoryEntry", json!({"entryId":1}), Some("S"))));
    for (method, params) in [
        ("Target.createTarget", json!({"url":url})),
        ("Page.navigate", json!({"url":url})),
        ("Network.setCookie", json!({"url":url,"name":"x","value":"y"})),
        ("Network.deleteCookies", json!({"url":url,"name":"x"})),
        ("Network.getCookies", json!({"urls":["https://example.test/",url]})),
        ("Storage.setCookies", json!({"cookies":[{"url":url,"name":"x","value":"y"}]})),
        ("Storage.getUsageAndQuota", json!({"origin":url})),
    ] {
        refused.push(format!("{method} {}", outcome(url_backend("about:blank").call(method, params, Some("S")))));
    }
    refused.push(outcome(url_backend("about:blank").notify("Slicc.action", json!({"url":url,"phase":"start"}), None).map(|_| json!(null))));
    for event in [
        json!({"method":"Page.frameNavigated","sessionId":"S","params":{"frame":{"id":"F","url":url,"securityOrigin":origin}}}),
        json!({"method":"Runtime.executionContextCreated","sessionId":"S","params":{"context":{"id":1,"origin":origin,"auxData":{"isDefault":true}}}}),
        json!({"method":"Network.requestWillBeSent","sessionId":"S","params":{"requestId":"R","request":{"url":url}}}),
    ] {
        let mut cdp = url_backend("about:blank");
        cdp.absorb(event.clone());
        refused.push(mask(format!("{} {}", serde_json::to_string(cdp.events()).unwrap(), cdp.blocked.contains("S"))));
    }
    for kind in ["page", "iframe"] {
        for method in ["Target.targetCreated", "Target.targetInfoChanged"] {
            let mut cdp = url_backend("about:blank");
            cdp.absorb(json!({"method":method,"params":{"targetInfo":{"targetId":"T","type":kind,"url":url,"title":"SECRET"}}}));
            refused.push(format!("{method} {kind} protected {}", cdp.is_protected_target("T")));
            shown.push(serde_json::to_string(cdp.events()).unwrap());
        }
    }
    let guard = crate::protected::Protected::default();
    refused.push(format!("{} {} {} {} {}", guard.url(url), guard.url_read_only(url), guard.unparseable(url), guard.sheet_withheld(url), guard.refusal_for_url(url)));
    (refused, shown)
}

#[test]
fn a_zone_host_that_idna_rejects_is_guarded_like_the_seven_host_at_its_place() {
    for (url, twin) in [
        ("http://xn--a.sliccy.ai/", "http://seven.sliccy.ai/"),
        ("http://xn--1ug.sliccy.ai/", "http://seven.sliccy.ai/"),
        ("https://xn--a.sliccy.ai/", "https://seven.sliccy.ai/"),
        ("https://xn--1ug.sliccy.ai/", "https://seven.sliccy.ai/"),
        ("https://xn--4db870i.sliccy.ai/", "https://seven.sliccy.ai/"),
        ("https://xn--a-lld.sliccy.ai/", "https://seven.sliccy.ai/"),
        ("https://\u{5d0}\u{1b3a}.sliccy.ai/", "https://seven.sliccy.ai/"),
        ("http://\u{627}\u{1b42}.sliccy.ai/", "http://seven.sliccy.ai/"),
        ("http://\u{200d}.sliccy.ai/", "http://seven.sliccy.ai/"),
        ("wss://xn--a.sliccy.ai/", "wss://seven.sliccy.ai/"),
    ] {
        assert!(crate::protected::Protected::default().url(url), "{url}");
        let (refused, shown) = zone_twin_outcomes(url);
        assert_eq!(refused, zone_twin_outcomes(twin).0, "{url}");
        for text in shown {
            assert!(!text.contains("SECRET") && !text.contains("sliccy") && !text.contains("xn--") && !text.contains('\u{1b3a}') && !text.contains('\u{1b42}'), "{url} {text}");
            assert!(text == "[]" || text.contains("\"url\":\"about:blank\""), "{url} {text}");
        }
    }
    for url in ["https://xn--a.b.sliccy.ai/", "https://xn--4db870i.b.sliccy.ai/", "https://xn--4db870i.example/"] {
        let guard = crate::protected::Protected::default();
        assert!(guard.url(url) && guard.unparseable(url), "{url}");
        assert_eq!(guard.refusal_for_url(url), slicc_browsers::catalog().protected_origins.unparseable_refusal, "{url}");
        let mut cdp = url_backend(url);
        assert_eq!(cdp.call("Target.getTargets", json!({}), None).unwrap()["targetInfos"], json!([]), "{url}");
        assert_eq!(url_backend("about:blank").call("Page.navigate", json!({"url":url}), Some("S")).unwrap_err(), format!("{}\n", guard.refusal_for_url(url)), "{url}");
    }
}
