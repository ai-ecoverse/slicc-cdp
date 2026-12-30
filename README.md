# slicc-cdp

![Sliccy, a felt ice-cream cone, makes a browser window dance as a marionette](https://raw.githubusercontent.com/ai-ecoverse/slicc-cdp/main/docs/hero.webp)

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

`playwright-cli upgrade` and `curlwright upgrade` replace a prebuilt binary with the latest release; a copy installed with Cargo is left to `cargo install`.

## Use

Open a page, inspect its accessibility tree, then read the HTTP response from the same tab.

```sh
playwright-cli open https://example.com/
playwright-cli snapshot
curlwright -i https://example.com/
```

The snapshot gives interactive elements references. If a link is marked `e2`, run `playwright-cli click e2` to follow it. Run `playwright-cli --help` or `curlwright --help` for every command, or `playwright-cli <command> --help` for one.

| Task | Commands |
| --- | --- |
| Open and move around | `open <url>`, `goto <url>`, `go-back`, `go-forward`, `reload`, `close` |
| Read a page | `snapshot`, `screenshot`, `pdf`, `eval <func>`, `console` |
| Act on elements | `click <ref>`, `fill <ref> <text>`, `type <text>`, `press <key>`, `hover`, `select`, `check`, `upload` |
| Tabs | `tab-list`, `tab-new <url>`, `tab-select <index>`, `tab-close <index>` |
| Network | `requests`, `response-body`, `route`, `unroute`, `har-start <file>`, `har-stop`, `record [url]` |
| Storage | `cookie-list`, `cookie-set`, `localstorage-get`, `state-save`, `state-load`, `teleport` |

Most commands take `--tab <id>` to pick a tab. `--intent <text>`, or `SLICC_INTENT`, says what an action is for and shows in SLICC's recent actions; `curlwright` accepts it too.

### Requests from a tab

`curlwright` takes curl's arguments and runs the request as `fetch()` in an open tab, so the tab's cookies, origin and TLS session apply. Use it for an app's own backend, where a plain `curl` gets a 401 or 403. Without `--tab` it uses the tab `playwright-cli` last selected, else the one open tab on the URL's origin. It never launches a browser.

```sh
curlwright -i https://app.example/api/me
curlwright --json '{"name":"x"}' https://app.example/api/items
```

`--sign-key <file>` signs every request with [Web Bot Auth](https://datatracker.ietf.org/doc/draft-ietf-webbotauth-httpsig-protocol/); see [curlwright](#curlwright) below. Nothing is signed without it.

### HAR recording

`har-start <file>` records a tab's traffic into a HAR file until stdin closes or `har-stop` runs. `record [url]` does the same in a new tab and saves under the user config dir. `--filter <pattern>` selects requests by URL glob or origin, with `!` to exclude, and `--filter-header <name>` drops a header from the file. `Cookie`, `Set-Cookie`, `Authorization` and `Proxy-Authorization` are stripped unless you pass `--include-credentials`, and protected traffic is always excluded.

```sh
playwright-cli har-start traffic.har --filter '!**/analytics/**' --filter 'https://api.example.test/**'
playwright-cli record https://example.test --filter '!https://tracker.example' --filter-header x-api-key
```

A recording has no lifetime limit by default and its memory grows with what it records, so for long sessions set `--receive-limit-mib <n>` or stop and restart it. `playwright-cli har-start --help` has the exact limits.

### Teleporting a tab

`teleport` writes a tab's URL, cookies, localStorage and sessionStorage to stdout as JSON, and loads such a tab into a new tab (or `--tab`) when it gets one on stdin or from `--from <file>`. When stdin is a pipe or a file it is read as a tab; pass `--no-from` to capture instead, or `--from -` to say so explicitly. It only takes the cookies sent to the tab's URL; `--cookies '*.example.com'` and `--no-cookies secret.example.com` choose others, and both repeat. A tab holds session cookies, so it is not written to a terminal without `--force`.

```sh
playwright-cli teleport > tab1.tab
cat tab1.tab | playwright-cli --cdp http://127.0.0.1:9333 teleport
```

`--start <regex>` waits for the tab to navigate to a matching URL, such as a sign-in page, captures it there, aborts the navigation and leaves a teleport completed page. On the other side, `--return <regex>` loads the tab, lets a person sign in, and captures it again when it reaches the matching URL, so the result loads back into the first browser. `playwright-cli` never moves a tab itself, so the transport is whatever the shell offers:

```sh
playwright-cli teleport --start '^https://login\.example\.com/' \
  | ssh laptop playwright-cli teleport --from - --return '^https://app\.example\.com/callback' \
  | playwright-cli teleport --from - --tab "$TAB"
```

## What stays out of reach

Seven, its vault, browser-internal pages, extensions and local files are off limits to both commands. `tab-list` leaves protected tabs out, `open` and `goto` refuse protected URLs, and when the guard cannot finish a check it refuses rather than guessing. Protected cookies and their values are never handed out, and commands that would change the whole browser, such as closing it or clearing its cookies, are refused. The protected origins are defined in [slicc-browsers](https://github.com/ai-ecoverse/slicc-browsers#protected-origins), which also holds the [guard vectors](https://github.com/ai-ecoverse/slicc-browsers#guard-vectors) CI runs against this guard.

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

The package carries `bin/playwright-cli.wasm` and `bin/curlwright.wasm`, WASI builds that seven runs as [one of its tools](https://github.com/ai-ecoverse/slicc-bios#sevens-tools). In the kernel they reach the browser through the CDP facade on `127.0.0.1:9222` only, described in [slicc-kernel](https://github.com/ai-ecoverse/slicc-kernel#network) and [slicc-bios](https://github.com/ai-ecoverse/slicc-bios#browser-automation), and have no TLS of their own.

## Crates

The Rust crates on crates.io. Each crate's README there is this section.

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

#### Fetch interception

`cdp_client::fetch` pauses a tab's requests on a guarded session so you can continue, fulfil or fail them. Patterns that name a protected host are refused, requests to protected origins are never handed to you, and each paused stage takes one answer.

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

It never launches a browser. It finds one as `playwright-cli` does (see Finding a browser in the [slicc-cdp README](https://github.com/ai-ecoverse/slicc-cdp#finding-a-browser)), reading but never writing the endpoint `playwright-cli` saved for this directory, and `-v` prints which endpoint it used and why. `curlwright upgrade`, or `curlwright update`, replaces a prebuilt `curlwright` with the latest release; as the first argument the word is always that command, so write `./update` for a relative URL.

#### Web Bot Auth signing

`--sign-key <file>` signs every request curlwright sends in that run, redirect hops included, with [Web Bot Auth](https://datatracker.ietf.org/doc/draft-ietf-webbotauth-httpsig-protocol/) (RFC 9421 HTTP Message Signatures). The file is an Ed25519 private JWK; any other key exits 2 without printing it. `--signature-agent <https URL>` names your key directory, and `--signature-agent-legacy` sends it in the bare-string form Cloudflare's verifier expects. Serving the directory is up to you.

```
curlwright --sign-key bot.jwk --signature-agent https://bot.example https://example.com/
```

Nothing is signed without `--sign-key`, and `playwright-cli` never signs: its traffic is the user's own. The headers ride on the page's `fetch()`, so a cross-origin server has to allow them in a CORS preflight. The signer is tested against Cloudflare's published Ed25519 test vectors.

Prebuilt binaries: `curl -fsSL https://get.sliccy.ai/curlwright | sh`. See [slicc-cdp](https://github.com/ai-ecoverse/slicc-cdp).

## Development

```sh
npm install
cargo build --locked -p slicc-cdp -p curlwright
npm run build:wasm
```

`npm run build:wasm` writes `bin/playwright-cli.wasm` and `bin/curlwright.wasm`; don't commit them. `npm run check:wasm-size` fails if either is over the 8 MiB the kernel accepts; publishing and CI run it. Behaviour is specified by the integration tests in [`test/integration/`](test/integration) and the `#[cfg(test)]` tests in each crate, and CI runs them all, against a real Chrome, on every pull request. A behaviour change comes with a test; a change to what users type or see also updates this README.

## Related

- [`packages/sliccy-browser`](packages/sliccy-browser): `sliccy:browser` for jsh scripts, over CDP.
- [slicc-browsers](https://github.com/ai-ecoverse/slicc-browsers): the browser catalog, discovery corpus and protected origins both CLIs read.
- [slicc-cli](https://github.com/ai-ecoverse/slicc-cli): links a running seven to this machine and lists local browsers.
- [slicc-extension](https://github.com/ai-ecoverse/slicc-extension): the extension that gives seven's kernel a browser through `chrome.debugger`.
