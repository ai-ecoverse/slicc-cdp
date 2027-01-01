use crate::spec::{self, Spec};

#[cfg(test)]
pub const UPSTREAM_PLAYWRIGHT_CLI: &str = "0.1.22";

const IMPLICIT_CLOSE: &str = "Without an ID, index or saved current tab, closing requires --tab <targetId> unless the only listed tab has an opening record for this CLI session on this endpoint (up to 4096 saved records). If the saved current tab is stale, closing is refused instead of selecting another tab.";

pub fn global_help() -> String {
    let mut lines = vec![
        "playwright-cli - run playwright mcp commands from terminal".to_string(),
        String::new(),
        "Usage: playwright-cli <command> [args] [options]".to_string(),
        "Usage: playwright-cli --cdp=<url> <command> [args] [options]".to_string(),
        "Usage: playwright-cli -s=<session> <command> [args] [options]".to_string(),
        String::new(),
        cdp_client::resolve::CONNECT_ORDER.to_string(),
        cdp_client::resolve::CDP_FORMS.to_string(),
        cdp_client::resolve::CDP_REPORT.to_string(),
        "On a sealed or document-locked root, Page.getFrameTree and Page.getResourceTree take only empty parameters. A locked root whose own document is ordinary, data: or opaque-origin is shown like an unlocked one, with its URL, securityOrigin, name and ordinary resources. A sealed root, such as an error page, a failed origin read or an inheriting blank page without a known origin, keeps only its IDs, a bare origin or neutral URL, an empty securityOrigin and no resources. A sealed root on Chrome's error page keeps chrome-error://chromewebdata/, securityOrigin :// and the failed page's origin as unreachableUrl. Protected children are placeholders. Ordinary children keep their own URLs, names and public resources; under a sealed root, a child of a protected or sealed frame has no name. Protected resources of every type are dropped. A protected root or unverified placement is refused.".to_string(),
        "On a verified ordinary page, Debugger.enable accepts only an optional non-negative numeric maxScriptsCacheSize. Debugger.disable takes no parameters. A plain Debugger.resume (no parameters) is allowed only for a current pause shown to that session. A successful reply consumes that pause’s one client resume. If the reply times out, the client cannot retry that pause; the guard will release it if it becomes stale.".to_string(),
        "Debugger parse events, pauses, source reads and pull coverage require a verified ordinary parsing context. A protected, sealed, locked or failed-read context is withheld. Judge scripts by embedderName, not a sourceURL comment: empty (eval or inline) and ordinary are eligible; protected or unparseable is withheld. Without embedderName only an unoverridden URL identifies the resource. Source maps and debugSymbols[].externalURL are still checked.".to_string(),
        "Runtime.addBinding is refused in all forms: target-wide, executionContextName and executionContextId. Binding registration will arrive with the engine's shared rule (slicc-browsers #508). Runtime.removeBinding still takes only a non-empty name on a verified ordinary session; it stops notifications without deleting an existing JavaScript function.".to_string(),
        "Of these five commands, a document lock permits only Debugger.disable for cleanup. The client session must be unblocked, its target must be a page or iframe that is neither protected nor abandoned, and the session must have no early-eval lease. The private early-eval lease handles its own pauses first. The public guard withholds subscription events and resumes hidden pauses. All five commands are refused while the guard observes an open JavaScript dialog on the target or its renderer has crashed.".to_string(),
        "On verified ordinary pages, Debugger.setSkipAllPauses takes a boolean skip on an enabled debugger. Profiler.startPreciseCoverage, Profiler.takePreciseCoverage, Profiler.getBestEffortCoverage and CSS.startRuleUsageTracking/stopRuleUsageTracking support pull coverage. Debugger.getScriptSource, CSS.getStyleSheetText and coverage entries require a published ID in the current document. An inline stylesheet, or a linked one whose sourceURL comes from a sourceURL comment (hasSourceURL: true), belongs to its frame; another linked stylesheet is checked by its real sourceURL. A stylesheet whose own, blob: or source map URL is on a protected site, or whose request was redirected from one, is shown with each of its URLs reduced to its origin and an empty source map URL; an extension, browser, file or unparseable own, redirect or source map URL withholds it. Scripts keep the protected-site rule. Coverage neither subscribes the client debugger nor shares the private early-eval lease. Triggered coverage updates are not published. Code-bearing new-document scripts remain refused.".to_string(),
        "On ordinary pages, Profiler.stop replies and Profiler.consoleProfileFinished preserve scriptless V8 pseudo-node names but anonymize other CPU call frames without a matching current published script and URL, dropping their positionTicks and deoptReason. Refusing a reply does not undo setup, a coverage counter reset or a profiling stop.".to_string(),
        "Storage keys in commands, events and replies use the slicc-browsers engine. Malformed keys are protected (unparseable). A host's %2A is judged as its real host; a literal *, %2a, %252A or any other host escape is malformed, as is a file: origin or ^0 site with a host. A ^0 site is checked for shape, not registrability; it covers same-scheme extra origins at or below its host regardless of port. An opaque site's precursor does not decide protection.".to_string(),
        "Host list GETs /json/version and /json/list on 127.0.0.1:9222-9229. Host open, when nothing is found, launches a browser on the first free port from 9222 to 9229, or lets Chrome pick one when all are busy; a probe-derived session is reused while that browser answers, and every tab is shown except those on protected origins. Other commands exit 1 instead of launching.".to_string(),
        "--runtime <name> is appended to the query of the URL that is opened. It is not interpreted.".to_string(),
        "The host build launches a browser when no debugger is already connected, and the wasm build only opens a tab.".to_string(),
        String::new(),
        "Core:".to_string(),
        row("open [url]", "open the browser"),
        row("close", "close the selected tab"),
        row("goto <url>", "navigate to a url"),
        row("navigate <url>", "navigate to a url"),
        row("type <text>", "type text into editable element"),
        row("click <target> [button]", "perform click on a web page"),
        row("fill <target> <text>", "fill text into editable element"),
        row("snapshot [target]", "capture page snapshot to obtain element ref"),
        row("eval <func> [target]", "evaluate javascript expression on page or element"),
        row("dialog-accept [prompt]", "accept a dialog"),
        row("dialog-dismiss", "dismiss a dialog"),
        row("dialog-hold", "hold a foreground guarded dialog session"),
        row("resize <w> <h>", "resize the browser window"),
        String::new(),
        "Keyboard:".to_string(),
        row("press <key>", "press a key on the keyboard, `a`, `arrowleft`"),
        row("keydown <key>", "press a key down on the keyboard"),
        row("keyup <key>", "press a key up on the keyboard"),
        String::new(),
        "Mouse:".to_string(),
        row("mousemove <x> <y>", "move mouse to a given position"),
        row("mousedown [button]", "press mouse down"),
        row("mouseup [button]", "press mouse up"),
        row("mousewheel <dx> <dy>", "scroll mouse wheel"),
        String::new(),
        "Pointer and form:".to_string(),
        row("hover <ref>", "hover over an element"),
        row("dblclick <ref> [button]", "double-click an element"),
        row("select <ref> <val>", "select a value in a <select> element"),
        row("check <ref>", "check a checkbox"),
        row("uncheck <ref>", "uncheck a checkbox"),
        row("upload <ref> <file...>", "upload files to a file input"),
        row("drag <startRef> <endRef>", "drag one element to another"),
        row("drop <target>", "drop files or data onto an element"),
        String::new(),
        "Navigation:".to_string(),
        row("go-back", "navigate to the previous page in history"),
        row("go-forward", "navigate to the next page in history"),
        row("reload", "reload the current page"),
        String::new(),
        "Save as:".to_string(),
        row("screenshot [target]", "screenshot of the current page or element"),
        row("pdf", "save the current page as a PDF"),
        String::new(),
        "Tabs:".to_string(),
        row("tab-list", "list all tabs"),
        row("tab-new [url]", "create a new tab"),
        row("tab-close [index]", "close a browser tab"),
        row("tab-select <index>", "select a browser tab"),
        String::new(),
        "Storage:".to_string(),
        row("state-load <filename>", "loads browser storage (authentication) state from a file"),
        row("state-save [filename]", "saves the current storage (authentication) state to a file"),
        row("cookie-list", "list all cookies (optionally filtered by domain/path)"),
        row("cookie-get <name>", "get a specific cookie by name"),
        row("cookie-set <name> <value>", "set a cookie with optional flags"),
        row("cookie-delete <name>", "delete a specific cookie"),
        row("cookie-clear", "clear all cookies"),
        row("localstorage-list", "list all localstorage key-value pairs"),
        row("localstorage-get <key>", "get a localstorage item by key"),
        "  localstorage-set <key> <value> set a localstorage item".to_string(),
        row("localstorage-delete <key>", "delete a localstorage item"),
        row("localstorage-clear", "clear all localstorage"),
        row("sessionstorage-list", "list all sessionstorage key-value pairs"),
        row("sessionstorage-get <key>", "get a sessionstorage item by key"),
        "  sessionstorage-set <key> <value> set a sessionstorage item".to_string(),
        row("sessionstorage-delete <key>", "delete a sessionstorage item"),
        row("sessionstorage-clear", "clear all sessionstorage"),
        String::new(),
        "Console and network:".to_string(),
        row("console [min-level]", "list console messages"),
        row("requests", "list network requests"),
        row("request <index>", "show one network request"),
        row("request-headers <index>", "print request headers"),
        row("request-body <index>", "print the request body"),
        row("response-headers <index>", "print response headers"),
        row("response-body <index>", "print the response body"),
        row("route <pattern>", "mock network requests matching a url pattern"),
        row("route-list", "list all active network routes"),
        row("unroute [pattern]", "remove routes matching a pattern (or all routes)"),
        row("network-state-set <state>", "set the browser network state to online or offline"),
        String::new(),
        "DevTools:".to_string(),
        row("generate-locator <target>", "generate a playwright locator for the given element"),
        row("highlight [target]", "show (or with --hide, remove) a highlight overlay for an element; `--hide` without a target hides all page highlights."),
        String::new(),
        "Recording:".to_string(),
        row("recording-start", "start recording user actions"),
        row("recording-stop", "stop recording user actions and print them as playwright code"),
        String::new(),
        "Eval attachments (SLICC):".to_string(),
        row("eval-attach <file>", "hold guarded eval on matching documents"),
        row("eval-detach [id]", "stop this session's eval attachment holder"),
        String::new(),
        "HAR recording (SLICC):".to_string(),
        row("har-start <file>", "hold a guarded HAR 1.2 recording"),
        row("har-stop", "stop this session's HAR holder"),
        row("record [url]", "alias of har-start; open a new tab, save under the user config dir"),
        row("stop-recording [id]", "alias of har-stop"),
        String::new(),
        "Browsers:".to_string(),
        row(
            "list",
            "list connected browsers, debug ports, and launchables",
        ),
        row(
            "discover [--once <url>]",
            "watch navigations and report agent-facing web standards",
        ),
        String::new(),
        String::new(),
        "Job-scoped signed leases (SLICC; no browser discovery):".to_string(),
        crate::lease::HELP.trim_end().to_string(),
        String::new(),
        "SLICC-only:".to_string(),
        row("frames", "list frame IDs for the current page"),
        row("eval-file <path>", "evaluate javascript from a local file on page"),
        row("fetch <url>", "fetch a url in the tab and list its link headers"),
        row("teleport", "capture a tab to stdout, or load one from stdin into a tab"),
        String::new(),
        "Install:".to_string(),
        row("upgrade [--check]", "replace this binary with the latest release (alias: update)"),
        String::new(),
        "Not implemented yet:".to_string(),
    ];
    let pending: Vec<&str> = spec::all()
        .iter()
        .filter(|spec| !spec.implemented)
        .map(|spec| spec.name)
        .collect();
    lines.push(format!("  {}", pending.join(", ")));
    lines.push(String::new());
    lines.push("Options:".to_string());
    lines.push(row(
        "--cdp <url>",
        "a port or host[:port] (localhost, default 9222), a ws:// URL with a path, or an http URL (or path-less ws://) used for /json/version; loopback names try ::1 and 127.0.0.1",
    ));
    lines.push(row(
        "-s, --session <name>",
        "session name for per-agent tab isolation (env: PLAYWRIGHT_CLI_SESSION)",
    ));
    lines.push(row(
        "--runtime <name>",
        "query parameter on the URL that is opened",
    ));
    lines.push(row(
        "--config <path>",
        "configuration file, defaults to .playwright/cli.config.json (env: PLAYWRIGHT_MCP_CONFIG); only redactUrlParams is read, and PLAYWRIGHT_MCP_REDACT_URL_PARAMS=code,state overrides it",
    ));
    lines.push(row(
        "--intent <text>",
        "what the command is for, sent with SLICC's Slicc.action and written into recordings and HAR comments (env: SLICC_INTENT)",
    ));
    lines.push(row("-h, --help", "show help"));
    lines.push(row("-V, --version", "print the version"));
    lines.join("\n")
}

