const COMMAND_SCOPE: &str = "slicc: refused: this command is outside the client command scope\n";

const CATALOG_NEVER_FORWARD: &[&str] = &[
    "BackgroundService.clearEvents",
    "Emulation.addScreen",
    "Emulation.getScreenInfos",
    "Emulation.removeScreen",
    "Emulation.setPrimaryScreen",
    "Emulation.updateScreen",
    "Network.deleteDeviceBoundSession",
    "Network.enableDeviceBoundSessions",
    "ServiceWorker.stopAllWorkers",
    "Storage.getPrivateVerificationTokens",
    "Storage.getTrustTokens",
    "Browser.addMockCamera",
    "Browser.addPrivacySandboxEnrollmentOverride",
    "Browser.close",
    "Browser.crash",
    "Browser.crashGpuProcess",
    "Browser.executeBrowserCommand",
    "Browser.getBrowserCommandLine",
    "Browser.setDockTile",
    "Browser.setGlobalPrivacyControl",
    "Cast.*",
    "Extensions.*",
    "Memory.forciblyPurgeJavaScriptMemory",
    "Memory.getAllTimeSamplingProfile",
    "Memory.getDOMCountersForLeakDetection",
    "Memory.getBrowserSamplingProfile",
    "Memory.getSamplingProfile",
    "Memory.prepareForLeakDetection",
    "Memory.setPressureNotificationsSuppressed",
    "Memory.simulatePressureNotification",
    "Memory.startSampling",
    "Memory.stopSampling",
    "Network.clearBrowserCache",
    "PWA.changeAppUserSettings",
    "PWA.install",
    "PWA.launch",
    "PWA.launchFilesInApp",
    "PWA.openCurrentPageInApp",
    "PWA.uninstall",
    "Page.setDownloadBehavior",
    "Security.setIgnoreCertificateErrors",
    "Security.setOverrideCertificateErrors",
    "SystemInfo.getInfo",
    "SystemInfo.getProcessInfo",
    "Target.exposeDevToolsProtocol",
    "Target.getDevToolsTarget",
    "Target.openDevTools",
    "Target.sendMessageToTarget",
    "Target.setRemoteLocations",
    "Tethering.*",
    "Tracing.*",
];

const COMMAND_SCOPE_DOMAINS: &[(&str, &[&str])] = &[
    ("Cast", &["enable", "disable", "setSinkToUse", "startDesktopMirroring", "startTabMirroring", "stopCasting", "madeUpCommand"]),
    ("Extensions", &["triggerAction", "loadUnpacked", "getExtensions", "uninstall", "getStorageItems", "removeStorageItems", "clearStorageItems", "setStorageItems", "madeUpCommand"]),
    ("Tethering", &["bind", "unbind", "madeUpCommand"]),
    ("Tracing", &["clone", "end", "flush", "getCategories", "getTrackEventDescriptor", "recordClockSyncMarker", "requestMemoryDump", "start", "madeUpCommand"]),
];

const COMMAND_SCOPE_ROUTES: &[Option<&str>] = &[None, Some("S"), Some("S-CHILD"), Some("S-WORKER"), Some("S-SHARED"), Some("S-SERVICE")];

fn command_scope_methods() -> Vec<String> {
    let mut methods = Vec::new();
    for entry in CATALOG_NEVER_FORWARD {
        match entry.strip_suffix(".*") {
            Some(domain) => {
                let (_, names) = COMMAND_SCOPE_DOMAINS.iter().find(|(known, _)| *known == domain).unwrap_or_else(|| panic!("{entry} needs its methods"));
                methods.extend(names.iter().map(|name| format!("{domain}.{name}")));
            }
            None => methods.push(entry.to_string()),
        }
    }
    methods
}

fn command_scope_params(method: &str, session: Option<&str>) -> Vec<Value> {
    let target = session.map_or("T".to_string(), |session| session.replacen('S', "T", 1));
    let mut realistic = json!({"targetId": target, "manifestId": "https://ordinary.test/manifest.json", "id": "E", "sinkName": "sink", "port": 9300});
    if method == "Page.setDownloadBehavior" { realistic = json!({"behavior": "deny"}); }
    vec![json!({}), realistic]
}

