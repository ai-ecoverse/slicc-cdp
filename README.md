# slicc-cdp

The CLIs your agent already knows, where you need them and to the point.
- `playwright-cli`: a playwright-cli-compatible command line. Not affiliated with Microsoft Playwright.
- `curlwright`: curl, run as `fetch()` inside an open tab, with its cookies.
- `@ai-ecoverse/slicc-cdp`: the Node `CDPClient` and the kernel builds of both commands.

Agents have learned `playwright-cli` and `curl` already, so they need no new tool to drive a browser or call an API as the signed-in user. slicc-cdp gives them those commands on the desktop and inside seven, with a guard that keeps SLICC itself out of reach. Compared with Microsoft's `@playwright/cli`, `playwright-cli` is one 4.6 MB binary instead of 18 MB of npm packages plus Node. It starts in 9 ms instead of 236 ms, and runs each browser command 3 to 20 times faster.

## Install

Seven includes both commands. On macOS or Linux, install them with the commands below. Windows binaries are available on the [releases page](https://github.com/ai-ecoverse/slicc-cdp/releases/latest). With Rust, `cargo install slicc-cdp curlwright` works too.

```sh
curl -fsSL https://get.sliccy.ai/playwright-cli | sh
curl -fsSL https://get.sliccy.ai/curlwright | sh
```

## Use

Open a page, inspect its accessibility tree, then read the HTTP response from the same tab.

```sh
playwright-cli open https://example.com/
playwright-cli snapshot
curlwright -i https://example.com/
```

The snapshot gives interactive elements references. If a link is marked `e2`, run `playwright-cli click e2` to follow it. Run `playwright-cli --help` or `curlwright --help` for more commands, or `playwright-cli <command> --help` for one.

## What stays out of reach

Seven, its vault, browser-internal pages, extensions and local files are off limits to the CLI. `tab-list` leaves protected tabs out, `open` and `goto` refuse protected URLs, and when the guard cannot finish a check it refuses rather than guessing. The protected origins are defined in [slicc-browsers](https://github.com/ai-ecoverse/slicc-browsers#protected-origins), which also holds the [guard vectors](https://github.com/ai-ecoverse/slicc-browsers#guard-vectors) CI runs against this guard. The CDP methods the guard refuses are listed under [Backend contract](#backend-contract).

## Finding a browser

To choose a browser, pass its CDP endpoint to either command or set `SLICC_CDP_URL` for the session. On the desktop, both commands otherwise check SLICC browsers and profiles (as [`slicc browsers`](https://github.com/ai-ecoverse/slicc-cli#browsers) lists them), the browser saved for the working directory, then local ports 9222–9229. Saved state only ever points at a loopback browser. If discovery finds nothing, `playwright-cli open` launches Chrome; `curlwright` never launches one. Chrome launched by `playwright-cli open` or by `launchBrowser` from `@ai-ecoverse/slicc-cdp` gets `--allow-pre-commit-input`, as Playwright and Puppeteer pass by default, so a page takes input, the person's own clicks and keys included, before its first paint.

```sh
playwright-cli --cdp http://127.0.0.1:9222 tab-list
```

`--verbose` on `playwright-cli`, or `-v` on `curlwright`, names the endpoint and the step that chose it.

## Tested browsers

| Browser | What’s been tested |
| --- | --- |
| [Google Chrome](https://www.google.com/chrome/), [Microsoft Edge](https://github.com/MicrosoftDocs/edge-developer/blob/main/microsoft-edge/devtools/protocol/index.md) and other [Chromium](https://chromium.googlesource.com/chromium/src/) derivatives, including [Chrome Headless Shell](https://chromium.googlesource.com/chromium/src/+/main/headless/) | Tab discovery, `tab-list` and accessibility snapshots on all three named browsers. |
| [Chrome for Testing](https://github.com/GoogleChromeLabs/chrome-for-testing) | Tab discovery, `tab-list` and snapshots. The integration suite also runs against a pinned build in CI. |
| [Cloudflare Kitesurf](https://github.com/cloudflare/kitesurf) | Navigation, snapshots, clicks, form input and screenshots on Cloudflare Browser Run, with the native and WebAssembly CLIs. [Test results](https://github.com/ai-ecoverse/slicc-cdp/pull/946) |
| [TinyBrowser](https://github.com/tinybrowser-dev/tinybrowser) | The Node client and `tab-list` find pages in the native daemon and the Wasm engine. With TinyBrowser 0.0.17, `playwright-cli snapshot` is refused because the engine lacks CDP methods the origin guard requires. [Connection guide](https://github.com/ai-ecoverse/skills/blob/main/skills/tinybrowser/references/cdp.md) |

## Use from Node.js

With Node.js 24 or later, install `@ai-ecoverse/slicc-cdp` and connect to your browser’s debugging endpoint.

```sh
npm install @ai-ecoverse/slicc-cdp
```

```js
import { connect } from '@ai-ecoverse/slicc-cdp';

const client = await connect({ url: 'http://127.0.0.1:9222' });
try {
  const { targetInfos } = await client.send('Target.getTargets');
  console.log(targetInfos.filter(target => target.type === 'page').map(target => target.url));
} finally {
  client.close();
}
```

The package also installs `slicc-cdp`: `slicc-cdp install-browser` downloads and verifies Chrome for Testing, and `slicc-cdp find-browser` prints the browser `launchBrowser` uses. More examples are available in the [archived command reference](https://github.com/ai-ecoverse/slicc-cdp/blob/c3728a110e50797767a84c9c2889e3cf45baf969/README.md).

## Inside seven

The package carries `bin/playwright-cli.wasm` and `bin/curlwright.wasm`, WASI builds that seven runs as [one of its tools](https://github.com/ai-ecoverse/slicc-bios#sevens-tools). In the kernel they reach the browser through the CDP facade on `127.0.0.1:9222` only, described in [slicc-kernel](https://github.com/ai-ecoverse/slicc-kernel#browser-automation-cdp) and [slicc-bios](https://github.com/ai-ecoverse/slicc-bios#browser-automation), and have no TLS of their own.

## Related

- [`packages/sliccy-browser`](packages/sliccy-browser): `sliccy:browser` for jsh scripts, over CDP.
- [slicc-browsers](https://github.com/ai-ecoverse/slicc-browsers): the browser catalog, discovery corpus and protected origins both CLIs read.
- [slicc-cli](https://github.com/ai-ecoverse/slicc-cli): links a running seven to this machine and lists local browsers.
- [slicc-extension](https://github.com/ai-ecoverse/slicc-extension): the extension that gives seven's kernel a browser through `chrome.debugger`.

## Reference

The sections below are the contract: the published crates' READMEs are generated from [Crates](#crates), and tests check [Backend contract](#backend-contract) and [HAR recording](#har-recording) against the code.

<details>
<summary>Rust crate guides, backend contract and HAR recording limits</summary>

## Crates

### slicc-cdp-client

The Chrome DevTools Protocol connection behind `playwright-cli` and `curlwright`. One browser WebSocket, flat sessions, and a guard that keeps seven's origins out of reach.

```
cdp-client = { package = "slicc-cdp-client", version = "2" }
```

`cdp_client::resolve` picks the browser for both CLIs: `resolve(cdp, env, &mut finder)` walks the order from [Finding a browser](https://github.com/ai-ecoverse/slicc-cdp#finding-a-browser) and returns the endpoint, the step that chose it, and a trail of the steps passed over; `describe` and `not_found` print them, and `CONNECT_ORDER`, `CDP_FORMS` and `CDP_REPORT` are the help text both CLIs show.

#### API changes in 2.x

CI runs `cargo-semver-checks` against the last release on crates.io, so a public API break fails unless its commit has a `BREAKING CHANGE:` footer and the release is major. Two breaks landed inside 2.x, both in 2.13.0:

- `resolve::describe` and `resolve::announce` take only the choice since 2.13.0. Their `full_urls: bool` argument is gone, and the endpoint is always shown through `sanitize::redact_url`, as `false` did. Write `describe(&choice)` and `announce(&choice)`. For the full endpoint that `true` gave, build the line yourself: `format!("* CDP {} (via {})\n", resolve::endpoint(&choice.start), choice.rule.label())`. The two-argument forms will not return, since that would break every caller built against 2.13.0 to 2.16.0.
- `sanitize::redact_query_string` was private from 2.13.0 to 2.16.0. It is public again in the release after 2.16.0 and behaves as in 2.12.2: `redact_query_string("id_token=eyJ&state=x")` is `"id_token=…&state=…"`.

#### Testing against a CDP stub

To guard a page target, the client attaches with `Target.attachToTarget` (`flatten: true`) and sends on the guard session `Inspector.enable`, `Fetch.enable`, `Network.enable`, `Network.setBypassServiceWorker`, `Page.enable` and `Runtime.enable`, then `Page.getFrameTree`. An error reply to one of the first four makes the client treat the target as protected; `Page.enable` and `Runtime.enable` may fail or time out. A stub standing in for Chrome must also:

- Send each `Page` event to every session on the target that sent `Page.enable`. Once `Page.enable` has succeeded on the guard session, the client takes the current document (frame `id`, `loaderId`, `url`, `securityOrigin`, `unreachableUrl`) only from a main-frame `Page.frameNavigated` on the guard session, and reads `Page.frameStartedNavigating` only there too. A `Page.frameNavigated` on another session counts only when it shows a protected origin. `Cdp::wait_load_since` waits on its session for a `Page.frameNavigated` to a URL other than `about:blank` followed by a `Page.loadEventFired` or a `Page.lifecycleEvent` named `load`. `Cdp::wait_load` waits for the load event alone, unless a `Runtime.evaluate` of `document.readyState` on that session answers anything but `loading` or `interactive`. Without those events each waits 15 seconds.
- Answer `Page.getFrameTree` on every session, the client's own included, with a `frameTree` whose `frame` carries the current `id`, `loaderId`, `url` and `securityOrigin`. Before a command that reads or runs page content, such as `Runtime.evaluate`, `DOM.getDocument` or `Page.captureScreenshot`, the client reads the frame tree again, waiting at most 2 seconds per read. For the content commands of the `Runtime`, `DOM`, `CSS`, `DOMSnapshot`, `Accessibility` and `Input` domains and for `Page.captureScreenshot`, `Page.printToPDF` and `Page.startScreencast`, it first lists targets with `Target.getTargets` too. With no answer, an error or no `frameTree.frame`, it refuses the command, usually with `slicc: refused: slicc could not finish checking this target, so it left it alone; the browser may not answer the check`.

#### Worker session limits

The guard treats a worker with a `data:` URL or an empty URL as an ordinary worker, even if a protected page created it. A client with a session on it can read what the browser exposes and intercept ordinary requests the browser pauses. The guard refuses client redirects to protected origins and never hands requests to those origins to the client for interception.

What such a session shows depends on the browser. In Chrome 160, `Runtime.enable` timed out on a dedicated `data:` worker and no events arrived for its request. A shared `data:` worker showed the request URL, its `Authorization` and `X-Worker-Message` header values, the POST data and a response event, but not its console message; `Fetch.enable` succeeded without delivering a pause. On both sessions the guard refused legacy request interception, adding extra HTTP headers and blocking URLs: the request the client tried to block reached the server, and the header it tried to add was absent. This is not a complete list.

#### Fetch interception

- **Patterns.** The Fetch helper checks named hosts before enabling interception. In a CDP URL pattern, `?` matches one character and `\?` is a literal query delimiter; a named authority containing an ambiguous `?` is refused. A wildcard in the path is not a host wildcard. Broad unnamed patterns such as `*` are allowed; the guard still checks the actual paused request.
- **Redirect tracking.** An answer that needs redirect tracking is forwarded only after the guard's own catch-all `Fetch.enable` succeeds, and before sending that enable the guard waits for outstanding Fetch configuration on the session. If an ordinary configuration reply is lost, each arm attempt waits up to 10 seconds and is refused until the reply arrives or a later configuration is confirmed. If arming times out, the answer is neither sent nor replayed, and a retry that needs arming is refused while the catch-all is unconfirmed and its reply outstanding. A late success confirms the catch-all; a late error allows a fresh arm if no other catch-all is pending or confirmed.
- **Unmatched pauses.** While that enable is pending or the catch-all is armed, unmatched request-stage pauses and auth challenges stay out of `next_paused()`, deciders and the event stream: the guard continues an ordinary unmatched request and gives an unmatched challenge the default response. On an armed session, a pending filter change can narrow but not expand delivery before it succeeds; a rejected change keeps the previous filter and does not release outstanding deliveries.
- **Delivery.** A delivered pause belongs to its request on the session that received it. A pause is delivered when `pump()` publishes it to `events()` (for event consumers, including `wait_event()`), when `next_paused()` returns it or when a decider receives it; one queued during another call does not yet belong to the client. An auth challenge is delivered when its event is published.
- **One answer per stage.** Reading a pause through both the event and typed APIs does not grant a second answer. Once a client answer is sent, a second answer for that stage is refused, even if the first call times out. A matching success consumes only that stage; a matching error permits a retry while the client still owns the stage, and an installed decider can then answer its current queued view. Neither reply consumes a later delivery.
- **Disable.** A successful disable cleans up stages queued or delivered before it was sent, even ones handed to the client while its reply was outstanding, and leaves later stages alone. When the catch-all stays armed, cleanup waits for an answer already in flight and releases the stage only if that answer fails.
- **Protected navigation.** On a live, unblocked session, a pending protected navigation, a protected child commit, a document seal or lock, or a failed origin read does not revoke an earlier delivery. The client can still continue with URL, method, header or body overrides, fulfil or fail the request, continue a response or answer an auth challenge, as the stage allows, and gets an empty acknowledgement, not access to a protected response or the new document.
- **Overrides.** Destination overrides and redirect hops are checked against the request, not the frame’s new document. Protected or unparseable URL overrides are refused, and so are request `Host` and `:authority` overrides and response `Refresh` overrides that name a protected target, on ordinary pages too. A protected root commit blocks the session and starts Fetch disable and detach; a blocked or detached session cannot settle an old pause.

```rust
use cdp_client::fetch::{Decision, Fulfill, Interception, Pattern};
let mut seen = Interception::attach(&mut cdp, &target_id, &[Pattern::response("https://idp.example/authorize*")])?;
let session = seen.session_id().to_string();
seen.notify("Page.navigate", serde_json::json!({ "url": authorize_url }), Some(&session));
if let Some(paused) = seen.next(std::time::Duration::from_secs(120))? {
    let redirect = paused.location();
    seen.decide(&paused, &Decision::Fulfill(Fulfill::signed_in()))?;
}
```

### slicc-cdp

Installs `playwright-cli`, a playwright-cli-compatible command line for SLICC. Not affiliated with Microsoft Playwright.

```
cargo install slicc-cdp
playwright-cli open https://example.com
playwright-cli snapshot
playwright-cli click e3
```

`open` attaches to a running Chrome or launches one with `--allow-pre-commit-input`. Pass `--cdp <port|url>` or set `SLICC_CDP_URL` to pick a browser; otherwise it searches as described under Finding a browser in the [slicc-cdp README](https://github.com/ai-ecoverse/slicc-cdp#finding-a-browser). `--verbose` names the endpoint and the step that picked it.

Prebuilt binaries: `curl -fsSL https://get.sliccy.ai/playwright-cli | sh`. See [slicc-cdp](https://github.com/ai-ecoverse/slicc-cdp).

### curlwright

curl-style requests run as `fetch()` inside an already-open browser tab, so that tab's cookies and origin apply.

```
cargo install curlwright
curlwright -i https://example.com/
curlwright --cdp http://127.0.0.1:9333 -I https://example.com/
```

It never launches a browser. It finds one as `playwright-cli` does (see Finding a browser in the [slicc-cdp README](https://github.com/ai-ecoverse/slicc-cdp#finding-a-browser)), reading but never writing the endpoint `playwright-cli` saved for this directory, and `-v` prints which endpoint it used and why. Without `--tab` it uses the tab `playwright-cli` last selected, else the one open tab on the URL's origin. `--intent` and `SLICC_INTENT` work as for `playwright-cli` (see [Intent](https://github.com/ai-ecoverse/slicc-cdp/blob/c3728a110e50797767a84c9c2889e3cf45baf969/README.md#intent)) and go into the request's `Slicc.action`.

`curlwright upgrade`, or `curlwright update`, replaces a prebuilt `curlwright` with the latest release, under the same rules as `playwright-cli upgrade`, and leaves a Cargo install to `cargo install curlwright`. As the first argument the word is always that command, so write `./update` for a relative URL.

#### Web Bot Auth signing

`--sign-key <file>` signs every request curlwright sends in that run, redirect hops included, with [Web Bot Auth](https://datatracker.ietf.org/doc/draft-ietf-webbotauth-httpsig-protocol/) (RFC 9421 HTTP Message Signatures). The file is an Ed25519 private JWK (`kty` `OKP`, `crv` `Ed25519`, `d`, optional `x`); any other key exits 2 without printing it. Each hop gets `Signature-Input` and `Signature` under the label `sig1`, covering that hop's `@authority`, with `created`, `expires` 60 seconds later, `keyid` (the key's RFC 7638 JWK thumbprint), `alg="ed25519"`, a random `nonce` and `tag="web-bot-auth"`.

```
curlwright --sign-key bot.jwk --signature-agent https://bot.example https://example.com/
```

`--signature-agent <https URL>` names your key directory: it sends `Signature-Agent: sig1="<url>"`, the dictionary form of draft -00, and covers it as `"signature-agent";key="sig1"`. For Cloudflare's verifier, which still expects the older bare string, `--signature-agent-legacy` sends `Signature-Agent: "<url>"` and covers `"signature-agent"`. Leave Signature-Agent out only for a verifier that already holds your key; serving the directory is up to you.

Nothing is signed without `--sign-key`, and `playwright-cli` never signs: its navigations, `fetch` and `discover` probes are the user's own browser traffic. The headers ride on the page's `fetch()`, so a cross-origin server has to allow them in a CORS preflight, which the browser sends unsigned. Signing needs an absolute http(s) URL. The signer is tested against Cloudflare's published Ed25519 test vectors, the draft's Appendix E.2.

Prebuilt binaries: `curl -fsSL https://get.sliccy.ai/curlwright | sh`. See [slicc-cdp](https://github.com/ai-ecoverse/slicc-cdp).

## Backend contract

What the clients need from a CDP backend, checked against the code by `crates/cdp-client/src/contract.rs`.

### Browser-level methods

- `Target.getTargets` (`crates/playwright-cli/src/browser.rs` `listed_pages`)
- `Target.getTargetInfo` (`crates/cdp-client/src/cdp.rs` `judge_target`; with `targetId` for target checks, without it to identify the current route)
- `Target.getBrowserContexts` (`crates/cdp-client/src/cdp.rs` `send`, before context disposal)
- `Target.setDiscoverTargets` (`crates/playwright-cli/src/agent_discover.rs` `run`)
- `Target.createTarget` (`crates/cdp-client/src/cdp.rs` `create_target`)
- `Target.attachToTarget` (`crates/cdp-client/src/cdp.rs` `attach`)
- `Target.detachFromTarget` (`crates/cdp-client/src/cdp.rs` `detach`)
- `Target.closeTarget` (`crates/playwright-cli/src/browser.rs` `close_target`)
- `Target.activateTarget` (`crates/playwright-cli/src/browser.rs` `activate`)
- `Browser.getVersion` (`crates/cdp-client/src/document_verification.rs` `document_route_attested`)
- `Browser.getWindowForTarget` (`crates/cdp-client/src/front.rs` `front_window`)
- `Slicc.action` (`crates/playwright-cli/src/action.rs` `begin`)

### Browser-level events

- `Target.attachedToTarget` (`crates/cdp-client/src/cdp.rs` `adopt_guard_attach`)
- `Target.targetCreated` (`crates/cdp-client/src/cdp.rs` `watch`)
- `Target.targetInfoChanged` (`crates/cdp-client/src/cdp.rs` `watch`)
- `Target.targetDestroyed` (`crates/cdp-client/src/cdp.rs` `watch`)
- `Target.detachedFromTarget` (`crates/cdp-client/src/cdp.rs` `watch`)

### Refused before sending

- `Target.exposeDevToolsProtocol`
- `Target.sendMessageToTarget`
- `Target.attachToBrowserTarget`
- `Tracing.*`
- `Extensions.*`
- `Browser.close` (closing the client transport still disconnects)
- `Browser.executeBrowserCommand`
- `Browser.setDockTile`
- `PWA.install`
- `PWA.launch`
- `PWA.uninstall`
- `ServiceWorker.stopAllWorkers`
- `ServiceWorker.stopWorker` (unless `versionId` is the only parameter and the current version update for the explicitly attached ordinary service worker in the same browser context reports `runningStatus: "running"`, `status: "activated"`, and the requesting page in `controlledClients`)
- `Browser.cancelDownload` on page, child or worker routes; a browser route forwards it.
- `Target.disposeBrowserContext` (unless this connection created the named context and `Target.getBrowserContexts` still lists it)
- `Page.close` (without a verified page route)
- `Target.activateTarget` without control of the named page
- `Target.closeTarget` for an unrelated page on a page route, on a worker route, or when the named tab is not eligible. A browser-route close of an eligible tab needs no creation or attachment by the caller; eligibility is rechecked without waiting for a loading or navigating page to settle.
- `Network.clearBrowserCookies`
- `Network.clearBrowserCache` (all sessions and session-less calls: `slicc: refused: Network.clearBrowserCache would clear seven's cache`)
- `Storage.clearCookies`
- `Browser.resetPermissions` (unless this connection created the named context)
- `Browser.setPermission` (for a protected origin, or with neither an origin nor an owned context)
- `Browser.grantPermissions` (same scope checks as `Browser.setPermission`)
- `Network.setRequestInterception`
- `Network.getResponseBodyForInterception`
- `Network.takeResponseBodyForInterceptionAsStream`
- `Inspector.enable` (private guard only)
- `Fetch.*`

Every entry in the shared catalog's `commandScope.neverForward` list is refused on every route before sending, exact names and `Domain.*` wildcards alike, including `Browser.getBrowserCommandLine`, `SystemInfo.getInfo`, `SystemInfo.getProcessInfo` and `Page.setDownloadBehavior`. `Browser.setDownloadBehavior` stays refused as a persistent capability; `Browser.cancelDownload` and the download events are unchanged. An entry above keeps its own reason; the rest are refused with `slicc: refused: this command is outside the client command scope`.

That list includes `Security.setIgnoreCertificateErrors` and `Security.setOverrideCertificateErrors`, so Playwright's `ignoreHTTPSErrors` and Puppeteer's `acceptInsecureCerts` are not available through the guard. Connections that do not set them are unaffected.

### Session-level domains

- `Page`
- `Runtime`
- `Debugger`
- `DOM`
- `Input`
- `Network`
- `Fetch`
- `Inspector` (private guard only)

Guard sessions enable Inspector before renderer-side domains, so Chrome reports an already-crashed target on the new session rather than letting Network.enable consume the guard deadline. A reported renderer crash refuses the call; it is never retried silently.

## HAR recording

`har-start [--tab <id>] [--filter <pattern>]... [--filter-header <name>]... [--content omit|embed] [--mode full|minimal] [--include-credentials] [--receive-limit-mib <n>] <file>`

`record [url] [--filter=<pattern>]... [--filter-header <name>]... [--content omit|embed] [--mode full|minimal] [--include-credentials] [--receive-limit-mib <n>]`

A `har-start` or `record` recording has no request cap and no lifetime receive limit by default. Its own browser connection accepts at most 12 MiB per WebSocket message, with or without `--receive-limit-mib`. `--receive-limit-mib <n>` on `har-start` or `record` sets a lifetime receive limit for the recording: the recording ends before it accepts a frame that would exceed `n` MiB in total or floor(150,000 × `n` / 128) messages (1,171 at 1 and 300,000 at 256), so a recording exactly at a total is still alive; without the option there is no lifetime limit. The limit is shared by the recording's WebSocket connections, including a reconnect, and counts their framed input, not HTTP discovery, upgrade headers or TLS. `n` is a whole number of MiB written in ASCII digits with no leading zero, from 1 to 1048576 (1 TiB); any other value is refused before the recording starts with `har-start: --receive-limit-mib must be a whole number of MiB from 1 to 1048576`. The option may be given at most once; a second one is refused before the recording starts with `har-start: --receive-limit-mib may be given at most once`. Memory grows with what is recorded. In a fake-protocol run with 1 KiB payloads, peak holder RSS was about 2.6 times the 128 MiB receive budget. In a run mixing 64-byte and 4 MiB payloads, it was about 3.1 times the bytes forwarded to the holder. These measurements are not an upper bound. For long recordings, set `--receive-limit-mib` or stop the recording periodically.

For a 256 MiB limit the warning is `har-start: the recording ended because the browser connection reached its receive limit (256 MiB)`.

### What a recording contains and how to filter

Repeat `--filter <pattern>` to select requests. A Playwright-style glob matches the whole request URL. A bare origin (scheme, host and optional port, with no path, query or fragment) matches every URL of that origin, with host case and default ports normalized. Prefix a pattern with `!` to exclude matches; use `\!` for a literal leading bang. An exclude always wins. With includes, at least one must match; with only excludes, all other ordinary requests remain eligible. Each redirect hop is tested separately, before body reads, so an excluded request's URL can still appear in other entries, for example as the previous hop's Location header and redirectURL. On `har-start`, `--url-filter <glob>` is an alias for an include pattern.

`--filter-header <name>` removes a field from both header lists, regardless of case, even with `--include-credentials`; it does not remove values from other HAR fields. The limits are 64 URL patterns total, each at most 1,024 bytes including a leading `!`, and 64 HTTP token header names, each at most 256 bytes. Empty or invalid globs and patterns containing `;`, `=>` or `function` are refused before recording starts, so a literal semicolon cannot be expressed.

```sh
playwright-cli har-start traffic.har --filter '!**/analytics/**' --filter 'https://api.example.test/**'
playwright-cli record https://example.test --filter '!https://tracker.example' --filter-header x-api-key
```

</details>