fn row(name: &str, text: &str) -> String {
    format!("  {name:<28}{text}")
}

pub fn command_help(spec: &Spec) -> String {
    if let Some(page) = implemented_page(spec.name) {
        return page;
    }
    let usage = usage_line(spec);
    let body = if !spec.implemented {
        "Not implemented yet."
    } else {
        ""
    };
    format!("playwright-cli {usage}\n\n{body}\n")
}

fn implemented_page(name: &str) -> Option<String> {
    let page = match name {
        "upgrade" | "update" => cdp_client::upgrade::usage(&crate::upgrade::TOOL, name),
        "generate-locator" => page(
            "generate-locator <target>",
            &["Generate a Playwright locator for the given element"],
            &[("<target>", "exact target element reference from the page snapshot, or a unique element selector")],
            &[],
        ),
        "highlight" => page(
            "highlight [target]",
            &["Show (or with --hide, remove) a highlight overlay for an element; `--hide` without a target hides all page highlights."],
            &[("[target]", "exact target element reference from the page snapshot, or a unique element selector")],
            &[
                ("--hide", "hide a previously added highlight for this element, or all page highlights when no element is given"),
                ("--style", "additional inline css applied to the highlight overlay, e.g. \"outline: 2px dashed red\""),
            ],
        ),
        "network-state-set" => page(
            "network-state-set <state>",
            &[
                "Set the browser network state to online or offline",
                "The state is saved with the session. Offline applies to each tab while a later command is attached to it. During goto from a sealed error page or a blank, srcdoc or empty document sealed by a failed origin read, offline is applied only after the ordinary destination loads, even if saved routes are already armed.",
            ],
            &[("<state>", "set to \"offline\" to simulate offline mode, \"online\" to restore network connectivity")],
            &[],
        ),
        "eval-file" => page(
            "eval-file <path>",
            &[
                "Evaluate JavaScript from a local file on page",
                "Reads only the file you name and evaluates it like eval: a function expression is called, and top-level await and return work.",
            ],
            &[("<path>", "file with the JavaScript to evaluate")],
            &[
                ("--tab <targetId>", "tab to run in"),
                ("--frame <frameId>", "frame to run in; isolated unless --attachment selects its installed realm"),
                ("--attachment <id>", "call this session’s live attachment; requires --frame and --loader"),
                ("--loader <loaderId>", "document loader from document-ready; stale documents are refused"),
                ("--output <path>", "save the result to a file (alias: --filename)"),
            ],
        ),
        "fetch" => page(
            "fetch <url>",
            &[
                "Fetch a URL in the tab and list its Link headers",
                "Runs fetch() in the tab with its cookies and origin and prints JSON with the status, the Link header entries and any SLICC upskill link. The body is not read. Redirects are manual: every hop must pass the guard, and missing or ambiguous redirect metadata is refused.",
                "Seven's origins and the vault are refused, and a redirect to them fails the request.",
            ],
            &[("<url>", "http(s) URL, absolute or relative to the tab")],
            &[
                ("--tab <targetId>", "tab to run in"),
                ("--method <method>", "request method, defaults to GET"),
            ],
        ),
        "recording-start" => page(
            &format!("{name} "),
            &[
                "Start recording user actions",
                "A foreground holder: it records until stdin closes or recording-stop runs in another terminal.",
                "Stdout is JSON events: ready, paused, resumed, and stopped with the recorded actions.",
                "Only verified ordinary main-frame documents are recorded. Capture pauses on unverified documents and stops when the tab turns protected.",
            ],
            &[],
            &[("--tab <targetId>", "tab to record")],
        ),
        "recording-stop" => page(
            &format!("{name} "),
            &[
                "Stop recording user actions and print them as Playwright code",
                "Stops the recording-start holder of this session and prints the actions it recorded.",
            ],
            &[],
            &[],
        ),
        "eval-attach" => page(
            "eval-attach <file> (--tab <id> | --host <pattern> | --match <url-glob>...) [--world main|isolated] [--early] [--frames <origin|same-origin>]...",
            &["Hold an eval script on matching documents (SLICC extension)", "Runs a JavaScript body with lexical send(payload) through ordinary guarded Runtime.evaluate. Repeatable --frames opts into child origins in chains of at most 64 placements including the top. A document placed on a protected web origin stays withheld; traversal may continue to a separately verified ordinary HTTP(S) descendant. An extension, failed document or failed placement check is not a bridge to a descendant. With --tab and at least one explicit --frames origin, a protected top document is refused once with reason guard and eval-attach never installs in it, evaluates in it or reads its DOM or URL; an iframe target listed with that tab as its parentId, or without a parentId with the tab id as its parentFrameId, installs only when its origin exactly equals an explicit --frames origin and the guard rates it ordinary, and its descendants follow the rules above. Under a protected top document same-origin never matches, ancestors[0] carries only the listed parentFrameId as frameId, with origin and every other field null, and allow and srcOrigin stay null at every depth because no DOM is read there. On an ordinary page with a known protected frame, the page lock refuses document content commands and withholds catalog content events, including DOM.documentUpdated and Runtime context notifications from ordinary frames. The lock forwards the catalog subscriptions, flat Target.setAutoAttach and stock emulation writes; a subscription does not unlock the page. Traversal does not grant content access. Cross-origin children are unavailable on WASI and guarded routes.", "--early: finish the synchronous body before the first inline head script, using a guarded instrumentation pause. Existing/missed documents and pages with no first script within one second are refused as late; no late fallback. ready reports the requested mode; document-ready early:true confirms top-frame installation. Children always install late and report early:false. Isolated worlds are created and verified while the page script is paused; async callbacks are not awaited.", "Foreground holder; keep stdin open. EOF or eval-detach stops future installs and relaying; running scripts remain until document unload.", "NDJSON events: ready, document-ready, refused, message, stopped. Document events carry frameId; children add origin and parentFrameId. Child readiness/messages include ancestors, allow, srcOrigin, permissionsPolicy and toolsAllowed; null means unknown. Payloads are untrusted page data. Refusals omit URLs. Call the installed realm with eval or eval-file --attachment <id> --frame <id> --loader <id>.", "One attachment per CLI session; use -s to hold independent leases."],
            &[("<file>", "UTF-8 JavaScript body; send(payload) accepts JSON-serializable data")],
            &[("--tab <id>", "one explicit target"), ("--host <pattern>", "exact host or *.example.com (includes apex)"), ("--match <url-glob>", "repeatable scheme://host/path; * matches any path characters"), ("--frames <origin|same-origin>", "repeatable HTTP(S) origin without path, credentials or wildcards; same-origin uses the top origin and never matches under a protected top document"), ("--world <main|isolated>", "main by default; isolated hides the queue from page scripts"), ("--early", "verified pre-script installation; missed or unverified documents are refused")],
        ),
        "eval-detach" => page(
            "eval-detach [attachmentId]",
            &["Stop this session's eval attachment holder", "An optional attachmentId must match. Waits for the holder and prints its stopped NDJSON event."],
            &[], &[],
        ),
        "har-start" | "record" => page(
            if name == "record" { "record [url] [--filter=<pattern>]..." } else { "har-start <file>" },
            &[
                "Record ordinary network traffic as HAR 1.2 (SLICC extension)",
                "A foreground holder: stdin EOF or har-stop ends recording. JSON ready, paused, resumed, checkpoint and stopped events include recordingId and path.",
                "Writes atomically on main-frame navigation and stop. Capture pauses on protected or unknown documents and resumes on ordinary documents.",
                "If a periodic page check fails or reads any events, the holder processes the events it has already received before applying the result. The holder retries if it handles a main-frame navigation in that pass or if another page check in the pass disagrees with the periodic result: one succeeds and the other fails, or both succeed but their frame IDs or loader IDs differ. Traffic that verifies the same frame and loader does not trigger a retry. After four consecutive stale rounds the holder writes the archive without emitting a checkpoint event and pauses recording; a later fresh, successful check can resume it.",
                "A recording has no request cap and no lifetime receive limit by default. Its browser connection accepts at most 12 MiB per message, with or without --receive-limit-mib. --receive-limit-mib <n> sets a lifetime receive limit: the recording ends before it accepts a frame that would exceed n MiB in total or floor(150,000 × n / 128) messages (1,171 at 1 and 300,000 at 256), so a recording exactly at a total is still alive. The limit is shared by the recording's WebSocket connections, including a reconnect, and counts their framed input, not HTTP discovery, upgrade headers or TLS. n is a whole number of MiB in ASCII digits with no leading zero, from 1 to 1048576 (1 TiB); any other value is refused before the recording starts: har-start: --receive-limit-mib must be a whole number of MiB from 1 to 1048576. The option may be given at most once; a second one is refused before the recording starts: har-start: --receive-limit-mib may be given at most once. Memory grows with what is recorded. In a fake-protocol run with 1 KiB payloads, peak holder RSS was about 2.6 times the 128 MiB receive budget. In a run mixing 64-byte and 4 MiB payloads, it was about 3.1 times the bytes forwarded to the holder. These measurements are not an upper bound. For long recordings, set --receive-limit-mib or stop the recording periodically. The limits are charged on received frames: the byte total counts frame headers and payloads, including continuation and control frames, so one of those can be the trigger. Frames are checked from their header; bytes already held by the upgrade or TLS layer may never be checked. Exceeding a limit closes the connection at once and opens no new one. Before ready, a breach at a setup step (target listing, the new tab of record, attach, the setup frame tree read) exits 1 with the receive-limit error as the error, no guard notice appended (earlier verbose output stays), and writes no ready event, archive or completion file; a breach read during the holder's explicit cleanup of another failure before the ready line, before it returns, replaces that failure's error and files it left stay. After ready and before publication, including private-session retirement, it ends with reason receive-limit and one warning that names the limit reached and its value, such as (256 MiB); the final checkpoint saves what was recorded and the stopped event and completion file carry that entry count, unless that save fails (error reported, count of the last saved checkpoint; if capture and save both fail the capture error is the one reported) or the completion file cannot be written (it is stored before the stopped event is written, so each can fail without the other). Catch-up and teardown share one five-second deadline from the holder’s decision to end, or from a receive-limit breach if earlier. `har-stop` waits up to 10 seconds for the acknowledgement. The holder looks at the stop request between setup steps and, after `ready`, once per loop iteration after the pass that handles incoming events; a browser call or setup step in progress is not interrupted, each call has its own timeout of up to 30 seconds and more than one can run before the holder looks at the request, so `har-stop` may report that the holder did not answer while the holder still ends and publishes. The five-second deadline starts when the holder decides to end. A call that observes target destruction before that decision keeps its own timeout. A body withheld by the deadline leaves a metadata-only entry marked _embed: withheld. The holder maps the observed ending and checks for destruction of the recording target during catch-up, closes the connection, applies the receive-limit reason, then writes the final checkpoint and publishes. Only an expired deadline adds teardown: forced to the stopped event and completion file. Nothing reads from the browser after publication. A page can therefore end a recording with one message above 12 MiB, or by flooding the connection when --receive-limit-mib is set. The upgrade response head is limited to 64 KiB, and the wss TLS handshake and the head must arrive within 10 seconds of the TCP connection, with every socket read timeout clamped to the time left; a body, an extension or a duplicate Content-Length is refused.",
                "A stop observed before `ready` publishes `stopped` without `ready` and with `checkpointWritten:false`; stdin EOF before `ready` is acted on right after `ready` as before. For `har-start`, `stopped` names the resolved tab, the requested `--tab` if resolution has not finished, or `null` if neither is known. For `record`, it names the created tab if known, otherwise `null`.",
                "What a recording contains and how to filter (current behaviour): entries contain request and response URLs and headers. Cookie, Set-Cookie, Authorization and Proxy-Authorization are stripped unless --include-credentials is set.",
                "Protected and unknown requests and redirect hops are excluded; protected redirect carriers are redacted. Bodies are omitted by default. On a platform where private output cannot be verified, such as Windows, --content embed records metadata only. One warning then goes to the stderr of the invoking process before ready. That ready event on stdout then carries \"embed\":\"withheld\".",
                "Dedicated workers of the recorded page are captured through the guard when the CDP route allows Target.setAutoAttach; service and shared workers are out of scope. Extension routes that refuse auto-attach keep page recording and print one notice.",
                "record opens a new tab (about:blank by default) and writes <user-config>/slicc/playwright-cli/recordings/<recordingId>/recording.har beside saved sessions.",
                "Match the whole request URL or a bare origin (no path, query or fragment; host case and default ports are normalized). Each redirect hop is tested separately. At least one include must match if given; any exclude wins. Use \\! for a literal leading bang. At most 64 URL patterns are allowed, each at most 1,024 bytes including a leading !. Empty or invalid globs and patterns containing ;, => or function are refused. A literal semicolon cannot be expressed.",
                "Examples: --filter '!**/analytics/**' --filter 'https://api.example.test/**'; --filter '!https://tracker.example'; --filter-header x-api-key.",
            ],
            &[("<file>", "HAR output file (har-start)"), ("[url]", "ordinary http(s) URL to open in a new tab (record)")],
            &[("--tab <targetId>", "existing tab to capture (har-start)"), ("--filter <pattern>", "repeatable URL include, or !pattern to exclude"), ("--url-filter <glob>", "alias for an include pattern (har-start only)"), ("--filter-header <name>", "remove this HTTP token from request and response header lists, case-insensitively; at most 64 names of 256 bytes each"), ("--content <omit|embed>", "omit bodies (default), or embed only on verified ordinary documents"), ("--mode <full|minimal>", "full timing metadata (default), or replay-oriented minimal metadata"), ("--include-credentials", "include ordinary credential headers; protected traffic remains excluded"), ("--receive-limit-mib <n>", "ends the recording before it accepts a frame that would exceed n MiB in total or floor(150,000 × n / 128) messages, n from 1 to 1048576, at most once; without the option there is no lifetime limit")],
        ),
        "har-stop" | "stop-recording" => page(
            if name == "stop-recording" { "stop-recording [recordingId]" } else { "har-stop" },
            &["Stop this session's HAR foreground holder", "Signals the holder, waits for its atomic final write, and prints JSON with recordingId and path. An optional recordingId must match this session."],
            &[],
            &[],
        ),
        "open" => page(
            "open [url]",
            &[
                "Open the browser",
                "The host build launches a browser when no debugger is already connected, and the wasm build only opens a tab.",
                "Chromium uses --remote-debugging-port=0 and DevToolsActivePort in the shared seven-profiles directory.",
                "Chromium also gets --allow-pre-commit-input, so a page takes input before its first paint. In a headed browser the person's own input before a page's first paint is no longer dropped either.",
            ],
            &[("[url]", "the url to navigate to")],
            &[
                ("--browser", "host browser to launch. chrome-family names, plus chrome, chromium, and msedge. firefox and webkit are not launchable. an electron app name launches that app."),
                                ("--device", "emulate a specific device, for example \"iphone 15\"."),
                ("--headed", "run browser in headed mode"),
                ("--idle-timeout", "shut the session down after this many milliseconds without a command. defaults to one hour for headless browsers, never for headed ones. pass 0 to disable."),
                ("--mobile", "emulate a generic mobile device (pixel 10 for chromium, iphone 17 for webkit). mobile pages are usually lighter, which saves tokens."),
                ("--persistent", "use persistent browser profile"),
                ("--profile", "filesystem path that replaces the shared profile directory. it is not a profile name."),
            ],
        ),
        "close" => page("close ", &["Close the selected tab", IMPLICIT_CLOSE], &[], &[("--tab <targetId>", "close the named tab instead of the saved current tab")]),
        "goto" => page(
            "goto <url>",
            &["Navigate to a URL"],
            &[("<url>", "the url to navigate to")],
            &[],
        ),
        "navigate" => page(
            "navigate <url>",
            &["Navigate to a URL"],
            &[("<url>", "the url to navigate to")],
            &[],
        ),
        "type" => page(
            "type <text>",
            &["Type text into editable element"],
            &[("<text>", "text to type into the element")],
            &[("--submit", "whether to submit entered text (press enter after)")],
        ),
        "click" => page(
            "click <target> [button]",
            &["Perform click on a web page"],
            &[
                (
                    "<target>",
                    "exact target element reference from the page snapshot, or a unique element selector",
                ),
                ("[button]", "button to click, defaults to left"),
            ],
            &[("--modifiers", "modifier key to press (repeatable)")],
        ),
        "fill" => page(
            "fill <target> <text>",
            &["Fill text into editable element"],
            &[
                (
                    "<target>",
                    "exact target element reference from the page snapshot, or a unique element selector",
                ),
                ("<text>", "text to fill into the element"),
            ],
            &[("--submit", "whether to submit entered text (press enter after)")],
        ),
        "press" => page(
            "press <key>",
            &["Press a key on the keyboard, `a`, `ArrowLeft`"],
            &[(
                "<key>",
                "name of the key to press or a character to generate, such as `arrowleft` or `a`",
            )],
            &[],
        ),
        "snapshot" => page(
            "snapshot [target]",
            &["Capture page snapshot to obtain element ref"],
            &[("[target]", "element reference from the previous page snapshot, or a unique element selector for the root element to capture a partial snapshot instead of the whole page")],
            &[
                (
                    "--filename",
                    "save snapshot to markdown file instead of returning it in the response.",
                ),
                ("--depth", "limit snapshot depth, unlimited by default."),
                ("--boxes", "include each element's bounding box as [box=x,y,width,height] in the snapshot. coordinates are viewport-relative, in css pixels (element.getboundingclientrect)."),
            ],
        ),
        "eval" => page(
            "eval <func> [target]",
            &["Evaluate JavaScript expression on page or element"],
            &[
                (
                    "<func>",
                    "() => { /* code */ } or (element) => { /* code */ } when element is provided",
                ),
                ("[target]", "exact target element reference from the page snapshot, or a unique element selector"),
            ],
            &[
                ("--attachment <id>", "call the installed realm; see eval-file --help for document selectors"),
                ("--loader <loaderId>", "document loader from document-ready"),
                (
                    "--filename",
                    "save evaluation result to a file instead of returning it in the response.",
                ),
            ],
        ),
        "screenshot" => page(
            "screenshot [target]",
            &["screenshot of the current page or element"],
            &[(
                "[target]",
                "exact target element reference from the page snapshot, or a unique element selector",
            )],
            &[
                (
                    "--filename",
                    "file name to save the screenshot to. defaults to `page-{timestamp}.{png|jpeg|webp}` if not specified.",
                ),
                ("--type", "image format. if unset, inferred from the filename extension, otherwise png. (one of: png, jpeg, webp)"),
                (
                    "--full-page",
                    "when true, takes a screenshot of the full scrollable page, instead of the currently visible viewport.",
                ),
                ("--hires", "when true, captures a high-resolution screenshot using device pixels (accounts for the device pixel ratio), instead of css pixels."),
            ],
        ),
        "tab-list" => "playwright-cli tab-list \n\nList all tabs\n\n".to_string(),
        "tab-new" => page(
            "tab-new [url]",
            &["Create a new tab"],
            &[(
                "[url]",
                "the url to navigate to in the new tab. if omitted, the new tab will be blank.",
            )],
            &[],
        ),
        "tab-select" => page(
            "tab-select <index>",
            &["Select a browser tab", "Only the saved current tab changes. The browser keeps its foreground tab."],
            &[("<index>", "tab index")],
            &[
                ("--foreground", "also bring the tab to the front"),
                ("--fg", "same as --foreground"),
            ],
        ),
        "tab-close" => page(
            "tab-close [index]",
            &["Close a browser tab", IMPLICIT_CLOSE],
            &[("[index]", "tab index. if omitted, use --tab or the saved current tab.")],
            &[("--tab <targetId>", "close the named tab instead of using an index")],
        ),
        "console" => page(
            "console [min-level]",
            &[
                "List console messages",
                "",
                "Levels: error, warning, info, debug. Defaults to info. Each level includes more severe levels.",
            ],
            &[("[min-level]", "minimum level to show")],
            &[
                ("--clear", "drop the stored console list for the tab"),
                ("--tab <targetId>", "tab to read"),
            ],
        ),
        "requests" => page(
            "requests",
            &["List network requests captured for the tab. Each line is numbered for request."],
            &[],
            &[
                ("--static", "include successful static resources"),
                ("--filter <text>", "substring of the request URL"),
                ("--clear", "drop the stored network list for the tab"),
                ("--tab <targetId>", "tab to read"),
            ],
        ),
        "request" => page(
            "request <index>",
            &["Show one network request by its number from requests."],
            &[("<index>", "1-based request number from requests")],
            &[
                ("--filename <path>", "write the text to a file"),
                ("--tab <targetId>", "tab to read"),
            ],
        ),
        "request-headers" => page(
            "request-headers <index>",
            &["Print request headers for one network request."],
            &[("<index>", "1-based request number from requests")],
            &[
                ("--filename <path>", "write the text to a file"),
                ("--tab <targetId>", "tab to read"),
            ],
        ),
        "request-body" => page(
            "request-body <index>",
            &["Print the request body for one network request."],
            &[("<index>", "1-based request number from requests")],
            &[
                ("--filename <path>", "write the text to a file"),
                ("--tab <targetId>", "tab to read"),
            ],
        ),
        "response-headers" => page(
            "response-headers <index>",
            &["Print response headers for one network request."],
            &[("<index>", "1-based request number from requests")],
            &[
                ("--filename <path>", "write the text to a file"),
                ("--tab <targetId>", "tab to read"),
            ],
        ),
        "response-body" => page(
            "response-body <index>",
            &[
                "Print the response body for one network request.",
                "Response bodies are not kept in the saved session, so this reports that the body was not saved.",
            ],
            &[("<index>", "1-based request number from requests")],
            &[
                ("--filename <path>", "write the text to a file"),
                ("--tab <targetId>", "tab to read"),
            ],
        ),
        "go-back" => page(
            "go-back",
            &["Navigate to the previous page in history"],
            &[],
            &[],
        ),
        "go-forward" => page(
            "go-forward",
            &["Navigate to the next page in history"],
            &[],
            &[],
        ),
        "reload" => page(
            "reload",
            &["Reload the current page"],
            &[],
            &[],
        ),
        "hover" => page(
            "hover <ref>",
            &["Hover over an element on the page"],
            &[
                ("<ref>", "exact target element reference from the page snapshot"),
            ],
            &[],
        ),
        "dblclick" => page(
            "dblclick <ref> [button]",
            &["Double-click an element on the page"],
            &[
                ("<ref>", "exact target element reference from the page snapshot"),
                ("[button]", "button to click, defaults to left"),
            ],
            &[("--modifiers", "modifier key to press (repeatable)")],
        ),
        "select" => page(
            "select <ref> <val>",
            &["Select a value in a <select> element"],
            &[
                ("<ref>", "exact target element reference from the page snapshot"),
                ("<val>", "value to select"),
            ],
            &[],
        ),
        "check" => page(
            "check <ref>",
            &["Check a checkbox element"],
            &[
                ("<ref>", "exact target element reference from the page snapshot"),
            ],
            &[],
        ),
        "uncheck" => page(
            "uncheck <ref>",
            &["Uncheck a checkbox element"],
            &[
                ("<ref>", "exact target element reference from the page snapshot"),
            ],
            &[],
        ),
        "upload" => page(
            "upload <ref> <file...>",
            &["Upload one or more files to a file input element"],
            &[
                ("<ref>", "exact target element reference from the page snapshot pointing to a file input"),
                ("<file...>", "one or more file paths to upload"),
            ],
            &[],
        ),
        "drag" => page(
            "drag <startRef> <endRef>",
            &["Drag one element to another"],
            &[
                ("<startRef>", "element reference for the drag source"),
                ("<endRef>", "element reference for the drop target"),
            ],
            &[],
        ),
        "resize" => page(
            "resize <w> <h>",
            &[
                "Resize the browser window",
                "",
                "Sets the window bounds so the viewport becomes <w> by <h> CSS pixels and stays that size after the command exits.",
                "Width and height are whole numbers from 1 to 16384, and the window, with the browser's frame, stays within 16384 by 16384.",
                "Other tabs in the window, seven's included, do not stop it; they get the new layout size and resize events too.",
                "A background tab keeps its old viewport until it is in front, so resize brings it to the front, waits for the new size, and switches back to the tab that was in front.",
                "Refused when the tab itself is protected or holds a protected, unverified or unplaceable frame.",
            ],
            &[("<w>", "width of the browser window"), ("<h>", "height of the browser window")],
            &[],
        ),
        "keydown" | "keyup" => page(
            &format!("{name} <key>"),
            &[
                if name == "keydown" { "Press a key down on the keyboard" } else { "Press a key up on the keyboard" },
                "",
                "Held keys and modifiers are kept per tab in the saved session. Delivered into the focused ordinary frame when focus is inside one. Refused while the tab holds a protected frame, because key input cannot be attributed to one frame, and while focus is inside an unverified frame or a closed shadow root.",
            ],
            &[("<key>", "name of the key to press or a character to generate, such as `arrowleft` or `a`")],
            &[],
        ),
        "mousemove" => page(
            "mousemove <x> <y>",
            &["Move mouse to a given position", "", "The pointer position and held buttons are kept per tab in the saved session. Delivered into the ordinary frame under the point. Refused while the tab holds a protected frame, wherever the point is, and over an unverified frame."],
            &[("<x>", "x coordinate"), ("<y>", "y coordinate")],
            &[],
        ),
        "mousedown" | "mouseup" => page(
            &format!("{name} [button]"),
            &[
                if name == "mousedown" { "Press mouse down" } else { "Press mouse up" },
                "",
                "Uses the position from the last mousemove on this tab. Delivered into the ordinary frame under the point. Refused while the tab holds a protected frame, wherever the point is, and over an unverified frame.",
            ],
            &[("[button]", "button to press, defaults to left")],
            &[],
        ),
        "mousewheel" => page(
            "mousewheel <dx> <dy>",
            &["Scroll mouse wheel", "", "Scrolls at the position from the last mousemove on this tab. Delivered into the ordinary frame under the point. Refused while the tab holds a protected frame, wherever the point is, and over an unverified frame. A background tab is scrolled in place with an untrusted wheel event, because Chrome never answers trusted wheel events there."],
            &[("<dx>", "x delta"), ("<dy>", "y delta")],
            &[],
        ),
        "drop" => page(
            "drop <target>",
            &["Drop files or data onto an element", "", "Only the regular files named by --path are read, up to 25 MiB in total."],
            &[("<target>", "exact target element reference from the page snapshot, or a unique element selector")],
            &[
                ("--path", "absolute path to a file to drop onto the element (repeatable)"),
                ("--data", "data to drop in \"mime/type=value\" format, e.g. --data \"text/plain=hello\" (repeatable)"),
            ],
        ),
        "frames" => page(
            "frames",
            &[
                "List frame IDs for the current page",
                "",
                "Frame IDs are for use with --frame on snapshot and eval, not --tab.",
                "Seven and vault iframe targets are withheld, including filesystem:, blob: and view-source: wrappers of those web origins. Protected pages and extension frames retain their redacted listings.",
                "A bare-origin placeholder needs a renderer node or a verified frame ID and parent for this lifetime. Otherwise its line is omitted. This command privately reads reachable ordinary remote frame trees, attaching if needed (up to 10 seconds per step). An ordinary child stays listed under an omitted parent when its renderer confirms the listed parent frame ID and the withheld parent's placement is unambiguous. With matching Chrome frame/target IDs, --frame selects the ordinary remote HTTP(S) child on its own session. Unplaced descendants are omitted, not moved to the page root. Selection does not lift the page content lock.",
                "A timed-out private listing attach holds the iframe and locks its ordinary page on this connection while the iframe remains. A frame or relevant inventory change during listing can refuse the listing.",
                "Discovery delivers a queued public detach before destroy. Queue overflow fails even an inventory in progress; reconnect and rediscover.",
            ],
            &[],
            &[],
        ),
        "dialog-accept" => page(
            "dialog-accept [prompt]",
            &[
                "Accept a dialog",
                "",
                "Arm before triggering a dialog; waits up to 5 seconds for a verified ordinary main-frame dialog.",
                "To answer a dialog after it opens, run dialog-hold before it opens, then answer through it.",
            ],
            &[("[prompt]", "the text of the prompt in case of a prompt dialog.")],
            &[("--tab <targetId>", "tab with the dialog")],
        ),
        "dialog-hold" => page(
            "dialog-hold --tab <targetId>",
            &[
                "Hold a foreground guarded dialog session",
                "",
                "Emits newline JSON ready, dialog-opened, handled, refused and stopped events.",
                "Keep stdin open; EOF ends the holder. No daemon or mailbox relay.",
                "Requests are JSON lines with unsigned id and dialogId, command dialog-accept",
                "or dialog-dismiss, and optional promptText for acceptance.",
                "Replies echo id. No open observed dialog gives a no-dialog event.",
                "When the browser leaves \"leave this page?\" to the person, the reply is",
                "dialog-refused with reason person-answers and a message. The dialog stays open:",
                "dialog-closed comes once it closes or the page navigates.",
                "Dialogs opened before holder attachment are still unanswerable.",
                "ready loaderId may be null (source unavailable); document-ready supplies a",
                "loaderId only after a verified main-frame frameNavigated event.",
                "Dialog answers require verified ordinary ownership independently of loaderId.",
            ],
            &[],
            &[("--tab <targetId>", "ordinary tab to observe")],
        ),
        "dialog-dismiss" => page(
            "dialog-dismiss",
            &[
                "Dismiss a dialog",
                "",
                "Arm before triggering a dialog; waits up to 5 seconds for a verified ordinary main-frame dialog.",
                "To answer a dialog after it opens, run dialog-hold before it opens, then answer through it.",
            ],
            &[],
            &[("--tab <targetId>", "tab with the dialog")],
        ),
        "pdf" => page(
            "pdf",
            &["Save the current page as a PDF"],
            &[],
            &[
                ("--filename", "file name to save the PDF to. defaults to page-{timestamp}.pdf."),
            ],
        ),
        "route" => page(
            "route <pattern>",
            &[
                "Mock network requests matching a URL pattern",
                "",
                "Routes are saved with the session and apply while a later command is attached to a tab. On goto from a confirmed sealed error page to an ordinary HTTP(S) destination, routes are armed after the destination loads. If only a failed origin read seals a blank, srcdoc or empty document, routes can be armed before goto navigates. Matching ordinary requests paused while the source is sealed, including the destination document request, continue without calling a route. A pause tied to a request ID recorded on the sealed source still bypasses routes after commit. Fresh matching requests from the committed ordinary destination can use the route. Requests to seven's origins and the vault are never routed. Cookies are added from the browser's cookie jar after a route runs, so --remove-header cannot drop them.",
            ],
            &[("<pattern>", "url pattern to match (e.g., \"**/api/users\")")],
            &[
                ("--status", "http status code (default: 200)"),
                ("--body", "response body (text or json string)"),
                ("--content-type", "content-type header"),
                ("--header", "header to add in \"name: value\" format (repeatable)"),
                ("--remove-header", "comma-separated header names to remove"),
                ("--fulfill-file", "file whose bytes are the response body (slicc extension)"),
            ],
        ),
        "route-list" => "playwright-cli route-list \n\nList all active network routes\n\n".to_string(),
        "cookie-list" => page(
            "cookie-list ",
            &["List all cookies (optionally filtered by domain/path)"],
            &[],
            &[
                ("--domain", "filter cookies by domain"),
                ("--path", "filter cookies by path"),
            ],
        ),
        "cookie-get" => page(
            "cookie-get <name>",
            &["Get a specific cookie by name"],
            &[("<name>", "cookie name")],
            &[],
        ),
        "cookie-set" => page(
            "cookie-set <name> <value>",
            &["Set a cookie with optional flags"],
            &[("<name>", "cookie name"), ("<value>", "cookie value")],
            &[
                ("--domain", "cookie domain"),
                ("--path", "cookie path"),
                ("--expires", "cookie expiration as unix timestamp"),
                ("--httpOnly", "whether the cookie is http only"),
                ("--secure", "whether the cookie is secure"),
                ("--sameSite", "cookie samesite attribute (one of: Strict, Lax, None)"),
            ],
        ),
        "cookie-delete" => page(
            "cookie-delete <name>",
            &["Delete a specific cookie"],
            &[("<name>", "cookie name")],
            &[],
        ),
        "cookie-clear" => "playwright-cli cookie-clear \n\nClear all cookies\n\n".to_string(),
        "localstorage-list" => "playwright-cli localstorage-list \n\nList all localStorage key-value pairs\n\n".to_string(),
        "localstorage-get" => page("localstorage-get <key>", &["Get a localStorage item by key"], &[("<key>", "key to get")], &[]),
        "localstorage-set" => page(
            "localstorage-set <key> <value>",
            &["Set a localStorage item"],
            &[("<key>", "key to set"), ("<value>", "value to set")],
            &[],
        ),
        "localstorage-delete" => page("localstorage-delete <key>", &["Delete a localStorage item"], &[("<key>", "key to delete")], &[]),
        "localstorage-clear" => "playwright-cli localstorage-clear \n\nClear all localStorage\n\n".to_string(),
        "sessionstorage-list" => "playwright-cli sessionstorage-list \n\nList all sessionStorage key-value pairs\n\n".to_string(),
        "sessionstorage-get" => page("sessionstorage-get <key>", &["Get a sessionStorage item by key"], &[("<key>", "key to get")], &[]),
        "sessionstorage-set" => page(
            "sessionstorage-set <key> <value>",
            &["Set a sessionStorage item"],
            &[("<key>", "key to set"), ("<value>", "value to set")],
            &[],
        ),
        "sessionstorage-delete" => page("sessionstorage-delete <key>", &["Delete a sessionStorage item"], &[("<key>", "key to delete")], &[]),
        "sessionstorage-clear" => "playwright-cli sessionstorage-clear \n\nClear all sessionStorage\n\n".to_string(),
        "state-save" => page(
            "state-save [filename]",
            &["Saves the current storage (authentication) state to a file"],
            &[("[filename]", "file name to save the storage state to.")],
            &[],
        ),
        "teleport" => page(
            "teleport [--from <file|->] [--start <regex> | --return <regex>]",
            &[
                "Capture a tab's URL, cookies, localStorage and sessionStorage as JSON on stdout, or load such a tab from stdin or --from into a tab.",
                "Without --from or --no-from, a tab is read from stdin when stdin is a pipe or a file; otherwise this tab is captured.",
                "--start waits until the tab navigates to a matching URL, captures the tab with that URL, aborts the navigation and shows a teleport completed page.",
                "--return loads the tab, then waits and captures the same way, so the result can be loaded back where --start ran.",
                "Moving the tab between browsers is left to the shell: a file, a pipe, ssh.",
            ],
            &[],
            &[
                ("--tab <targetId>", "the tab to capture, or to load into instead of a new tab"),
                ("--from <file|->", "load the tab from a file, or from stdin with -"),
                ("--no-from", "capture even when stdin is a pipe or a file"),
                ("--start <regex>", "capture when the tab navigates to a matching URL"),
                ("--return <regex>", "after loading, capture when the tab navigates to a matching URL"),
                ("--cookies <pattern>", "take cookies whose domain matches instead of those sent to the current URL; * matches anything and *.example.com includes example.com; repeatable"),
                ("--no-cookies <pattern>", "leave out cookies whose domain matches; repeatable"),
                ("--timeout <ms>", "stop waiting for --start or --return after this long; there is no limit by default"),
                ("--force", "write the tab to stdout even when stdout is a terminal"),
            ],
        ),
        "state-load" => page(
            "state-load <filename>",
            &["Loads browser storage (authentication) state from a file"],
            &[("<filename>", "file name to load the storage state from.")],
            &[],
        ),
        "unroute" => page(
            "unroute [pattern]",
            &["Remove routes matching a pattern (or all routes)"],
            &[("[pattern]", "url pattern to unroute (omit to remove all)")],
            &[],
        ),
        "list" => page(
            "list",
            &[
                "List connected browsers, debug ports, and launchables.",
                "",
                "connected",
                "Browsers already attached. A line is `browser - <websocket url>`. Nothing connected is `none`.",
                "",
                "debug ports",
                "Host processes with a DevTools port. A line is `pid <pid> port <port> <executable>`. This section is `none` on wasm32-wasip1.",
                "",
                "launchable",
                "Apps the host can start. A line is `<name> <kind> <path>`. Kind is `browser` or `electron`. This section is `none` on wasm32-wasip1.",
                "",
                "Endpoint sources are `devtools-active-port`, `flag`, `process`, and `probe`.",
                "",
                "list does not launch a browser and does not open a websocket. An explicit --cdp or SLICC_CDP_URL whose HTTP discovery returns a non-2xx status prints that status and body on stderr and exits non-zero. Debug ports and launchables are still printed. On the host, list probes 127.0.0.1:9222-9229 with GET /json/version and GET /json/list. In --json, an endpoint's tabs lists every page except those on protected origins, and sevenTabs the seven ones. The wasm build still uses port 9222. A missing endpoint does not by itself exit non-zero.",
            ],
            &[],
            &[(
                "--json",
                "print one JSON document and no text sections",
            )],
        ),
        "discover" => page(
            "discover [--once <url>]",
            &[
                "Watch navigations and report agent-facing web standards",
                "",
                "Attaches to the running CDP session, watches every page target, and emits one event per finding. Runs until interrupted unless --once is given.",
                "For a document response, page is the responding URL, including after redirects. Link discovery is top-frame only. A subresource 401 or 402 uses its request's documentURL or the document with the same frame and loader; without either, page is empty.",
                "",
                "Sinks:",
                "  stdout (default): NDJSON, one event per line.",
                "  --exec <cmd>: run <cmd> once per event with the event JSON on stdin",
                "    and SLICC_DISCOVER_STANDARD, SLICC_DISCOVER_ORIGIN, SLICC_DISCOVER_URL set.",
                "    One command at a time per origin. --exec-timeout (default 10s) kills",
                "    the whole process group on timeout. Not available in wasm.",
                "  --lick: write each event to ~/.slicc/discoveries/<hash>.json.",
                "    Default when SLICC_CDP_URL is set and no other sink is given.",
                "",
                "",
                "Opt-out: --off exits immediately. A file named discover.disabled in",
                "the user config dir (e.g. ~/.config/slicc/ or ~/Library/Application Support/slicc/)",
                "also disables the watcher; checked at start and on SIGHUP.",
            ],
            &[],
            &[
                ("--once <url>", "check one URL and exit instead of watching"),
                ("--tab <targetId>", "tab to use with --once"),
                ("--json", "emit JSON instead of human-readable text"),
                ("--no-probe", "skip well-known probe requests"),
                ("--probe robots", "also probe /robots.txt for Agentmap: lines"),
                ("--probe nlweb", "also probe /ask and POST an MCP initialize to /mcp for NLWeb"),
                ("--follow", "fetch nested ARD catalogs one level deep and follow link targets"),
                ("--exec <cmd>", "run a command for each event (not available in wasm)"),
                ("--exec-timeout <seconds>", "timeout for --exec commands (default: 10)"),
                ("--lick", "write events as slicc lick files under ~/.slicc/"),
                ("--off", "exit immediately without watching"),
            ],
        ),
        _ => return None,
    };
    Some(page)
}