fn command_scope_refused(method: &str, session: Option<&str>) {
    for params in command_scope_params(method, session) {
        let (mut cdp, record) = browser_cache_client();
        let outcomes = [
            ("call", cdp.call(method, params.clone(), session).map(drop)),
            ("call_for", cdp.call_for(method, params.clone(), session, Duration::from_secs(2)).map(drop)),
            ("notify", cdp.notify(method, params.clone(), session)),
            ("batch", cdp.call_batch(method, vec![params.clone()], session).map(drop)),
            ("batch of two", cdp.call_batch(method, vec![params.clone(), params.clone()], session).map(drop)),
            ("call_enable", cdp.call_enable(method, params.clone(), session).map(drop).map_err(|(_, message)| message)),
        ];
        for (entry, outcome) in outcomes {
            let message = outcome.expect_err(&format!("{entry} {method} {session:?} {params}"));
            assert!(message.starts_with("slicc: refused: "), "{entry} {method} {session:?} {params}: {message}");
        }
        assert_eq!(browser_cache_sent(&record, method), 0, "{method} {session:?} {params}: {:?}", record.borrow().sent);
    }
}

#[test]
fn command_scope_list_is_refused_before_forwarding_on_the_browser_route() {
    for method in command_scope_methods() { command_scope_refused(&method, None); }
}

#[test]
fn command_scope_list_is_refused_before_forwarding_on_a_page_session() {
    for method in command_scope_methods() { command_scope_refused(&method, Some("S")); }
}

#[test]
fn command_scope_list_is_refused_before_forwarding_on_a_child_frame_session() {
    for method in command_scope_methods() { command_scope_refused(&method, Some("S-CHILD")); }
}

#[test]
fn command_scope_list_is_refused_before_forwarding_on_worker_sessions() {
    for method in command_scope_methods() {
        for session in ["S-WORKER", "S-SHARED", "S-SERVICE"] { command_scope_refused(&method, Some(session)); }
    }
}

#[test]
fn command_scope_refusal_names_the_scope_for_commands_without_an_earlier_reason() {
    for (domain, name) in [("Browser", "getBrowserCommandLine"), ("SystemInfo", "getInfo"), ("SystemInfo", "getProcessInfo"), ("Memory", "startSampling"), ("Cast", "madeUpCommand"), ("Tethering", "bind")] {
        let method = format!("{domain}.{name}");
        for session in COMMAND_SCOPE_ROUTES {
            let (mut cdp, record) = browser_cache_client();
            assert_eq!(cdp.call(&method, json!({}), *session).unwrap_err(), COMMAND_SCOPE, "{method} {session:?}");
            assert_eq!(cdp.notify(&method, json!({}), *session).unwrap_err(), COMMAND_SCOPE, "{method} {session:?}");
            assert_eq!(browser_cache_sent(&record, &method), 0, "{method} {session:?}");
        }
    }
}

#[test]
fn command_scope_leaves_the_guard_and_ordinary_commands_working() {
    let (mut cdp, record) = browser_cache_client();
    for method in command_scope_methods() {
        let _ = cdp.call(&method, json!({}), Some("S"));
    }
    cdp.call("Target.getTargets", json!({}), None).unwrap();
    assert_eq!(browser_cache_sent(&record, "Target.getTargets"), 1);
    for (domain, name) in [("SystemInfo", "getInfo"), ("Browser", "getBrowserCommandLine")] {
        let method = format!("{domain}.{name}");
        cdp.raw_call(&method, json!({}), None, Duration::from_secs(2)).unwrap();
        assert_eq!(browser_cache_sent(&record, &method), 1, "{method}");
    }
}

#[test]
fn command_scope_matches_the_catalog_fixture() {
    assert_eq!(CATALOG_NEVER_FORWARD.len(), 51);
    assert_eq!(crate::shield::NEVER_FORWARD, CATALOG_NEVER_FORWARD);
    assert_eq!(command_scope_methods().len(), 75);
    for method in command_scope_methods() { assert!(crate::shield::never_forward(&method), "{method}"); }
}

#[test]
fn command_scope_refuses_the_published_never_forward_list_and_emulation_get_screen_infos() {
    let catalog: slicc_browsers::CatalogWithCommandScope = serde_json::from_str(slicc_browsers::CATALOG).unwrap();
    let published = catalog.command_scope.unwrap().never_forward;
    let kept: Vec<&str> = crate::shield::NEVER_FORWARD.iter().copied().filter(|entry| *entry != "Emulation.getScreenInfos").collect();
    assert_eq!(kept, published);
    assert_eq!(crate::shield::NEVER_FORWARD.len(), published.len() + 1);
    assert!(crate::shield::never_forward("Emulation.getScreenInfos"));
}

