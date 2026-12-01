const ZONE_PROTECTED: [&str; 7] = ["seven.sliccy.ai", "main--seven.sliccy.ai", "www.sliccy.ai", "vault.sliccy.ai", "ordinary.sliccy.ai", "lars.sliccy.ai", "xn--sevn-dpa.sliccy.ai"];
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