fn page(
    usage: &str,
    summary: &[&str],
    arguments: &[(&str, &str)],
    options: &[(&str, &str)],
) -> String {
    let mut lines = vec![format!("playwright-cli {usage}"), String::new()];
    lines.extend(summary.iter().map(|line| (*line).to_string()));
    if !arguments.is_empty() {
        lines.push(String::new());
        lines.push("Arguments:".to_string());
        for (name, text) in arguments {
            lines.push(row(name, text));
        }
    }
    if !options.is_empty() {
        if arguments.is_empty() {
            lines.push(String::new());
        }
        lines.push("Options:".to_string());
        for (name, text) in options {
            lines.push(row(name, text));
        }
    }
    format!("{}\n", lines.join("\n"))
}

fn usage_line(spec: &Spec) -> String {
    let mut parts = vec![spec.name.to_string()];
    for (index, arg) in spec.args.iter().enumerate() {
        let token = if spec.variadic && index + 1 == spec.args.len() {
            format!("<{arg}...>")
        } else if arg_optional(spec, index) {
            format!("[{arg}]")
        } else {
            format!("<{arg}>")
        };
        parts.push(token);
    }
    parts.join(" ")
}

fn arg_optional(spec: &Spec, index: usize) -> bool {
    matches!(
        (spec.name, index),
        ("open", 0)
            | ("tab-new", 0)
            | ("tab-close", 0)
            | ("screenshot", 0)
            | ("console", 0)
            | ("dialog-accept", 0)
            | ("unroute", 0)
            | ("highlight", 0)
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn discover_help_lists_both_opt_in_probes() {
        let text = super::implemented_page("discover").unwrap();
        assert!(text.contains("--probe robots"));
        assert!(text.contains("--probe nlweb"));
    }

    #[test]
    fn response_body_help_says_bodies_are_not_saved() {
        let text = super::implemented_page("response-body").unwrap();
        assert!(text.contains("Response bodies are not kept in the saved session"));
    }
}