#[test]
fn command_scope_wildcards_cover_whole_domains_only() {
    for domain in ["Cast", "Extensions", "Tethering", "Tracing"] {
        assert!(crate::shield::never_forward(&format!("{domain}.anything")), "{domain}");
        assert!(!crate::shield::never_forward(domain), "{domain}");
    }
    for (domain, name) in [("Castle", "enable"), ("Trac", "start"), ("SystemInfo", "getFeatureState"), ("Memory", "getDOMCounters"), ("Browser", "getVersion")] {
        assert!(!crate::shield::never_forward(&format!("{domain}.{name}")), "{domain}.{name}");
    }
}

#[derive(Default)]
struct DownloadRecord {
    sent: Vec<Value>,
    inbox: VecDeque<String>,
}

struct DownloadRecorder(std::rc::Rc<std::cell::RefCell<DownloadRecord>>);

impl Transport for DownloadRecorder {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let command: Value = serde_json::from_str(text).unwrap();
        let mut record = self.0.borrow_mut();
        let result = match command["method"].as_str() {
            Some("Target.getBrowserContexts") => json!({"browserContextIds":["OWN"]}),
            Some("Target.getTargetInfo") if command["sessionId"].is_null() && command["params"]["targetId"].is_null() => json!({"targetInfo":{"targetId":"BROWSER","type":"browser","url":""}}),
            _ => json!({}),
        };
        record.inbox.push_back(json!({"id":command["id"],"result":result}).to_string());
        record.sent.push(command);
        Ok(())
    }

    fn recv_text(&mut self, _deadline: Instant) -> Result<Option<String>, String> {
        Ok(self.0.borrow_mut().inbox.pop_front())
    }
}

fn download_client() -> (Cdp, std::rc::Rc<std::cell::RefCell<DownloadRecord>>) {
    let (mut cdp, _) = browser_cache_client();
    let record = std::rc::Rc::new(std::cell::RefCell::new(DownloadRecord::default()));
    cdp.ws = Box::new(DownloadRecorder(record.clone()));
    (cdp, record)
}

fn download_outcomes() -> Vec<String> {
    let commands = [
        ("Browser.setDownloadBehavior", json!({"behavior":"deny"})),
        ("Browser.setDownloadBehavior", json!({"behavior":"allow","downloadPath":"/downloads"})),
        ("Browser.setDownloadBehavior", json!({"behavior":"allowAndName","downloadPath":"/downloads","eventsEnabled":true,"browserContextId":"OWN"})),
        ("Browser.setDownloadBehavior", json!({"behavior":"default"})),
        ("Browser.cancelDownload", json!({"guid":"D"})),
        ("Browser.cancelDownload", json!({"guid":"D","browserContextId":"OWN"})),
    ];
    let mut rows = Vec::new();
    for session in COMMAND_SCOPE_ROUTES {
        for (method, params) in &commands {
            for entry in ["call", "notify"] {
                let (mut cdp, record) = download_client();
                let outcome = match entry {
                    "call" => cdp.call(method, params.clone(), *session).map(drop),
                    _ => cdp.notify(method, params.clone(), *session),
                };
                let sent = record.borrow().sent.iter().filter(|command| command["method"] == *method).count();
                rows.push(format!("{} {entry} {method} {params} -> {} sent={sent}", session.unwrap_or("browser"), outcome.map_or_else(|message| message.trim_end().to_string(), |_| "ok".to_string())));
            }
        }
    }
    let events = [
        json!({"method":"Page.downloadWillBegin","sessionId":"S","params":{"frameId":"F","guid":"G","url":"https://ordinary.test/file.zip","suggestedFilename":"file.zip"}}),
        json!({"method":"Page.downloadProgress","sessionId":"S","params":{"guid":"G","totalBytes":4,"receivedBytes":4,"state":"completed"}}),
        json!({"method":"Browser.downloadWillBegin","params":{"frameId":"F","guid":"G","url":"https://ordinary.test/file.zip","suggestedFilename":"file.zip"}}),
        json!({"method":"Browser.downloadProgress","params":{"guid":"G","totalBytes":4,"receivedBytes":4,"state":"completed","filePath":"/downloads/G"}}),
    ];
    for event in events {
        let (mut cdp, _) = download_client();
        let mark = cdp.events().len();
        cdp.absorb(event.clone());
        let published: Vec<String> = cdp.events()[mark..].iter().map(Value::to_string).collect();
        rows.push(format!("event {} -> {}", event["method"].as_str().unwrap(), if published.is_empty() { "withheld".to_string() } else { published.join(" ") }));
    }
    rows
}

#[test]
fn command_scope_keeps_download_behaviour_cancellation_and_events_as_they_were() {
    let rows = download_outcomes();
    let expected: Vec<String> = DOWNLOAD_GOLDEN.lines().map(str::to_string).collect();
    assert_eq!(rows, expected, "\n{}", rows.join("\n"));
}

const DOWNLOAD_GOLDEN: &str = r##"browser call Browser.setDownloadBehavior {"behavior":"deny"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
browser notify Browser.setDownloadBehavior {"behavior":"deny"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
browser call Browser.setDownloadBehavior {"behavior":"allow","downloadPath":"/downloads"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
browser notify Browser.setDownloadBehavior {"behavior":"allow","downloadPath":"/downloads"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
browser call Browser.setDownloadBehavior {"behavior":"allowAndName","browserContextId":"OWN","downloadPath":"/downloads","eventsEnabled":true} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
browser notify Browser.setDownloadBehavior {"behavior":"allowAndName","browserContextId":"OWN","downloadPath":"/downloads","eventsEnabled":true} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
browser call Browser.setDownloadBehavior {"behavior":"default"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
browser notify Browser.setDownloadBehavior {"behavior":"default"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
browser call Browser.cancelDownload {"guid":"D"} -> ok sent=1
browser notify Browser.cancelDownload {"guid":"D"} -> ok sent=1
browser call Browser.cancelDownload {"browserContextId":"OWN","guid":"D"} -> ok sent=1
browser notify Browser.cancelDownload {"browserContextId":"OWN","guid":"D"} -> ok sent=1
S call Browser.setDownloadBehavior {"behavior":"deny"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S notify Browser.setDownloadBehavior {"behavior":"deny"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S call Browser.setDownloadBehavior {"behavior":"allow","downloadPath":"/downloads"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S notify Browser.setDownloadBehavior {"behavior":"allow","downloadPath":"/downloads"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S call Browser.setDownloadBehavior {"behavior":"allowAndName","browserContextId":"OWN","downloadPath":"/downloads","eventsEnabled":true} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S notify Browser.setDownloadBehavior {"behavior":"allowAndName","browserContextId":"OWN","downloadPath":"/downloads","eventsEnabled":true} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S call Browser.setDownloadBehavior {"behavior":"default"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S notify Browser.setDownloadBehavior {"behavior":"default"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S call Browser.cancelDownload {"guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S notify Browser.cancelDownload {"guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S call Browser.cancelDownload {"browserContextId":"OWN","guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S notify Browser.cancelDownload {"browserContextId":"OWN","guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S-CHILD call Browser.setDownloadBehavior {"behavior":"deny"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-CHILD notify Browser.setDownloadBehavior {"behavior":"deny"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-CHILD call Browser.setDownloadBehavior {"behavior":"allow","downloadPath":"/downloads"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-CHILD notify Browser.setDownloadBehavior {"behavior":"allow","downloadPath":"/downloads"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-CHILD call Browser.setDownloadBehavior {"behavior":"allowAndName","browserContextId":"OWN","downloadPath":"/downloads","eventsEnabled":true} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-CHILD notify Browser.setDownloadBehavior {"behavior":"allowAndName","browserContextId":"OWN","downloadPath":"/downloads","eventsEnabled":true} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-CHILD call Browser.setDownloadBehavior {"behavior":"default"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-CHILD notify Browser.setDownloadBehavior {"behavior":"default"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-CHILD call Browser.cancelDownload {"guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S-CHILD notify Browser.cancelDownload {"guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S-CHILD call Browser.cancelDownload {"browserContextId":"OWN","guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S-CHILD notify Browser.cancelDownload {"browserContextId":"OWN","guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S-WORKER call Browser.setDownloadBehavior {"behavior":"deny"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-WORKER notify Browser.setDownloadBehavior {"behavior":"deny"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-WORKER call Browser.setDownloadBehavior {"behavior":"allow","downloadPath":"/downloads"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-WORKER notify Browser.setDownloadBehavior {"behavior":"allow","downloadPath":"/downloads"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-WORKER call Browser.setDownloadBehavior {"behavior":"allowAndName","browserContextId":"OWN","downloadPath":"/downloads","eventsEnabled":true} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-WORKER notify Browser.setDownloadBehavior {"behavior":"allowAndName","browserContextId":"OWN","downloadPath":"/downloads","eventsEnabled":true} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-WORKER call Browser.setDownloadBehavior {"behavior":"default"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-WORKER notify Browser.setDownloadBehavior {"behavior":"default"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-WORKER call Browser.cancelDownload {"guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S-WORKER notify Browser.cancelDownload {"guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S-WORKER call Browser.cancelDownload {"browserContextId":"OWN","guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S-WORKER notify Browser.cancelDownload {"browserContextId":"OWN","guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S-SHARED call Browser.setDownloadBehavior {"behavior":"deny"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-SHARED notify Browser.setDownloadBehavior {"behavior":"deny"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-SHARED call Browser.setDownloadBehavior {"behavior":"allow","downloadPath":"/downloads"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-SHARED notify Browser.setDownloadBehavior {"behavior":"allow","downloadPath":"/downloads"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-SHARED call Browser.setDownloadBehavior {"behavior":"allowAndName","browserContextId":"OWN","downloadPath":"/downloads","eventsEnabled":true} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-SHARED notify Browser.setDownloadBehavior {"behavior":"allowAndName","browserContextId":"OWN","downloadPath":"/downloads","eventsEnabled":true} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-SHARED call Browser.setDownloadBehavior {"behavior":"default"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-SHARED notify Browser.setDownloadBehavior {"behavior":"default"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-SHARED call Browser.cancelDownload {"guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S-SHARED notify Browser.cancelDownload {"guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S-SHARED call Browser.cancelDownload {"browserContextId":"OWN","guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S-SHARED notify Browser.cancelDownload {"browserContextId":"OWN","guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S-SERVICE call Browser.setDownloadBehavior {"behavior":"deny"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-SERVICE notify Browser.setDownloadBehavior {"behavior":"deny"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-SERVICE call Browser.setDownloadBehavior {"behavior":"allow","downloadPath":"/downloads"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-SERVICE notify Browser.setDownloadBehavior {"behavior":"allow","downloadPath":"/downloads"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-SERVICE call Browser.setDownloadBehavior {"behavior":"allowAndName","browserContextId":"OWN","downloadPath":"/downloads","eventsEnabled":true} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-SERVICE notify Browser.setDownloadBehavior {"behavior":"allowAndName","browserContextId":"OWN","downloadPath":"/downloads","eventsEnabled":true} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-SERVICE call Browser.setDownloadBehavior {"behavior":"default"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-SERVICE notify Browser.setDownloadBehavior {"behavior":"default"} -> slicc: refused: persistent page capabilities are not supported by slicc-cdp sent=0
S-SERVICE call Browser.cancelDownload {"guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S-SERVICE notify Browser.cancelDownload {"guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S-SERVICE call Browser.cancelDownload {"browserContextId":"OWN","guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
S-SERVICE notify Browser.cancelDownload {"browserContextId":"OWN","guid":"D"} -> slicc: refused: download cancellation requires a browser route sent=0
event Page.downloadWillBegin -> {"method":"Page.downloadWillBegin","params":{"frameId":"F","guid":"G","suggestedFilename":"file.zip","url":"https://ordinary.test/file.zip"},"sessionId":"S"}
event Page.downloadProgress -> {"method":"Page.downloadProgress","params":{"guid":"G","receivedBytes":4,"state":"completed","totalBytes":4},"sessionId":"S"}
event Browser.downloadWillBegin -> {"method":"Browser.downloadWillBegin","params":{"frameId":"F","guid":"G","suggestedFilename":"file.zip","url":"https://ordinary.test/file.zip"}}
event Browser.downloadProgress -> {"method":"Browser.downloadProgress","params":{"filePath":"/downloads/G","guid":"G","receivedBytes":4,"state":"completed","totalBytes":4}}"##;
