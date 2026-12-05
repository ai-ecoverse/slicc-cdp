# slicc-cdp

The CLIs your agent already knows, where you need them and to the point.
- `playwright-cli`: a playwright-cli-compatible command line. Not affiliated with Microsoft Playwright.
- `curlwright`: curl, run as `fetch()` inside an open tab, with its cookies.
- `@ai-ecoverse/slicc-cdp`: the Node `CDPClient` and the kernel builds of both commands.

Compared with Microsoft's `@playwright/cli`, `playwright-cli` is one 4.6 MB binary instead of 18 MB of npm packages plus Node. It starts in 9 ms instead of 236 ms, and runs each browser command 3 to 20 times faster.

## Install

```sh
curl -fsSL https://get.sliccy.ai/playwright-cli | sh
curl -fsSL https://get.sliccy.ai/curlwright | sh
```

Or with Cargo:

```sh
cargo install slicc-cdp     # playwright-cli
cargo install curlwright
```

Or with npm, for the Node library:

```sh
npm install @ai-ecoverse/slicc-cdp
```

Windows binaries are on the [releases page](https://github.com/ai-ecoverse/slicc-cdp/releases/latest).

`playwright-cli upgrade`, or `playwright-cli update`, replaces a prebuilt `playwright-cli` with the latest release, in place. It fetches over https only, and the download must match the release's `SHA256SUMS` and report the release version. It finds the latest release without the GitHub API, whose 60 requests an hour per IP address without a token a shared network or CI runner uses up: it reads the tag from the redirect of `https://github.com/ai-ecoverse/slicc-cdp/releases/latest` (only the tag; the download URLs are built from it) and downloads `SHA256SUMS` and the binary from `releases/download/<tag>/`. When github.com names no release, it asks `GET /repos/ai-ecoverse/slicc-cdp/releases/latest` on the API, with `GH_TOKEN` (or else `GITHUB_TOKEN`) as a bearer token when set; the token goes to the API only, and a used-up rate limit is named in the error. `SLICC_UPDATE_WEB_BASE` and `SLICC_UPDATE_API_BASE` replace `https://github.com` and `https://api.github.com`, for mirrors and tests; with only `SLICC_UPDATE_API_BASE` set, it asks that API only. `--check` only reports whether a newer release exists. It only replaces a binary it can write; a development build needs `--force`, and a copy installed with Cargo is left to `cargo install slicc-cdp`. The wasm build can't upgrade itself.

## Use

```sh
playwright-cli open https://example.com
playwright-cli snapshot
playwright-cli click e3
curlwright -i https://example.com/
```

`open` attaches to a running Chrome or launches one; `curlwright` and every other `playwright-cli` command only attach. Both pick the browser the same way, described in [Finding a browser](#finding-a-browser). Run `playwright-cli --help` for all commands.

If `open` or `tab-new` observes the requested HTTP(S) document commit in the new tab but cannot save its console and request trace, it reports the completed navigation with a warning and saves no partial trace. This does not grant access to the page: `snapshot`, `screenshot` and other reads still need their own frame checks.

The client tries every address a `--cdp` host resolves to, and `localhost`, `127.0.0.1`, `::1` (`[::1]`) and `0.0.0.0` all mean this machine: both `::1` and `127.0.0.1` are tried. Every address but the last gets two seconds to connect.

A `wss://` or `https://` endpoint on this machine with a self-signed certificate takes a pin: set `SLICC_CDP_CERT_SHA256` to the certificate's SHA-256 fingerprint, as 64 hex digits, with or without colons (`openssl x509 -noout -fingerprint -sha256`). The certificate must then match exactly, and it is checked before anything is sent, so a wrong certificate never sees the token in a URL. The pin replaces certificate verification only for names of this machine (`localhost`, `127.0.0.1`, `::1`, `0.0.0.0` and `::`); any other host is verified as usual, and a value that isn't a fingerprint is an error. The wasm build has no TLS: in the kernel, a program reaches the browser through the `ws://` URL in `SLICC_CDP_URL`, and the page that hosts the kernel holds any `wss://` socket.

When the other end closes the connection, for example a relay with `1011` and a reason, the command stops and prints `websocket closed <code> <reason>`, wherever the close arrived, a guard check included. Nothing more is sent on that connection, and a check the close cut short still fails the command.

The Rust guard uses the slicc-browsers decision engine to classify URLs, targets, cookie domains, storage keys and extension frames, both natively and on WASI.

Storage keys are classified using the engine’s Chromium StorageKey grammar. Malformed keys are protected (role `unparseable`). A host that spells an asterisk as `%2A` is judged by its real host. A literal `*`, a lowercase `%2a`, `%252A` or any other escape in a host is malformed. A `file:` origin or `^0` site with a host, such as `file://server/`, is malformed too. The engine checks a `^0` site’s serialized shape, not whether its host is a registrable domain; it protects the site if it contains a configured extra origin’s host on the same scheme, ignoring the extra origin’s port. An opaque top-level site’s precursor must be well formed but does not decide protection. The same verdict applies to storage commands, storage-key fields in events and `Storage.getStorageKeyForFrame` replies. `CacheStorage.requestCacheNames` returns only stock fields of entries matching the requested origin or exact storage key and bucket. Malformed, protected and out-of-scope entries are omitted. A reply without a `caches` array is refused. A well-formed key using a catalog new-tab or start-page exception as its origin or `^0` site is not refused solely because that URL has an opaque origin.

Seven's origins, the vault, protected browser pages, extensions and local files are always off limits. The protected zone covers hosts one label below `sliccy.ai`, except `get`, `mcpcat`, `echo` and `lease-pilot`. Deeper hosts and the apex page are ordinary. The guard filters cookies scoped to `sliccy.ai` from structured cookie reads, even for an ordinary child, refuses writes to that scope, and strips Cookie headers on requests that can carry those cookies. This does not change browser cookie sharing: an ordinary page's own script can still read a non-HttpOnly Domain cookie available to that document. Without `--tab`, a `tab-close` index or a saved current tab, closing requires `--tab <targetId>` unless the only listed tab has an opening record for this CLI session on this endpoint. Each saved CLI session retains up to 4,096 such records; an unresolved saved current tab cannot select another tab. Closing is the exception: `tab-close --tab <id>`, or `tab-close` and `close` on the current tab, can close a protected tab unless it shows a live Seven UI (a Seven origin under `/os/`, except `/os/callback.html`) or the vault. Kept-origin, lease, browser-UI opener and error-recovery rules still apply. `goto` and `navigate` can leave a blocked error tab for an ordinary HTTP(S) destination without exposing its old document. The guard does not advertise mixed-page serving (`protectedFrameDrivable`).

The Rust guard seals a confirmed error document when the engine classifies its failed URL as protected or unparseable. An ordinary failed URL alone does not seal an error page. A failed or timed-out origin read on a blank, srcdoc or empty document refuses content until a validated root read succeeds or a replacement document is established. These are document restrictions, not protected-tab latches. An unrecognisable extra guard origin is a configuration error: the guard refuses commands and identifies the invalid origin by index. Listing, attach, plain reload, navigation, back to an ordinary entry and close remain subject to their existing checks. On a sealed document `Page.navigate` refuses parsed `javascript:` URLs, `about:srcdoc` and `about:blank` with a query or fragment. Plain `about:blank`, `data:`, `blob:` and other destinations still go through the ordinary destination checks. A reload with `scriptToEvaluateOnLoad` is not a plain reload. The CLI sends its Runtime and Network trace subscriptions on sealed sessions.

When `goto` leaves a confirmed sealed error page for an ordinary HTTP(S) destination, it arms saved routes only after the destination loads. If only a failed origin read seals a blank, srcdoc or empty document, `goto` can arm saved routes before navigation. While the source is still sealed, the guard continues matching ordinary requests, including the destination document request, without calling a route. A pause tied to a request ID recorded on the sealed source still bypasses routes after commit. Fresh matching requests from the committed ordinary destination can use the route. In both cases, `goto` defers the saved offline setting until after the ordinary destination loads. `sealedErrorRecovery` is not declared. The guard does not enable offline mode, cache disabling or network throttling on a sealed root, and does not give its recovery pauses to the client. Ordinary Fetch interception is unchanged.

`go-back` on a content-blocked session uses a checked history entry instead of evaluating `history.back()`. A changed listing is not proof that a sealed document has gone away. To stop counting a stale remote iframe against its former page, the guard checks both the complete target inventory and the page’s private frame trees. New evidence for the target or its renderer frame invalidates the absence check. This does not clear the iframe’s own protection. For backend errors, an unchecked ordinary navigation alone is not a protected-origin refusal. A free-form diagnostic with incompatible document evidence is reduced to a method-qualified CDP error or a guard refusal; a later ordinary commit does not restore diagnostic text across an observed sealed or protected commit.

On a sealed document the guard refuses commands outside the sealed allowlist and projected tree reads. Reads of document content, input, screenshots, PDFs and screencasts are refused. A document lock does not refuse the catalog subscriptions: Runtime, Network, Log, Page, DOM, CSS, Audits, Performance and Fetch enables are forwarded on the client session. A locked page also admits flat `Target.setAutoAttach` and the catalog emulation writes `setDeviceMetricsOverride`, `setTouchEmulationEnabled`, `setFocusEmulationEnabled` and `setEmulatedMedia`. This applies to a sealed document, a page locked by a protected frame, and a history seed while its document cannot be read. A protected history entry by itself does not lock an ordinary document. A Back commit to an actual protected document still blocks the session; after an ordinary unlock, content reads and events can resume without resubscribing. A same-document URL notice cannot replace a pending error commit.

While a protected root navigation is in progress, the guard withholds catalog content events even before the commit arrives. For a protected navigation started from a committed ordinary HTTP(S) root, a Document `loadingFailed` with `canceled: true`, `net::ERR_ABORTED` and no blocked reason or a 204/205 response on the private session can end that wait. Its request ID must match the pending loader, and a fresh private tree must still show the original ordinary frame and loader with no refused frames. A stop notice, an unrelated failure or a cancellation without that evidence does not unlock the page.

After ordinary recovery, a stylesheet notification’s `header.origin` is a CSS origin enum, not a URL. Inline and linked sheets follow the [coverage source rules](#stock-binding-and-coverage-commands). On an unlocked, verified ordinary page the client also admits `Debugger.enable`. All forms of `Runtime.addBinding` remain refused, even on that page. Of the five public debugger and binding commands, a document lock permits only `Debugger.disable` for cleanup. The client session must be unblocked, its target must be a page or iframe that is neither protected nor abandoned, and the session must have no early-eval lease. It refuses `Debugger.enable`, `Debugger.resume`, `Runtime.addBinding` and `Runtime.removeBinding`. All five are refused while the guard observes an open JavaScript dialog on the target or its renderer has crashed. The same lock, dialog and crash restrictions apply to `Debugger.setSkipAllPauses`, `Debugger.getScriptSource`, `Profiler.startPreciseCoverage`, `Profiler.takePreciseCoverage`, `Profiler.getBestEffortCoverage`, `CSS.startRuleUsageTracking`, `CSS.stopRuleUsageTracking` and `CSS.getStyleSheetText`. The 1.57/1.58 catalog checks Debugger, Console, Overlay, LayerTree, Animation, Media and Runtime.addBinding separately; Console, Overlay, LayerTree, Animation, Media and binding registration are not admitted. The published vectors measure every admitted subscription and skip a browser-unsupported enable only when both client and raw control return CDP `-32601`.

Neither a new nor an existing subscription grants access: the guard withholds sealed content events, including enable-time replay, projects selected Page and Network control notifications, and continues sealed pauses without calling the client. After a failed origin read, a dialog can be dismissed without revealing its text. Network notifications expose bare origins, not bodies, headers, ExtraInfo or security details.

Request-side reads for IDs observed on the sealed document stay refused, including a form’s POST data. A destination response is eligible only if both the client and private sessions observed the Document request and an ordinary HTTP(S) root commit with its request ID as loader, matching frame and URL. Eligibility ends when either session observes a root commit with a different loader. The ordinary response checks still apply to body, search, stream and encoded-response reads and response data events. Post-commit `Network.responseReceivedExtraInfo` is eligible for an unredirected request; redirect-hop ExtraInfo remains withheld. Sealed-source responses, request ExtraInfo and interception IDs are not released by the destination commit.

The guard does not declare `persistentSubscriptions` or `protectedFrameDrivable`. Target metadata for a confirmed sealed error uses the failed origin for both URL and title; an unparseable origin is represented by `about:blank`. Navigation history projects both URL fields and clears the title when either URL is protected or unparseable, even after navigation away. Malformed history is refused. A sealed child target is withheld; its presence does not turn an ordinary parent into a sealed root. The page lock still applies: it withholds catalog content events even when attributable to an ordinary frame. Page and Network control notifications attributable to a verified ordinary frame remain eligible for delivery. Page and Network events with no ordinary-frame attribution still use the sealed projection on a mixed page.

A frame's own URL and reported security origin decide whether it is on Seven or vault, not where its parent or creator lives. A protected default context with the same frame and loader is also evidence. Inheriting targets without an observed document can be probed by a bounded private frame-tree read. Its root belongs to the target even when their IDs differ or the loader is empty. For each inheriting page or iframe notice, private probe steps share a one-second budget; a browser-UI opener lookup has its own timeout. If a foreign attach times out, the guard refuses further attachment to that target and detaches a late session. A tree-read timeout supplies no new origin and does not clear earlier evidence. During `Target.createTarget`, the guard queues openerless blank-page notices until creation finishes: its own new tab gets normal guard setup, not a one-second discovery attach. When a notice reports a boolean `attached` state, the guard can keep a private session for fresh frame-tree reads rather than provoking another attachment change on each notice. If the browser detaches that private session, the guard retires it without publishing or repeating the detach. A later eligible refresh attaches anew; the detach itself does not clear a previously observed protected origin. These origin-probe trees do not settle document-order checks. The `frames` command also reads the roots of reachable ordinary remote iframes to verify their placement, not just those with inheriting URLs. Seven and vault iframe targets are omitted from discovery, including `filesystem:`, `blob:` and `view-source:` wrappers of those web origins. Protected pages and extension iframes keep their redacted listings; `Target.getTargetInfo` still answers for an extension iframe. A `Target.getTargets` reply is a target inventory only when `targetInfos` is an array of target records, each an object with a non-empty string `targetId` and a string `type`; any other reply reaches callers without `targetInfos`, never as a shorter list. A `Target.getTargetInfo` reply whose `targetInfo` is not a target record reaches callers without `targetInfo`. Neither changes the target metadata the client keeps. A notice that replaces a protected iframe URL with an ordinary one retires the old URL latch when there is no current document or other positive evidence. A failed origin read supplies no new origin: without other positive evidence an inheriting page stays listed with neutral metadata, and an inheriting iframe is withheld until a read succeeds. If a private read has already found a protected root, an unanswered refresh or a title change does not clear that evidence or authorize a close. A timed-out private attach still refuses attachment; it does not suppress confirmed redacted extension-frame metadata. During a guarded create, a public detach carrying only `sessionId` follows its queued public attach. A queued public-session detach is delivered before its target’s destroy; an unpublished creation is cancelled. Queue overflow fails even the inventory call in progress: reconnect and rediscover, rather than retrying on the same connection. An opaque origin alone does not protect a frame or authorize execution. A cycle, missing placement or unverifiable failed document can prevent content access. Recording stops enrolling workers for a protected recording owner; an ordinary creator cannot override a protected worker's own verdict.

On an ordinary page with a known protected frame, the page lock refuses document content commands and withholds catalog content events, including DOM.documentUpdated and Runtime context notifications from ordinary frames. The lock forwards the catalog subscriptions, flat Target.setAutoAttach and stock emulation writes; a subscription does not unlock the page. A protected top cannot be driven, but a verified ordinary iframe under it can be driven on its own session. An unclassified frame is not a protected frame: it does not hold discovery or blank a name or title. Content still needs proof of the selected document; a read across frames cannot use missing origin evidence.

On a sealed document the guard refuses commands outside the catalog’s sealed allowlist. On a sealed root, and on an ordinary root under a document lock, `Page.getFrameTree` and `Page.getResourceTree` take no parameters (an empty object). The guard measures the page on its private session and applies the slicc-browsers 1.67.1 `frameTree` reply filter. A sealed error root keeps Chrome’s error URL, opaque `securityOrigin` (`://`), frame and loader IDs, no resources and only the failed origin (`unreachableUrl` is empty for an unparseable failure). The private session checks the live root against its own failed-navigation commit; a tree read, a client event or a previous observer’s receipt cannot supply that commit. Other locked roots retain a bare origin or neutral URL and an empty `securityOrigin`. Protected children appear as placeholders. Ordinary descendants retain their own URLs and public resources, but not names set by a sealed parent. Protected resource URLs of every type are dropped. These reads address the page root. A child session's subtree is not a page-root proof. A protected root, non-empty parameters or an unverified frame placement cannot release the tree. A backend error from a projected read returns a refusal, not a CDP diagnostic.

**CLI limit:** Each `playwright-cli` run starts a new private CDP session. On a tab that was already on a sealed error page when the command started, `frames` and other frame or resource tree reads are refused. Running `reload` first does not restore tree reads in a later run if the tab is still sealed. `tab-list` can still list the tab with redacted metadata, and plain `reload` still works. `go-back` to a verified ordinary entry or `goto` to an ordinary HTTP(S) destination can leave the sealed page; once the ordinary document is verified, `frames` works again.

A browser extension's frame, such as a password manager's autofill list, is the exception: the page stays readable and the frame stays out of reach. Screenshots and input work only while every such frame is hidden and none holds the deep active element, including inside closed shadow roots; visibility and focus are rechecked before every command. Otherwise the refusal names `chrome-extension://`. The check-to-dispatch race remains a limit: page code can change visibility or focus between the check and delivery. PDF output and screencasts are refused while an extension frame is present. Snapshots skip it. The check includes frames already loaded in other renderer processes and is repeated before returning content. Unplaced frames fail closed. Screencasts, layer snapshots, headless frame capture and tab mirroring remain unsupported; unadmitted screencast events are stopped and discarded. This client guard does not hold sign-in popups or callbacks: the combined sign-in hold sits in front of it and is proved on the bios link route, so the published guard set's `C7.sign-in-hold.*` vectors skip here as `not-supported:signInHold`.

`snapshot` prints the same tree as `@playwright/cli`: the same role names and refs, with `[active]`, `[cursor=pointer]` and `/url:`. It runs Playwright's own aria snapshot code, taken from `playwright-core` 1.64 (Apache-2.0, Copyright Microsoft Corporation), in an isolated world, in `crates/playwright-cli/src/aria-snapshot.js`. A `/url:` is shown like every other URL (see [URLs in output](#urls-in-output)): a protected origin shows only its origin, and an ordinary URL is printed in full. A cross-origin iframe that runs in its own process is captured through its own flat session, with `f<N>e<M>` refs that `click`, `fill` and the other ref commands drive in that session, and `frames` lists it. A protected, unverified or unknown child frame is never read: `snapshot` refuses a page that contains a protected frame, and `frames` shows a protected child by bare origin only at a renderer node or a verified frame ID and parent for that lifetime. Without either, it omits the protected frame’s line; it does not substitute a target ID for a frame ID. To place a reachable ordinary remote iframe, `frames` privately reads its renderer frame tree, attaching if needed (up to 10 seconds per step). Even without the protected parent's line, an ordinary child stays listed when its own renderer confirms the listed parent frame ID and the withheld parent's placement is unambiguous. In Chrome, where these IDs match, the child’s `parentFrameId` is the Seven frame ID and therefore equals the withheld target ID. `--frame` selects that ordinary remote HTTP(S) child on its own session. Unplaced descendants are omitted, not moved to the page root. Selection does not lift the page content lock. On a locked page, `frames` and navigation do not need to read content to collect a console or request trace; the CLI skips that trace. A timed-out private listing attach holds that iframe and locks its ordinary page on this connection while the iframe remains; a frame or relevant inventory change during listing can refuse the listing rather than return a stale join, and an inventory reply that is not a target inventory refuses it. The refs' nodes are described in pipelined batches of up to 512 `DOM.describeNode` calls (`call_batch` splits anything larger), with page checks before and after each batch, and every batch's check must find the same document as the first batch's. Replies are checked by the page check after their batch, not as they arrive. One 30 s deadline covers a batch's sends and replies. If the page changes before, between or during batches, or a reply fails or is late, the whole call is refused and the snapshot prints nothing.

`eval` calls a function expression (arrow, `function` or async function) and prints its awaited result, like Playwright's evaluate. Other expressions and multi-statement scripts still print their values without being called. `--frame` uses the selected frame's isolated world.

The cookie commands, `cookie-list`, `cookie-get`, `cookie-set`, `cookie-delete` and `cookie-clear`, work like Microsoft's and print ordinary values as they are. Seven's and the vault's cookies, including cookies scoped to a parent domain of a protected host, are never listed, read, set or deleted. Domain arguments are canonicalized before the guard checks them; protected scopes and malformed domains are refused. `cookie-clear` leaves protected cookies, and requests to protected origins are not recorded. Headers containing protected-scope cookies and console lines containing their values are hidden, even on ordinary pages. Response-side `Set-Cookie` for protected scopes through `Fetch.fulfillRequest`, `Fetch.continueResponse` and `Network.continueInterceptedRequest` is refused.

Sign-in origins are ordinary origins: their cookies, storage, requests and lease requests are handled like any other origin's; the bios guard and the Go CLI change separately and may still withhold sign-in cookies for a while. Cookie and Set-Cookie headers are stripped from events, interception and recordings for requests that can carry protected cookies. On every request, associated, blocked and exempted cookies whose cookie or `cookieLine` Domain covers a protected host are dropped. Without a Domain the request host decides, and an entry the guard can't parse is dropped. Protected origins' localStorage, sessionStorage, IndexedDB, Cache Storage and file system are refused to `localstorage-*`, `sessionstorage-*`, `state-save`, `state-load` and the Storage, DOMStorage, IndexedDB, CacheStorage and FileSystem domains, and storage events that name them are dropped. Cookie issues from `Audits.issueAdded` that name a protected origin, or whose origin can't be told, are dropped.

Saved sessions never contain cookie values or value hashes. They retain only cookie names and scopes (domain and path), with Cookie and Set-Cookie header values redacted. `request-headers`, `response-headers` and `request` look up those scopes in the live guarded cookie jar and label any values they show as current jar values, not necessarily what was sent at that time. Removed and protected cookies stay `[redacted]`. A header with no retained scopes can show current cookies applicable to its URL only when that URL cannot share a protected parent-domain cookie. Cookie-bearing console messages may be shown live but are not saved.

The web storage commands, `localstorage-list`, `-get`, `-set`, `-delete` and `-clear` and the same five `sessionstorage-` commands, work like Microsoft's and print ordinary values as they are, with terminal control characters escaped. They run in a fresh isolated world of the tab's main frame through the guarded client, so a tab whose current document is protected, unverified, an error page or opaque is refused. Seven's and the vault's localStorage and sessionStorage are never read or written. `--tab` picks the tab; otherwise the current tab is used.

`state-save [filename]` writes Microsoft's storageState JSON: `cookies` in Playwright's cookie shape and `origins` with each origin's `localStorage`. Without a filename it writes `.playwright-cli/storage-state-<timestamp>.json`. **The file is a credential.** It holds live cookie values, including HttpOnly session cookies, and localStorage, where sites often keep login tokens, so anyone who reads it can sign in as you on those sites. On Unix it is created owner-only (0600). Save to a regular file in a writable directory, not a device such as `/dev/stdout`. Atomic publication replaces a destination symlink with a regular file rather than writing through the link. Keep it out of version control, chat transcripts and shared directories, and delete it when you're done. It never holds seven's or the vault's cookies (parent-domain and partitioned ones included) or their origins, and like Microsoft's it never holds sessionStorage. Deviations: the origins are those of the open ordinary tabs, read in place, not every origin the browser context has visited; a tab the guard can't verify is skipped. An absolute filename prints as given.

`state-load <filename>` checks the whole file before it changes anything. A protected, malformed or non-http(s) cookie scope or origin refuses the file, and so do IndexedDB, OPFS and credential entries, which are not restored. It then clears the ordinary cookies (protected ones stay) and sets the file's cookies. For each origin in the file it opens one temporary background tab, answers the tab's requests to those origins with an empty page through guarded interception, and, as Microsoft does, unregisters that origin's service workers, deletes its IndexedDB databases, clears its localStorage and writes the file's localStorage. The tab is then closed. Deviations: the HTTP cache is not cleared, because that would clear seven's, and origins that are not in the file keep their storage. Errors from these commands go to stderr as `Error: ...` and exit 1.

WebMCP and Browser Annotation API polyfills are owned by [mcpcat](https://github.com/ai-ecoverse/mcpcat). Use `mcpcat serve --webmcp` for page tools. slicc-cdp provides the generic `eval-attach` / `eval-detach` primitive below; consumers supply their scripts and enforce their API semantics. `discover` still reports a page-provided WebMCP API at load time. It does not watch polyfill snapshots.

`dialog-accept [prompt]` and `dialog-dismiss` are bounded live waits: start one before triggering an alert, confirm or prompt. It waits up to five seconds, verifies an observed ordinary main-frame dialog against the browser's current target and navigation history, then answers it. The dialog-only flat session never enables Network or Runtime or reads a renderer frame tree, so it can answer while a click is in flight. Protected, unknown, stale and subframe ownership are refused. A dialog already open before attachment is not answered; the error names the [foreground dialog holder follow-up #529](https://github.com/ai-ecoverse/slicc-cdp/issues/529).

## Signed leases (job adapter required)

`playwright-cli lease request` asks for **one new tab**, not a browser endpoint. A request and its job-local handle are not an approval, a JWT, or proof of identity. The trusted job adapter holds the private key; the owner chooses a browser and paired lease-only link **locally**. Do not put key files, tokens, join URLs or private account data into these commands.

In a job with the capability installed:

```sh
playwright-cli lease request --allow https://billing.example --for 1h
```

Example output (the thumbprint is illustrative):

```text
Request: R1
Lease: L1
Pending owner review.
Copy this line into the owner's terminal to review, not grant:
slicc lease review --to jkt:GcQ_AwlsJJaOnKknp1hXLIo08um7bX0k796qClT9C8s --allow https://billing.example --for 1h
```

Share **only the last line** with the owner in the task conversation. It is built locally from the full public-key thumbprint, requested origin or exact URL and duration; no adapter-supplied shell text or free-text reason is printed. Pasting opens review, not a grant. The owner must check the holder, site, browser, return link and duration. An approved job can act as the signed-in user on that site. URL scope limits what the driver can see and do, not the site's own scripts or network traffic.

```sh
playwright-cli --lease L1 goto https://billing.example
playwright-cli --lease L1 snapshot
playwright-cli --lease L1 fill e12 '1042'
playwright-cli --lease L1 click e13
```

These are the **only** four lease operations. No tab selection, screenshots, eval, storage, coordinates, raw CDP, or ordinary command options. Use `fill e12 -- --literal` for text starting with `-`. A scoped snapshot prints text to stdout; a successful mutation prints `OK`. Scope, time, tab, frame and ref checks belong at the broker, not in a guest process. Availability of each operation depends on broker support. An unavailable action is never sent through another route.

When a known receipt URL is out of scope, skip it or ask explicitly to add **just that exact URL**:

```sh
playwright-cli lease request --from L1 --add https://receipts.example/r/1042 --reason 'Open receipt 1042'
```

The request sends the delta only, with **no** new duration. The original lease is not widened by this command. If the adapter and broker support replacement, use the returned handle (e.g. `L2`) after the owner's separate approval; denial leaves the old scope intact. An initial request takes one `--allow` value and a positive integer duration in `s`, `m` or `h`. A canonical HTTPS origin **without a trailing slash** asks for that origin, as before. Any other value asks for that one exact document: an explicit `/` means the exact root, never the origin. An initial exact URL is limited to a pilot grammar: `https`, a lowercase DNS name of at least two labels and at most 253 bytes, port excluded (labels of letters, digits and inner hyphens; an `xn--` label must be a valid A-label; no trailing dot, no `*`, no IP address, no `localhost` or name under `.localhost`), an optional canonical port other than 443 (`:0` included), and a path of ASCII letters, digits, `-`, `.`, `_`, `~` and `/`, with uppercase `%20` as the only escape. The root `/` and a terminal slash work; empty interior segments (`//`), `.` and `..` segments, any query or fragment (empty ones too) and URLs over 2048 bytes are refused. Malformed or non-canonical spellings fail with `E_ARGUMENT`; that includes numeric host spellings such as `127.1` or `0x7f000001`, which the URL parser rewrites, and URLs over the general 4096-byte limit. Protected sites fail with `E_SCOPE`, and the rest of the grammar, a wildcard host included, with `E_UNSUPPORTED` and `URL not supported in this pilot`, all before anything is sent. The request carries one `{"kind":"exact","url":...}` rule with the literal URL; it is never widened to an origin, and an adapter that answers `E_UNSUPPORTED` gets no second request.

```sh
playwright-cli lease request --allow https://billing.example/Invoice_1042 --for 15m
```

```text
Request: R1
Lease: L1
Pending owner review.
Scope: exact document, https://billing.example/Invoice_1042
This client does not verify which document is read.
Copy this line into the owner's terminal to review, not grant:
slicc lease review --to jkt:GcQ_AwlsJJaOnKknp1hXLIo08um7bX0k796qClT9C8s --allow 'https://billing.example/Invoice_1042' --for 15m
```

The exact URL in the last line is always one single-quoted POSIX shell word. Whether the adapter and broker accept an initial exact rule is up to them. Expansions accept one canonical, unambiguous HTTPS URL, without the pilot grammar; do not include sensitive query parameters. Path-prefix requests, multiple rules, duration changes and automatic renewal are not exposed here.

Errors exit nonzero, with empty stdout and one JSON object on stderr, e.g. `{"lease":"L1","reason":"E_EXPIRED","message":"This lease expired. Request a new lease for owner review."}`. `E_PENDING` means wait for the owner; `E_SCOPE` is not a prompt or consent; `E_REVOKED` means stop. An expiry needs a fresh request. `E_OUTCOME_UNKNOWN` or `"outcome":"unknown"` means a mutation may already have taken effect: do not replay clicks or submissions. The CLI never retries site actions or prints transport error bodies, redirect destinations or backend stack traces.

### Where the lease facade lives

- **WASI:** requires a kernel booted specifically in lease-only mode for the job. Its launcher supplies `SLICC_CDP_LEASE_URL`, exactly `ws://127.0.0.1:9222/slicc/lease/v1/<lowercase-v4-uuid>` inside that kernel's virtual network. This selector is not a credential. The kernel must authenticate the stamped job and route only the two synthetic methods to its trusted adapter. No `/json/version`, `/devtools/browser/...`, runtime query, DNS, or alternate host. A pinned older kernel without the lease facade refuses the request. Do not use host-networked WASI as a substitute for a lease-only kernel.
- **Native Unix:** requires a trusted launcher to pass a fresh connected Unix stream socketpair endpoint as inherited fd **3** and set `SLICC_LEASE_FD=3` for each invocation. The other endpoint belongs exclusively to the job's trusted adapter. The connected descriptor, not the environment variable or lease handle, identifies that channel. No native TCP listener, named/shared guest socket, key file, Windows relay, or launcher/adapter daemon is provided here. A plain native shell cannot use signed leases. The launcher must enforce job isolation and must not also expose unrestricted debugging sockets or ordinary browser credentials to the sandbox.
- Neither mode uses `--cdp`, `SLICC_CDP_URL`, saved sessions, port probing or browser launch. When a lease selector is configured, ordinary commands are refused (except global help/version). This CLI guard is not a sandbox: the adapter and broker must independently validate every message and the job's authority.

Each dispatched lease operation makes one `{id:1,method,params}` call (help and local refusals make none): one WS text message on WASI, one LF-terminated UTF-8 JSON record in each direction on native. `Slicc.leaseRequest` carries `allow:[{kind,url}]`, `ttlSeconds` initially or `lease` on expansion, and optional `reason`. The trusted result includes `request`, `lease` and bare RFC 7638 `jkt`. `Slicc.leaseAction` carries `{lease,op,args}`. Its result contains `{result:{}}` or `{result:{text}}` for `snapshot`. The facade wraps successes in `{id,result}` and errors in `{id,error:{code,message,data:{reason}}}`. No CDP events or multiplexing. Responses are bounded to 128 KiB. No grant, JWT or proof is exchanged with this CLI.

## Finding a browser

`playwright-cli` and `curlwright` share one resolver, `cdp_client::resolve`, so the order, the `--cdp` forms and the messages below are the same for both. `jerk` (ai-ecoverse/slicc-jerk) follows the same contract.

Order (the first step that yields an endpoint wins):

1. `--cdp <value>`.
2. `SLICC_CDP_URL`.
3. `slicc browsers --json`, when `slicc` is on `PATH`: prefer `sevenOpen`, then a slicc profile, then the best tier; loopback `ws://` only. The answer is cached for a few seconds under the user config dir.
4. A live `DevToolsActivePort` under slicc `seven-profiles`, legacy `profiles`, and SLICC six profile dirs: loopback `/json/version` check, the live websocket pathname must match the file, the newest live file wins.
5. The loopback endpoint `playwright-cli` saved for this working directory under the user config dir (`slicc/playwright-cli/sessions/`). `curlwright` reads it and never writes one. A saved endpoint other than a probe-derived one is not re-checked first: if that browser is gone, the command fails (except `playwright-cli open`, which launches) and the error ends with `<endpoint> is the endpoint playwright-cli saved for this directory, and it did not answer. Pass --cdp <port|url> to choose another browser.` An endpoint that came from the port probe is reused only while it answers. A `.playwright-cli/session.json` in the working directory is ignored, and saved state never dials a non-loopback host.
6. The first of `127.0.0.1:9222`-`9229` whose `/json/version` answers (`SLICC_CDP_PORTS` replaces the range in tests, which never dial 9222-9229).

On Windows, step 3 runs no shell and does not implicitly search the working directory; an absolute `PATH` entry that names it is searched like any other. It walks the absolute `PATH` entries in order (a drive path or a full `\\server\share` path; relative, `\dir`, `C:dir` and share-less `\\server` entries are skipped, and a `;` inside double quotes stays in its entry), and the first entry holding `slicc.exe` or `slicc.cmd` decides, `slicc.exe` first. `slicc.exe` runs as it is. `slicc.cmd` is read, never run: only the shim npm writes for `@ai-ecoverse/slicc` in a global prefix or a `node_modules\.bin`, byte for byte, is accepted, and its `bin\slicc.js` then runs under the `node.exe` beside the shim, else the first `node.exe` on `PATH`. Matching npm's wrapper bytes is not authentication of an install: it does not show who wrote the shim or installed the package, and the `bin\slicc.js` and `node.exe` it leads to are used without checking their contents, with the same trust as anything else on `PATH`. Any other `slicc.cmd`, or a shim whose script or `node.exe` is missing, fails the step. `slicc.ps1`, `slicc.bat` and `slicc.com` are ignored. `@ai-ecoverse/sliccy-browser` finds `slicc` the same way.

When nothing is found, `playwright-cli open` launches a browser; `curlwright` and every other `playwright-cli` command exit 1. The wasm builds stop after step 2 and use `127.0.0.1:9222`.

`--cdp` and `SLICC_CDP_URL` take:

| Form | Example | Means |
| --- | --- | --- |
| port | `9333` | `http://localhost:9333/json/version` |
| host, host:port | `localhost`, `127.0.0.1:9333`, `[::1]:9333` | that host's `/json/version`, port 9222 when left out |
| `http://`, `https://` | `http://127.0.0.1:9333` | `/json/version` discovery |
| path-less `ws://`, `wss://` | `ws://127.0.0.1:9333` | `/json/version` discovery |
| `ws://`, `wss://` with a path | `ws://127.0.0.1:9333/devtools/browser/<id>` | dialled as it is; the path is opaque |
| `auto` or empty | `--cdp auto` | skip this step; `--cdp auto` also skips `SLICC_CDP_URL` |

Anything else, `0` included, exits 1 with `unsupported CDP URL "<value>" (expected a port, host:port, ws://, wss://, http://, or https://; use --cdp auto to search for a running browser)`. A misspelt option gets a hint, for example `unknown option --cpd` followed by `Did you mean --cdp?`.

Every form other than a `ws://` or `wss://` URL with a path reads `/json/version` first, and the `webSocketDebuggerUrl` it returns is dialled only if it is `ws://` or `wss://` on this machine (when discovery asked this machine: `localhost`, `127.0.0.0/8`, `::1`, `0.0.0.0`, `::`) or on the same host as an explicit remote endpoint. Anything else is refused before any connection, with `CDP discovery at <url> returned <socket>, a host other than this machine; refusing to dial it`. The port probe skips a port whose reply points elsewhere.

`--verbose` (`curlwright -v` too) prints the endpoint and the step that picked it to stderr as soon as it is chosen, before connecting, so a stalled connection still shows where it went. The endpoint's query values, fragment and credentials always show as `…`, since a CDP URL can carry the token that admits it:

```
* CDP http://127.0.0.1:9222/json/version (via slicc browsers)
```

The step names are `--cdp`, `SLICC_CDP_URL`, `slicc browsers`, `DevToolsActivePort`, `saved endpoint`, `port probe`, `launched browser` (`playwright-cli open` only) and `wasm default`. When nothing is found, the error lists every step and why it was passed over:

```
curlwright: no CDP browser found. Tried, in order:
  --cdp               not given
  SLICC_CDP_URL       not set
  slicc browsers      slicc not on PATH, or it failed
  DevToolsActivePort  no live file under slicc seven-profiles, profiles, or six profiles
  saved endpoint      none for this directory
  port probe          nothing answered on 127.0.0.1:9222-9229
Pass --cdp <port|host:port|ws://...|http://...>, set SLICC_CDP_URL, or start a browser with --remote-debugging-port.
```

## Eval attachment holder

```sh
playwright-cli --cdp <browser-url> -s shim eval-attach shim.js --tab <targetId> [--world main|isolated] [--early]
playwright-cli --cdp <browser-url> -s shim eval-attach shim.js --host '*.example.com'
playwright-cli --cdp <browser-url> -s shim eval-attach shim.js --match '*://*.example.com/app/*' --match 'https://other.example/*'
playwright-cli -s shim eval-detach [attachmentId]
```

`eval-attach <file>` reads a UTF-8 JavaScript body and runs it with a lexical `send(payload)` function. For example, `send({title: document.title})` sends one message. Functions registered by the body can call `send` later. The holder reads the source once and installs it in matching top-frame documents through ordinary guarded `Runtime.evaluate`, pinned to a verified execution context's unique ID and loader. The normal eval gates apply to installation and queue reads, including page and protected-origin checks. The evaluated wrapper also checks the verified URL before executing the body or draining, so a same-document URL race fails closed. Without `--frames`, only top documents receive the script. Repeat `--frames <http(s)-origin>` to include child documents of exactly that origin, at any depth, or use `--frames same-origin` for children sharing the current top document’s origin. Origins allow an optional trailing slash, but no path, query, fragment, credentials or wildcards. Origins are never inferred from page content. After a child frame navigates, the holder installs the script in the new verified document. A protected child or ancestor, including seven, the vault, extensions and error pages, never receives the script. Child refusals retain the top attachment; ordinary page guards can suspend its evaluations while a protected child is present. The holder retains the attachment but does not install the script or drain its queue on a document-locked page. Child frame activity after the tree snapshot does not by itself postpone a root visit. A root change or context clear still does. Recovery checks the committed loader and the same page lock that gates Runtime events: a live sealed child still withholds contexts and evaluations. Waiting for a committed, unlocked root does not spend a context replay attempt. After four unsuccessful replays for one root loader, the holder emits one refusal with `reason: "replay-exhausted"`; a later verified default context can still install. Cross-origin children on WASI or an attested guarded route emit `reason: "cross-origin child tools are unavailable"`.

Choose exactly one scope: `--tab <targetId>`, `--host <exact-host|*.example.com>`, or repeatable `--match <scheme://host/path-glob>`. Host wildcards include the apex and subdomains. Match schemes are `http`, `https`, or `*` (both); hosts are exact, `*`, or `*.example.com`; `*` in the path matches any characters, including `/`. Matching includes the query and ignores the fragment. Ports are ignored; port literals in patterns are rejected. Exact host spelling is lowercase ASCII/punycode. Host/match installation covers HTTP(S) documents. A pattern naming a protected origin is refused before connecting; broad wildcards still pass through the document guard. Matching tabs are discovered through the guarded page list about every 250 ms. A page list that fails without a transport error, or whose reply is not a target inventory, changes nothing: the holder keeps its tabs, their installations and their attempt counts, and adds no tab until a later list. The target list behind `--frames` is handled the same way: such a reply keeps the tab's child attachments and their attempt counts, and that check reaches only the top document. Protected targets hidden by that list are never installed; an explicit tab or a watched target that becomes protected reports a refusal without its URL.

By default installation happens after the holder observes the top frame's default execution context and verifies the frame tree; page scripts may already have run, and events report `early: false`. Add `--early` with any scope and either world to finish the synchronous script body before the first parser-inserted inline head script. The holder arms `Debugger.setInstrumentationBreakpoint` (`beforeScriptExecution`), converts the instrumentation pause to an owned debugger pause, verifies the document through the normal guards, evaluates, then resumes. Async callbacks and promises are not awaited. Only this explicit flag admits caller-supplied pre-script code. No `Page.addScriptToEvaluateOnNewDocument` or `Runtime.addBinding` is used.

With `--early`, existing documents, newly discovered tabs whose first script already ran, missed pauses, documents whose first script does not arrive within one second of context creation (including script-less pages), and documents that cannot be verified within the one-second pause deadline are refused (`reason: "late"` or a guard/context refusal). There is no late fallback for top documents. Children selected by `--frames` always install late with `early: false`, including when `--early` was requested. The existing instrumentation owner only admits its session root; polling discovers OOPIFs after they may have executed scripts. Early child installation would require guard-owned auto-attachment holding new iframe targets with `waitForDebuggerOnStart`, arming instrumentation before release, and verification of each child’s first-script pause. `ready` reports the requested mode, not successful installation or a barrier for every tab: wait for the initial refusal before navigating a watched existing tab. A new matching tab may be discovered too late; subsequent matching navigations are watched while the holder is attached. Server redirects are checked against the committed document, including redirects into protected origins.

For `--world isolated --early`, `Page.createIsolatedWorld` creates the attachment's world while the first main-world script remains paused. Its unique context and document loader are verified before evaluation and resume. A successful `document-ready` with `early: true` guarantees the isolated body finished before that page script; DOM changes are visible to it, while JavaScript globals remain isolated. If world creation or verification cannot complete under the pause, the document is refused.

`--world main` is the default. `--world isolated` uses `Page.createIsolatedWorld`; the page cannot read or forge that world's queue. Main-world messages can be forged or changed by the page. All payloads are untrusted page data. `send` serializes immediately with `JSON.stringify`; non-serializable values follow its usual behavior (including throwing on cycles/BigInt). Each queue holds at most 256 messages of at most 65,536 serialized UTF-16 code units each; excess messages are dropped. The holder drains about every 100 ms, with guarded evaluation and backpressure affecting timing. Relayed serialized messages are additionally limited to 65,536 UTF-8 bytes. Control characters are JSON escaped so every event occupies one stdout line.

Call an attachment’s installed realm with `eval` or `eval-file` in the same CLI session and config directory, using `--tab <top-targetId> --attachment <attachmentId> --frame <frameId> --loader <loaderId>`. Take the identifiers from `document-ready`. For example:

```sh
playwright-cli --cdp <browser-url> -s shim eval-file call.js --tab <top-targetId> --attachment <attachmentId> --frame <frameId> --loader <loaderId>
```

This uses the installation’s unique execution context, including its named isolated world or its main world. It rechecks the frame, loader, URL, origin and every ancestor, and refuses a detached attachment or a changed document. A call does not silently follow a navigation. Ordinary `eval --frame` and `eval-file --frame` keep their existing isolated-world behavior when `--attachment` is absent.

Child `document-ready` and `message` events include `origin`, `parentFrameId`, and `ancestors` in top-to-parent order. Each ancestor has `frameId`, `loaderId`, `origin`, `allow`, `srcOrigin`, `permissionsPolicy`, and `toolsAllowed`; the child’s corresponding policy/delegation fields are on the event itself. `allow` and `srcOrigin` come from the embedding iframe in the verified parent’s isolated world, using verified DOM placement. `permissionsPolicy` is the observed Document response header, including an empty string for an observed absent header; `toolsAllowed` is the browser’s native `tools` Permissions Policy decision. Missing evidence is `null`, including headers from documents loaded before observation. No credentialless header re-fetch is performed by this generic holder. Consumers must deny unknown policy evidence, and may need a navigation after attachment to observe headers on browsers without native policy evidence. Evidence is refreshed for messages and bound to verified document identities; it is a snapshot, so consumers must enforce permissions again when invoking tools.

Generic eval does not enforce WebMCP tool semantics. A consumer such as mcpcat can enforce WebMCP checks using `ancestors[0].origin` for the caller and `exposedTo` matching; explicit requested origins and the child `origin` for provider selection; each document’s `toolsAllowed` and `permissionsPolicy` for policy (unknown denies children); and each child/ancestor’s `allow`, `srcOrigin` and its parent’s origin/header for delegation along the entire chain.

This is a foreground held lease, supported on plain Chrome over `--cdp` and in the kernel WASI build. Keep stdin open with a pipe. Closing stdin or running `eval-detach [attachmentId]` in the same working directory and CLI session stops future installs and message relaying. Already-running scripts and their callbacks remain until their document unloads. There is one holder per CLI session; use distinct `-s` names for independent attachments. An optional ID must match the session's lease. Detach waits for acknowledgement and prints the same final event as the holder. A killed holder's stale lease is reclaimable after five seconds using the same native lock/kernel process-identity checks as HAR.

Stdout is NDJSON with these stable fields. Every event has `event: string` and `attachmentId: string` (an opaque `eval-` identifier). IDs refer to CDP targets, frames, and loaders, not CLI tab indexes.

| `event` | Additional fields and types |
| --- | --- |
| `ready` | `world` (`"main"` or `"isolated"`), `early: boolean`; requested `--early` mode; lease is held and observation is starting, even if no document matches yet |
| `document-ready` | `tab: string`, `frameId: string`, `loaderId: string`, `url: string`, `world` (`"main"` or `"isolated"`), `early: boolean`; true only for a verified pre-script install; the event is emitted only after the script body evaluates successfully; children also carry the placement and policy fields above |
| `refused` | `tab: string`, `frameId: string`, `reason`: `guard`, `unverified-context`, `installation`, `relay`, `late`, `replay-exhausted`, `origin-not-requested` or `cross-origin child tools are unavailable`; non-fatal, no URL or exception text |
| `message` | `tab: string`, `frameId: string`, `loaderId: string`, `payload: JSON value`; attribution is the installation's document; children also carry the placement and policy fields above; the payload is untrusted |
| `stopped` | `reason`: `stdin`, `detach` or `error`; final event before exit |

| Refusal state | Attribution |
| --- | --- |
| Root target check, attach or tree read fails; root is protected or sealed; or the page locks without `--frames` | The guard refusal names the watched tab as `frameId`, without `parentFrameId` or `origin`. A transport error on the root tree read stops the holder instead. |
| Matching ordinary root is locked, with `--frames` | A read can name children from the guarded inventory or projected tree at their original placement; without a nameable child the guard refusal names the tab. If a later locked read is abandoned, the holder can still emit a tab-level guard refusal after naming children. |
| Projected tree omits an extension frame | Neither the omitted ID nor a descendant promoted out of that frame establishes a child refusal at the projected parent. |
| A reached child fails its document or ancestor check | The guard refusal names the child's `frameId` and `parentFrameId`, with `origin: null`. |
| A reached parent is withheld | The parent gets its own child refusal; only verified withheld-origin placement permits traversal to its children. |
| A listed child cannot attach, enable its session or return a matching tree, or exceeds the 256-child cap | The guard refusal uses the listed target ID and parent frame ID, with `origin: null`. |
| Other document refusals | `frameId` names the document's frame; only children carry `parentFrameId` and `origin`. |
| Context verification or replay fails | `unverified-context` includes `site`; failed world creation and failed isolated-world tree reads also include `cause` and `frame`; `replay-exhausted` is root-only, once per loader. |

| Consecutive root checks on one tab | `refused` events |
| --- | --- |
| Same loader twice, or a loader and an unidentified guard block in either order | One `guard` event; the holder keeps the known loader. |
| Two different guard-refused loaders, even with unidentified checks between them | One `guard` event per document. |
| Guard refusals without a loader | One `guard` event while the block is continuous; these checks alone cannot distinguish navigations. |
| A `late` refusal followed by a guard refusal | The holder reports both events. |

A different root loader ends the previous document’s block, even without an install. When the blocked loader was unknown, a locked tree or a refused root with a loader supplies it, and an unrestricted open root ends the block. Other document refusals still suppress a repeated marker per tab for roots and per tab and frame ID for children. A successful install clears the last refusal for its key.

While the holder stays attached to a document's target, an installation that reaches the page runs at most once for that document. A title alone never hides an HTTP(S) tab from the page list, so a tab retitled to a browser-UI name such as `Omnibox Popup` keeps its installation. With `--host` or `--match`, a tab the page list stops showing for another reason, such as becoming protected, is treated as new when it returns, and its current document can receive the script again. If a dispatched installation is refused or its synchronous script body throws, the holder reports `refused`. Some failures before dispatch are not reported while the document has attempts left, at most four per document during that attachment; the holder tries the same document again on a later check. These are a guard refusal of the installation before it is sent or of the frame tree read that verifies an isolated world, in any document, including the first document of a tab and child-frame documents; a refused isolated world creation in the first document of a tab or in a child frame while the page's frames are changing, at most three attempts; and, in a top document after a navigation, any refused world creation or a created world whose context is not reported. With `--early`, none of these failures is retried in the first top document the holder checks in a tab: the holder reports `refused` and releases its pause. Navigation supplies a new context and can be installed normally. A closed connection, an overflowing event queue or exhausted message IDs at any step terminate the holder with `stopped`/`error` and a nonzero exit. So does a WebSocket error (such as an unexpected binary or unknown frame) while reading either target list or waiting for events. A non-JSON text message fails a pending CDP call; if the page list or the `--frames` target list is pending, the holder stops with the same error outcome. A transport error on the root tree read, including a non-JSON reply, also stops the holder with `stopped`/`error` and a nonzero exit. Each installation records an `eval` action with `--intent`/`SLICC_INTENT`; the long-running holder itself is not a page action.

## Foreground dialog holder

Start `playwright-cli --cdp "$CDP" -s "$SESSION" dialog-hold --tab "$TAB"` before triggering dialogs, keep its stdin open, and wait for its newline JSON `ready` event. This uses the same selected session and user config directory as other commands; there is no daemon or mailbox relay, and no prompt text is saved. Standalone `dialog-accept` and `dialog-dismiss` remain unchanged and do not relay into the holder.

The holder retains its observing CDP session. A `dialog-opened` event supplies `dialogId`; answer that observed dialog by writing one JSON line to the holder's stdin:

```jsonl
{"id":1,"dialogId":7,"command":"dialog-accept","promptText":"Lars"}
{"id":2,"dialogId":8,"command":"dialog-dismiss"}
```

`id` and `dialogId` are unsigned integers. Each request gets a reply event correlated by `id`: `handled`, `no-dialog`, `stale-dialog`, `dialog-refused` or `invalid-request`. A request with no observed open dialog gets `no-dialog`; dialogs opened before this holder attached are still unanswerable. `dialog-closed` revokes the observed ID. Only current verified ordinary main-frame ownership can be answered; protected, unknown, opaque, stale or subframe ownership stays refused. Closing stdin emits `stopped` and detaches.

`ready` contains `target`, `loaderId`, `loaderIdSource` and `status`. The initial `loaderId` can be null (`unavailable`, `observing`): the holder never invents one or queries a frozen renderer. A verified ordinary main-frame `frameNavigated` event supplies the loader ID in `document-ready` (`frame-navigated`, `document-verified`). Dialog ownership is independently reverified before every answer; a loader ID is not permission to handle a dialog. No dialog message, URL or prompt answer is echoed in events.

`resize`, `keydown`, `keyup`, `mousemove`, `mousedown`, `mouseup`, `mousewheel` and `drop` take Microsoft's arguments, print its `### Ran Playwright code` lines and send Playwright's key definitions, buttons, coordinates and modifier masks. The deliberate differences:
- Every command is its own process, so the pointer position, held buttons and held keys are saved per tab in the session, and the next command continues from them as Playwright's `page.mouse` and `page.keyboard` do. Modifiers held with `keydown` apply to later key and mouse events. On a macOS browser `keydown` sends Playwright's editing commands; `ControlOrMeta` follows the browser's platform rather than the CLI's.
- Mouse commands first hit-test the whole pixels around the point with `DOM.getNodeForLocation`, resolve the ordinary frame under that point (including nested and out-of-process frames), and arm the landing check in that frame. `keydown` and `keyup` do the same for the focused frame. On a tab that holds a protected frame, input by coordinates or focus cannot be attributed to one frame and is refused wherever the point or focus is. Unverified or unresolvable frames, and closed shadow roots, stay refused.
- A native HTML drag that `mousedown` and `mousemove` start is not intercepted. `Input.setInterceptDrags` is a persistent capability the guard refuses, and an intercepted drag could not span separate commands. `drag` and `drop` cover element-to-element and external drops.
- `resize` sets the window with `Browser.setWindowBounds`, adding the measured difference between the window and the viewport, so the viewport becomes `<w>` by `<h>` and stays that size after the command exits. `Emulation.setDeviceMetricsOverride` is not used because Chrome clears it when the command's session detaches. Sizes must be whole numbers from 1 to 16384, and the window, viewport plus the browser's frame, must stay within 16384 by 16384. The guard admits only a width and height for the window of the session's own tab, and refuses a blocked session, a tab Chrome does not list as an ordinary page, a protected tab, and a tab whose own document holds a protected, unverified or unplaceable frame. A background tab, such as one `open` made, keeps its old viewport until it is in front, so resize brings it to the front, sets the window, waits until the tab's `innerWidth`/`innerHeight` reach the size, and switches back to the tab that was in front; when that tab can't be switched back to and the viewport stays as it was, resize fails and suggests `tab-select <index> --foreground`. `screenshot` captures first, as before. Only when that capture fails with `Page.captureScreenshot timed out` (after the default 30 seconds) and the tab is hidden does it bring the tab to the front, capture again and switch back the same way; if the tab that was in front can't be brought back, the screenshot is not saved. Other tabs in that window, seven's and the vault's included, don't stop it. The resize does reach them: it changes their layout size and `window.innerWidth`/`innerHeight` and fires `resize` events in every tab sharing the window, seven's included, as dragging the window edge would, but it returns nothing from them.
- `drop` dispatches synthetic `dragenter`, `dragover` and `drop` events in the page, as Microsoft's does, rather than `Input.dispatchDragEvent`, whose file list makes the browser read paths itself. The CLI reads only the regular files named with `--path`, resolved against the working directory, refuses directories and other non-regular files, and caps them at 25 MiB in total. The wasm build reads the kernel's files with the same code. The printed locator is `locator('aria-ref=<ref>')`, not Playwright's generated one, only snapshot refs are accepted as targets, and MIME types come from a short built-in table.
- Chrome never acknowledges `Input.dispatchMouseEvent` `mouseWheel` in a background tab, and Playwright's pages are always visible. In a visible tab `mousewheel` sends the trusted wheel event. In a background tab it scrolls in place, without bringing the tab forward: from an isolated world it dispatches a cancelable, untrusted `WheelEvent` at the point to the element under it, and unless the page cancels that event, it scrolls the nearest ancestor that can scroll in each axis, or the page. Browser-level wheel effects such as Ctrl zoom, smooth scrolling and overscroll do not happen there. Only if that cannot run does `mousewheel` bring the tab to the front, send the trusted wheel and switch back, the same way as the other input commands (see [Input on background tabs](#input-on-background-tabs)). Otherwise it is refused and names `tab-select <index> --foreground`. `Input.synthesizeScrollGesture` is driven by the begin-frames a background tab does not get, and `Emulation.setFocusEmulationEnabled` and `Page.setWebLifecycleState` do not make a tab visible and are persistent capabilities the guard refuses, so none of them is used.
- Errors go to stderr without the `### Error` heading, as for the other commands.
- `--` ends the options, so `mousewheel -- 0 -100` scrolls up.

### Input on background tabs

Headed Chrome doesn't deliver trusted input to a tab it isn't showing, and playwright-cli's tabs usually stay in the background next to seven's. So `click`, `dblclick`, `hover`, `type` and `press` check from an isolated world which events reached the page. If Chrome dropped them, the same events are dispatched in place to the element under the point, or to the focused element, without bringing the tab forward. The page then sees them with `isTrusted: false`: there is no user activation, `:hover` doesn't change, and `click` is dispatched just after the command returns, so a dialog it opens doesn't block it. `type` needs a focused editable element. `press` handles printable keys, `Enter`, `Escape`, `Backspace`, `Delete` and the modifier keys in place.

`drag`, `mousemove`, `mousedown`, `mouseup`, `keydown` and `keyup` take the same path. A `drag` counts as arrived only when both its press and its release did; if only part of it arrived, it is finished in place from the first missing step. In place, the mouse commands dispatch pointer and mouse events with the held buttons and modifiers, `pointerover`/`pointerout` and `mouseenter`/`mouseleave` as the element under the pointer changes from the saved position, focus on `mousedown`, and on `mouseup` a `click` (`auxclick` for other buttons) on the nearest common ancestor of the element under the press point and the one under the release, just after the command returns. A `mouseup` after a `mousedown` that was dispatched in place is dispatched in place too, without Chrome's release, since Chrome never saw the press and would send no click. `drag` does that for its whole move, press, move and release. `keydown` dispatches only `keydown`, with `keypress` and the default action of `press`, and `keyup` only `keyup`. Modifier keys and `Escape` get no `keypress` and no default action. A key `press` can't handle, `keyup` of Space on a button or link, a `drag` from or to a ref inside a frame, and a point with no element take the front-and-back path below, the last without the arrival check, since no element is there to see it. Each refuses rather than reports success when it can't be brought forward.

Only when that can't work (another key, focus inside a frame, or nothing at the point) does it bring the tab to the front, send the input again, check that it arrived and switch back to the tab that was in front. The guard does the switching. It reads which tab is visible from isolated worlds of the ordinary tabs in the window, and switches back to seven's tab only when no ordinary tab there was visible and seven's is the one protected tab in that window. A tab alone in its window is brought forward with nothing to switch back. It refuses, so that no tab is activated, when the vault, another protected or unknown tab could have been in front, when a protected tab is in another window, or when the window is minimized. The error names `tab-select --foreground`. Input that still doesn't arrive fails with an error rather than reporting success.

## Page tools

`generate-locator`, `highlight` and `network-state-set` take Microsoft's arguments and options and print its output and exit codes. `eval-file` and `fetch` are SLICC-only. Where they differ from Microsoft's, or from SLICC's own handlers:
- `generate-locator <ref>` runs Playwright's own selector generator and `asLocator` from the `playwright-core` 1.64 injected script (Apache-2.0, Copyright Microsoft Corporation), vendored in `crates/playwright-cli/vendor/playwright-injected.js.txt` with upstream's license header and its `LICENSE` and `NOTICE` beside it, in an isolated world of the element's frame, so it prints the same `getByRole(…)`, `getByTestId(…)` or `.nth(…)` locator. A ref in an iframe gets the iframe's locator and `.contentFrame()` in front. A frame nested inside an out-of-process iframe is refused instead.
- `highlight <ref>` prints `Highlighted locator('aria-ref=e5')` like upstream. The overlay is SLICC's: an `x-slicc-highlight` element in the top layer, with an open shadow root and one box per element, that follows the element while its isolated world lives. It shows no locator tooltip. `--style` is appended to the box's inline style. `--hide <ref>` removes that element's box, and `--hide` alone removes every overlay in the tab's frames that the guard admits.
- `network-state-set offline|online` is saved with the session, like routes, because each command runs in its own process. While offline, every later command that attaches to a tab first sends Playwright's `Network.emulateNetworkConditions` with `offline: true`, latency 0 and unlimited throughput, and the setting ends when that command detaches. Out-of-process iframes and workers keep their network. The guard admits only that exact shape, only on an ordinary page session, and never on seven's, the vault's or an unknown target. It does not change guard interception. Upstream's `--tab` is not accepted, as upstream has none.
- The vendored script is `injectedScriptSource` from `playwright-core@1.64.0-alpha-1790635538000` (`lib/coreBundle.js`), minified with `esbuild@0.25.10`. `node scripts/vendor-playwright-injected.mjs [version]` downloads that package with `npm pack`, extracts and minifies the source the same way, and rewrites the file, `LICENSE` and `NOTICE`; with the default version it reproduces the committed bytes. The `.txt` extension keeps the license header out of the no-comment lint, and the file is only embedded with `include_str!`.
- These ref commands take snapshot refs only, not selectors, like `click`. Errors go to stderr; upstream prints them on stdout under `### Error`, except for `highlight` with neither a ref nor `--hide`, which prints upstream's error.
- `eval-file <path> [--tab] [--frame] [--output|--filename <file>]` reads only the file you name, up to 16 MiB of UTF-8, and evaluates it through `eval`'s guarded path: a function expression is called, and top-level `await` and `return` work. `--output` prints `Result saved to <file> (<n> KB)`.
- `fetch <url> [--method <method>] [--tab]` runs `fetch()` in the tab, so the tab's cookies, origin and CORS rules apply. It is not SLICC's proxied fetch and has no `--discover`. A relative URL is resolved against the document. Only http and https are fetched. A protected destination is refused before connecting and again after it is resolved. Every request uses `redirect: 'manual'`: ordinary redirect Locations must be unambiguously correlated to that request in admitted CDP Network events and pass the guard before the next hop is sent. Missing or ambiguous redirect metadata fails closed, and at most 20 redirects are followed. POST becomes GET on 301/302, and 303 becomes GET except for HEAD; 307/308 preserve the method. The body is never read. It prints JSON with `url`, `status`, `redirected`, the `links` from the final `Link` header (one entry per `rel`, protected targets dropped) and the SLICC `upskill` link as `handoff`, and exits 1 on non-2xx responses or with an `error` when the request fails. The guard redacts SLICC's `handoff` relation, which names seven's origin, so it is listed only as that origin and never reported as a handoff.

## URLs in output

`playwright-cli` and `curlwright` print an ordinary page's URL in full, query and fragment included, as `@playwright/cli` does. Two parts are always hidden: `user:password@` credentials show as `…:…@`, and a protected origin shows only its origin. There is no flag to turn this off. An earlier `--full-urls` was removed; it is now an unknown option.

To hide values you name, use `redactUrlParams` as `@playwright/cli` does. Every `name=value` in printed text that follows `?`, `&` or `#` and whose name matches a listed one, ignoring case, prints as `name=<redacted>`. This is a convenience, not a security feature: `eval` still reads the page's URL. The list comes from, in order, with later sources replacing earlier ones:

1. `~/.playwright/cli.config.json`.
2. The config file: `--config <path>` (a global option, relative to the working directory), else `.playwright/cli.config.json` in the working directory if it exists, else `PLAYWRIGHT_MCP_CONFIG`. `curlwright` has no `--config`, since curl's is a different option, but reads the other two.
3. `PLAYWRIGHT_MCP_REDACT_URL_PARAMS`, a comma-separated list such as `code,state`.

```json
{ "redactUrlParams": ["code", "id_token", "access_token"] }
```

A file ending in `.ini` takes `redactUrlParams[]=code` lines. Only `redactUrlParams` is read; every other setting in the file is ignored. A config file that can't be read or parsed stops the command with an error: exit 1 from `playwright-cli`, exit 2 from `curlwright`. The list applies to what the command prints: `playwright-cli`'s output, including the JSON events of its holders and the warnings they print to stderr, and `curlwright`'s stderr, `-i` headers and `-w` output. `discover`'s sinks get the same replacement as its printed output: the event JSON and `SLICC_DISCOVER_*` variables that an `--exec` command receives, and the discovery files `--lick` writes, whose names stay the same. Response bodies and other files a command writes are left as they are.

## Intent

Every `playwright-cli` command, and `curlwright`, takes `--intent "<text>"` or `--intent=<text>`: what the command is for, in a few words, such as `--intent "Filling the order form"`. Without the flag it uses `SLICC_INTENT`, which slicc-agent sets for trusted bash calls. The flag always wins, and `--intent=` turns an inherited intent off. Neither is required, and a command without an intent works as before. The text is cleaned, never refused: control and format characters (bidi overrides and isolates, zero-width characters, the byte order mark, soft hyphens, tag characters, variation selectors) are removed, whitespace, including line and paragraph separators, collapses to single spaces, and the result is cut to 120 characters. The intent is never parsed, evaluated or printed, and nothing intent-related is ever sent into a page. It goes only into the `Slicc.action` notification, a JavaScript line comment in a recording, a HAR `comment` string and a ledger file.

The cleaned intent is the `intent` field of the `Slicc.action` start notification, next to `kind`, `tab`, `target` and `agent`. slicc-bios turns these notifications into the Browser panel's recent actions. The end notification doesn't repeat it. Only commands that send `Slicc.action` carry it: `open`, `tab-new`, `goto`, `navigate`, `close`, `tab-close`, `tab-select`, `snapshot`, `screenshot`, `eval`, `click`, `fill`, `type` and `press` in playwright-cli, and every curlwright request.

For recordings and HAR, each page command with an intent (`open`, `tab-new`, `goto`, `navigate`, `go-back`, `go-forward`, `reload`, `click`, `dblclick`, `fill`, `type`, `press`, `keydown`, `keyup`, `hover`, `select`, `check`, `uncheck`, `upload`, `drag`, `drop`, the `mouse*` commands, `eval`, `eval-file`, `snapshot`, `screenshot`, `pdf`, `resize`, `highlight`, `generate-locator`, and `fetch`) writes its tab, intent, start and end to a 0600 file in `<user-config>/slicc/playwright-cli/intents/` once it knows its tab, and again when it ends. A page command without an intent writes an entry with no intent only when a command with one is still running on its tab or ended less than a second before, which closes that command's window. The next write deletes files older than ten minutes. The ledger is keyed by tab, so it is shared by every session and working directory on this machine, but the host CLI and the kernel have separate file systems and don't see each other's.

`recording-stop`, and the holder's `stopped` event, put the intent of the command that caused an action in a `// <intent>` line above it. Consecutive actions with the same intent share one comment. The recorder stamps each action with the time its event fired, from its isolated world, and the holder matches it against the ledger for its tab when it stops.

A `har-start` or `record` holder sets an entry's HAR `comment` to the intent of the command that caused the request, matched by the request's `startedDateTime` (Chrome's `wallTime`) against the ledger for the holder's tab. The request belongs to the latest command on that tab that had started and was still running, with a command that died counted as running for 60 s. Failing that, it belongs to the last command that had started, if the request came less than 1 s after that command ended. Commands that overlap with different intents, and a later command without an intent, leave the comment out. Entries are matched at each checkpoint and on stop. This is attribution by time, not cause: a page timer, a poll or another client's request inside the window gets the intent too, and a request a command set off more than a second after it ended gets none. Both times come from this machine's clock, so a browser on another machine shifts the window by its clock skew.

## Regenerating the Playwright injected script

From the repository root, run:

```sh
node scripts/vendor-playwright-injected.mjs 1.64.0-alpha-1790635538000
git diff -- crates/playwright-cli/vendor
npm run lint
```

The pinned package and `esbuild@0.25.10` produce the committed bytes. Keep the upstream copyright and Apache-2.0 header, `LICENSE` and `NOTICE` together when updating. If changing the source version, update the script's default version and this README, then run the native and kernel `page-tools.test.mjs` locator regressions in CI.

## Recording

`recording-start` and `recording-stop` are Microsoft's user-action recording commands. `record` and `stop-recording` are SLICC HAR aliases, not aliases for these commands. Microsoft keeps the browser in a daemon, so its `recording-start` returns at once. There is no daemon here: `recording-start` is a foreground holder, like `eval-attach`. It records until its stdin closes or `recording-stop` runs in another terminal with the same session.

```sh
playwright-cli recording-start --tab <targetId>
playwright-cli recording-stop
```

The holder prints one JSON event per line: `ready` with the tab and `loaderId`, `paused` and `resumed` around documents it may not record, and `stopped` with a `reason` (`stdin`, `stop`, `closed` or `refused`) and the recorded `actions`. `recording-stop` prints Microsoft's result: `### Result`, `Recording stopped. Recorded actions:` and the actions in a `js` code block, or `Recording stopped. No actions were recorded.` Without a running holder it prints Microsoft's `Error: No recording in progress, use browser_start_recording to start one.` on stderr and exits 1. A second `recording-start` while one runs prints `Error: Recording is already in progress.` and exits 1.

The recorder writes Playwright code for trusted clicks, double clicks, right and middle clicks, fills, key presses, checks, selects and file choices in the main frame. A new document is recorded as `page.goto` unless a click, press or fill came less than five seconds before it. Locators prefer a test id, then role and accessible name (from Playwright's aria code in `aria-snapshot.js`), placeholder, label, text, role alone, a stable id, and finally `nth` or a CSS path.

The recorder runs in an isolated world that the guarded client installs only after the guard has verified the current main-frame document, and its events are read through guarded `Runtime.evaluate` calls pinned to that context. It uses no binding, init script, screencast or tracing. When the holder stops it removes the recorder's listeners, each start replaces any earlier recorder on that document, and a recorder that nobody drains for five seconds drops what it sees, so input between recordings is never captured. Nothing is installed in or read from seven's, the vault's, protected, unverified or unknown documents: capture pauses on an unverified document, and recording stops with `reason: "refused"` and exit 1 when the tab turns protected. Actions recorded before that stay available to `recording-stop`. Frames are not recorded, so a protected iframe is never read. A `goto` URL is shown like every other URL; see [URLs in output](#urls-in-output). The holder keeps the actions in memory; when it stops for `recording-stop`, a closed tab or a refusal, the result waits in a 0600 file next to the saved session until `recording-stop` reads and deletes it.

Deliberate differences from Microsoft's recorder:
- `recording-start` holds the terminal and prints JSON events instead of `### Result` and returning.
- `recording-stop` prints no `### Page` or `### Snapshot` section, like the other commands here.
- Only the selected tab's main frame is recorded: no iframes, popups (`page1`), dialog, download or popup signals, and no assertions.
- Events are observed, not intercepted: there is no recorder overlay, and the locator generator is a smaller version of Playwright's.
- The code is always JavaScript; the `codegen` language setting does not exist here.
- Actions caused by a command with an intent carry it as a comment; see [Intent](#intent).
- `--tab <targetId>` picks the tab. SLICC's `record [url] [--filter=<pattern>]...` and `stop-recording [recordingId]` record HAR traffic instead, as described below. They do not record user actions.

### HAR recording (SLICC extension)

```sh
playwright-cli -s capture har-start --tab <targetId> --url-filter '**/api/**' --content omit --mode full traffic.har
playwright-cli -s capture har-stop
```

`har-start [--tab <id>] [--filter <pattern>]... [--filter-header <name>]... [--content omit|embed] [--mode full|minimal] [--include-credentials] [--receive-limit-mib <n>] <file>` is a foreground holder, not a daemon. Keep stdin open; stdin EOF or `har-stop` in another terminal with the same working directory and session ends it. JSON events (`ready`, `paused`, `resumed`, `checkpoint`, `stopped`) include `recordingId`, the tab, output path and entry count. HAR 1.2 is atomically checkpointed on main-frame navigation and written on stop, for Chrome DevTools and Playwright `routeFromHAR`. The snapshots are cumulative; the supplied file is replaced atomically, not appended. Native Unix creates the archive with mode 0600, WASI requests mode 0600 where supported, and Windows uses the platform’s default file security. Existing output directories and their parents keep their permissions. Session control files remain in the private config directory. A killed holder's stale lease is reclaimed automatically after five seconds; an active holder's lease is never removed by a regular stop command. Lease ownership is verified independently of heartbeat age using a held native file lock or the kernel process's PID, start time and boot identity, so a starved background job is not mistaken for a dead holder. Terminal results are published once in a recording-specific completion file; har-stop waits for that acknowledgement instead of reading a longer terminal JSON value through a cached heartbeat-file snapshot. A `har-start` or `record` recording has no request cap and no lifetime receive limit by default. Its own browser connection accepts at most 12 MiB per WebSocket message, with or without `--receive-limit-mib`. `--receive-limit-mib <n>` on `har-start` or `record` sets a lifetime receive limit for the recording: the recording ends before it accepts a frame that would exceed `n` MiB in total or floor(150,000 × `n` / 128) messages (1,171 at 1 and 300,000 at 256), so a recording exactly at a total is still alive; without the option there is no lifetime limit. The limit is shared by the recording's WebSocket connections, including a reconnect, and counts their framed input, not HTTP discovery, upgrade headers or TLS. `n` is a whole number of MiB written in ASCII digits with no leading zero, from 1 to 1048576 (1 TiB); any other value is refused before the recording starts with `har-start: --receive-limit-mib must be a whole number of MiB from 1 to 1048576`. The option may be given at most once; a second one is refused before the recording starts with `har-start: --receive-limit-mib may be given at most once`. Memory grows with what is recorded. In a fake-protocol run with 1 KiB payloads, peak holder RSS was about 2.6 times the 128 MiB receive budget. In a run mixing 64-byte and 4 MiB payloads, it was about 3.1 times the bytes forwarded to the holder. These measurements are not an upper bound. For long recordings, set `--receive-limit-mib` or stop the recording periodically. The limits are charged on received WebSocket frames: the byte total counts every frame's header and payload bytes, including continuation and control frames; the 12 MiB counts one message's payload summed over its fragments; the message count counts data messages. A frame is charged from its header before its payload is read, so a continuation or control frame can be the frame that reaches a limit. Frames are checked for admission from their header; bytes that the WebSocket upgrade or the TLS layer already holds may never reach this check because the framed reader never consumes them. When a frame would exceed one of the limits, the holder does not read its payload, closes the connection at once and opens no new connection. What follows depends on when the breach is found. Before `ready`, a breach found at a setup step (listing targets, the new tab in `record`, attaching, or the setup frame tree read) makes `har-start` or `record` exit 1 with the receive-limit error as the error and no guard notice appended (output printed earlier, such as `--verbose` lines, stays), and write no `ready` event, archive or completion file. If another failure before the `ready` line (an unusable archive path, a lease that cannot be claimed, a failed first checkpoint or holder start) is followed by a breach read during the holder's explicit cleanup of that failure, before it returns its result, the command exits 1 with the receive-limit error in place of that failure, and files the failure left behind are not removed; a failure while writing the `ready` line is reported as it is, and under WASI a line saying the session state could not be saved can follow the error. After `ready` and before publication, including catch-up and private-session retirement, the recording ends with reason `receive-limit` and one warning on stderr that names the limit reached and its value, such as `har-start: the recording ended because the browser connection reached its receive limit (256 MiB)`; that reason takes precedence over `closed`, `stop` and `stdin`. The final checkpoint then saves the entries already recorded and the `stopped` event and the completion file carry that entry count; if that save fails, the error is reported in their `error` field and the count stays at the last saved checkpoint (when capture and save both fail, the capture error is the one reported), and if the completion file cannot be written there is no completion file; the completion file is stored before the `stopped` event is written, so each can fail without the other. The holder starts one five-second deadline when it decides to end the recording; a receive-limit breach starts it immediately. `har-stop` waits up to 10 seconds for the acknowledgement. The holder looks at the stop request between setup steps and, after `ready`, once per loop iteration after the pass that handles incoming events; a browser call or setup step in progress is not interrupted, each call has its own timeout of up to 30 seconds and more than one can run before the holder looks at the request, so `har-stop` may report that the holder did not answer while the holder still ends and publishes. The five-second deadline starts when the holder decides to end. A call that observes target destruction before the holder decides to end keeps its own timeout. The deadline covers catch-up (including optional body reads), disabling worker auto-attach, detaching the recording session and retiring private sessions. A body withheld by that deadline leaves a metadata-only entry with `"_embed":"withheld"`. When reattaching, the HAR holder closes the connection it replaces rather than retiring its private sessions. The holder maps the observed ending and checks for destruction of the recording target during catch-up, closes its connection, applies the receive-limit reason, then writes the final checkpoint and publishes. Only if the deadline expires do the completion file and the `stopped` event carry `"teardown":"forced"`. Nothing reads from the browser after publication. A page can therefore end a recording with one message above 12 MiB, or, when `--receive-limit-mib` is set, by flooding the browser connection, for example with console output. The WebSocket upgrade response head of this connection is limited to 64 KiB including its blank line, and the TLS handshake for `wss` and the response head must arrive within 10 seconds of the TCP connection: the deadline is checked before every socket read and each socket read timeout is clamped to the time left, also under the TLS layer. A response with Transfer-Encoding, Sec-WebSocket-Extensions, more than one Content-Length or a Content-Length other than 0 is refused. Other commands have no receive limit.

A stop observed before `ready` publishes `stopped` without `ready` and with `checkpointWritten:false`; stdin EOF before `ready` is acted on right after `ready` as before. For `har-start`, `stopped` names the resolved tab, the requested `--tab` if resolution has not finished, or `null` if neither is known. For `record`, it names the created tab if known, otherwise `null`.

If a periodic page check fails or reads any events, the holder processes the events it has already received before applying the result. The holder retries if it handles a main-frame navigation in that pass or if another page check in the pass disagrees with the periodic result: one succeeds and the other fails, or both succeed but their frame IDs or loader IDs differ. Traffic that verifies the same frame and loader does not trigger a retry. After four consecutive stale rounds the holder writes the archive without emitting a checkpoint event and pauses recording; a later fresh, successful check can resume it.

#### What a recording contains and how to filter

Current behaviour: an entry records request and response URLs and headers, subject to the omissions below. A hop to or from a sign-in origin is recorded like any other hop, with its URL, `queryString`, Location and `redirectURL`.

HAR keeps the URL and records an empty `queryString` when it contains more than 512 query pairs.
The stdout events print the recorded path and tab as they are. The entry count in events is the count written at the last checkpoint.
When `har-stop` acknowledges a stopped result with a string `error` member, it prints the stopped JSON with that `error` member on stdout and the error on stderr, and exits 1. A failed first archive write leaves no stopped result; a later `har-stop` then reports that no recording is in progress, exits 1 and prints nothing on stdout.

Entries a command with an intent caused carry it in `comment`; see [Intent](#intent). Bodies, including request post data, are omitted by default. `--content embed` enables body capture only while the current document and response are verified ordinary. On a platform where private output cannot be verified, such as Windows, `--content embed` records metadata only. One warning then goes to the stderr of the invoking process before `ready`. That `ready` event on stdout then carries `"embed":"withheld"`. `--mode minimal` uses zero replay timings; `full` retains capture duration. Cookie, Set-Cookie, Authorization and Proxy-Authorization headers are stripped and cookies arrays are empty by default. `--include-credentials` permits ordinary credential headers; it never admits protected traffic. Protected or unclassifiable URLs, protected schemes and their redirect hops are excluded. An ordinary redirect response into a protected destination can remain as its own entry with redirect carriers redacted by the guard; no destination entry or body is retained. Capture pauses on protected or unknown documents and reattaches only after a fresh guarded verification of an ordinary page. Each admitted request retains its issuing document URL and loader. Completed ordinary metadata survives a later navigation, but body reads still require the current document to verify. Paused fetches and child-document traffic are never retained. An ordinary main-document request that starts while paused is quarantined with its redirect hops, even when it finishes loading before its commit. It enters the HAR only after its issuing loader verifies as the current ordinary document; a commit of any other document discards it.

On both commands, repeat `--filter <pattern>` to select requests. A Playwright-style glob matches the whole request URL. A bare origin (scheme, host and optional port, with no path, query or fragment) matches every URL of that origin; host case and default ports are normalized. Prefix a pattern with `!` to exclude matches; use `\!` for a literal leading bang. An exclude always wins. With includes, at least one must match; with only excludes, all other ordinary requests remain eligible. Each redirect hop is tested separately, before body reads. An excluded request's URL can still appear in other entries, for example as the previous hop's Location header and redirectURL. Filtered request IDs still count toward the request limit. On `har-start`, `--url-filter <glob>` is an alias for an include pattern.

Use `--filter-header <name>` to remove a field from both header lists, regardless of case, even with `--include-credentials`. This does not remove values from other HAR fields. The limits are 64 URL patterns total, each at most 1,024 bytes including a leading `!`, and 64 HTTP token header names, each at most 256 bytes. Empty or invalid globs and patterns containing `;`, `=>` or `function` are refused before recording starts. A literal semicolon cannot be expressed.

```sh
playwright-cli har-start traffic.har --filter '!**/analytics/**' --filter 'https://api.example.test/**'
playwright-cli record https://example.test --filter '!https://tracker.example' --filter-header x-api-key
```

For the slicc6 skill:

```sh
playwright-cli -s capture record https://example.com --filter='**/api/**'
playwright-cli -s capture stop-recording <recordingId>
```

`record [url] [--filter=<pattern>]... [--filter-header <name>]... [--content omit|embed] [--mode full|minimal] [--include-credentials] [--receive-limit-mib <n>]` opens a new tab (default `about:blank`), attaches before navigating, and writes `<user-config>/slicc/playwright-cli/recordings/<recordingId>/recording.har` beside saved sessions (for example `~/Library/Application Support/slicc/…` on macOS or `~/.config/slicc/…` on Linux). Its JSON `ready` event prints the recordingId and path. `stop-recording [recordingId]` aliases `har-stop`; an optional ID must belong to the same session. The Microsoft action commands remain `recording-start` and `recording-stop`.
- Microsoft's `video-*` and `tracing-*` commands are not offered: `Page.startScreencast` and `Tracing.start` keep capturing across navigations, including into protected documents, and the guard refuses both.

## Develop

```sh
npm run lint
npm run test:unit
npm test
```

`npm test` builds the native and wasm CLIs and the guard bridge, installs the pinned Chrome for Testing (`config.chrome`) and runs `test/integration/*.test.mjs`, the Rust workspace tests included. The published guard set from `@ai-ecoverse/slicc-browsers` runs in four files, `guard-a.test.mjs` to `guard-d.test.mjs`, one per partition of its targets; `guard-union.test.mjs` checks the partitions add up to the whole set. Every row must pass, or skip with the reason its vector declares, and `C8.sealed-attach.trees`, `C2.redirect-*` and the `C4.iframe-preattach` `.shared` rows must pass. Each partition writes its report to `artifacts/guard-<partition>.md`.

Real-Chrome integration cases run only on CI by default; set `SLICC_LOCAL_CHROME=1` to opt in locally. Fake-backend cases still run without it.

## CI and releases

`.github/workflows/ci.yml` calls [slicc-shared-web's pipeline](https://github.com/ai-ecoverse/slicc-shared-web#pipeline): lint, the integration tests split over four shards on the pool, and the Claude and Codex reviews on pull requests. The ruleset requires `ci / integration` and `ci / review`.

On `main`, semantic-release publishes `@ai-ecoverse/slicc-cdp` to npm with provenance from `ci.yml`, tags `v<version>` and opens a draft GitHub release. When it released, `ci.yml` then publishes the four crates to crates.io, builds the binaries for macOS, Linux and Windows (the macOS ones signed and notarised), and uploads them with `install.sh`, `LICENSE`, `THIRD-PARTY-NOTICES` and `SHA256SUMS` before it publishes the release as latest. `@ai-ecoverse/sliccy-browser` is published from the same workflow whenever its `package.json` names a version npm doesn't have yet.

`sliccy-browser` has no dependencies, on purpose. The kernel's pnpm hoists a dependency next to the package, and the kernel reads `slicc.commands` from everything in a global `node_modules`, so a dependency on `@ai-ecoverse/slicc-cdp` would give the user that copy's `playwright-cli` and `curlwright` ahead of the base set's. It carries its own copies of `src/connect.js` and `src/cdp-client.js`, and the pinned `@ai-ecoverse/slicc-browsers` standalone engine (`protected.mjs`, shipped byte for byte as `src/protected.js`). When a change to those files lands, `test/integration/sliccy-browser-install.test.mjs` fails until the same pull request copies them and raises `sliccy-browser`'s version, which publishes them. It fails on any other change to what `sliccy-browser` ships that doesn't raise the version, too. A slicc-cdp release that leaves those files alone needs nothing here.

`@ai-ecoverse/sliccy-browser` finds a browser without launching one. Order: `SLICC_CDP_URL` if set; else `slicc browsers --json` when `slicc` is on `PATH` (prefer `sevenOpen`, then a slicc profile `userDataDir`, then the best tier); else a live `DevToolsActivePort` under slicc's `seven-profiles` / `profiles` / SLICC six profile dirs on this machine (loopback `/json/version` check, and the live `webSocketDebuggerUrl` path must match the file's second line so a reused port with a different browser id is skipped; newest matching file wins); else `127.0.0.1:9222`. Loopback only; no arbitrary port scan. When nothing answers, the error lists each step. Both endpoint modes guard the engine’s Seven and SLICC roles (protected zones and vault hosts). Discovered endpoints also guard its other protected surfaces. `findTab` and `ensureTab` match only the URL that a caller can see. A protected page is indistinguishable from a non-match. A listed sealed error page exposes only the engine-selected origin and no title; an inheriting page whose origin read failed exposes an empty URL and title. A target URL notice alone cannot clear those document restrictions. Reading an error page whose failed URL is protected in this endpoint mode, or unparseable, is refused. A redacted tab handle is not permission to read that page. Content commands on an inheriting document are refused after an attempted origin read fails or times out, until a read succeeds. Navigation, close and listing remain open; no command waits. A failed read of a blank child also pauses websocket forwarding. No attempted read, or an answered read reporting an empty or null origin, does not itself cause a refusal. Positive evidence of a protected URL or origin still applies. Operations verify the live target before and after use, and cookie reads filter protected domains and partition sites, not sign-in domains. Discovered cookie reads ask CDP only for the top-level URL; explicit endpoints keep the unrestricted query but filter its reply. Each frame is classified from its own URL and reported origin, not its parent. Unknown and blank frames without protected evidence are ordinary. Websocket forwarding pauses while the page session contains a known protected frame and resumes when it leaves; a protected top-level navigation ends the subscription. Both modes withhold known protected socket destinations. Chrome does not replay `Network.webSocketCreated` for pre-attach sockets: discovered subscriptions drop their frames, warn once and expose a `dropped` count; explicit connections retain pre-attach forwarding. Neither mode changes the page’s own scripts, redirects or cross-window side channels. Dialog ownership checks apply in both modes. `node:child_process` is imported only for CLI discovery.

### Dialogs in `sliccy:browser`

Chrome pauses a page while it shows an `alert`, `confirm`, `prompt` or `beforeunload` dialog, and only a CDP session that had `Page.enable` before the dialog opened can answer it. A dialog that opens while nothing is attached can't be answered later: the tab hangs until it is reloaded or closed. `sliccy:browser` closes its connection as soon as a call finishes, so a page that opened a dialog between two calls of a script, for example from a form's change handler, used to freeze the tab for the rest of the script.

So every tab that `eval`, `evalAsync`, `localStorage`, `cookie`, `fetch`, `websocket` or `onDialog` attaches to, and every tab `ensureTab` opens, gets a dialog session as well: a second connection to the same endpoint, through the same guard, that only enables `Page`. It stays attached while the process lives. It is detached when the tab's main frame commits a page that isn't ordinary `http(s)` (a protected origin, an error page, `about:`), and dropped when the tab closes or the session is detached; the connection closes with the last one. If that connection is lost, the next call on the tab attaches a new one, even while the main connection stays open. Its socket is unref'd (`node:net`, or `node:tls` for `wss:`), so it never keeps a script running by itself. Nothing is shared between processes: when the process exits its connection closes, and Chrome detaches its sessions.

A dialog nobody handles gets Playwright's default (`Dialog._close()` in playwright-core): a `beforeunload` is accepted, so the navigation that asked goes ahead and the page's unsaved input is lost; an `alert`, `confirm` and `prompt` are closed, which for an `alert` is the same as accepting it and for a `confirm` and `prompt` is dismissing. A held tab answers every dialog that shows while the script runs, including one a person sets off by hand on that tab, and the only sign is a line in the script's output. Each dialog answered this way is printed to stderr, with its type and message, on the next call that targets the tab (or at the end of the call during which it opened):

```
browser: tab 6F3A… showed an alert dialog nobody answered, so it was accepted: "Actual End Date cannot be in Future"
```

`browser.dialogs(tab)` returns the answered dialogs of a tab, oldest first, as `{ targetId, type, message, url, accepted, by, at }` (`by` is `'default'` or `'handler'`, and a `prompt` also has `defaultPrompt` and any `promptText`). `browser.dialogs()` returns them for every tab. The last 50 per tab are kept. If the tab navigated, or showed another dialog, between sending an answer and its reply, the answer may have reached a different dialog than the one that was checked: it is recorded as `{ targetId, accepted, by, unsure: true, at }`, without the message, and the stderr line says so.

To answer dialogs yourself, register a handler. It gets `{ targetId, type, message, defaultPrompt, url, accept(promptText?), dismiss() }`; `accept` and `dismiss` resolve to `true` once the answer was sent. A handler that returns without answering, or throws, gets the default. The dialog stays open, and the page paused, until the handler answers or returns.

```js
const handle = await browser.onDialog(tab, async (dialog) => {
  if (dialog.type === 'prompt') await dialog.accept('Lars');
});
await handle.close();
```

Only a dialog whose owner is a verified ordinary main frame is answered, by the same rule as playwright-cli's `dialog-accept`, `dialog-dismiss` and `dialog-hold`: the dialog's `frameId` is the tab's main frame; its URL is `http:` or `https:` and not protected; `Target.getTargetInfo` shows a page at that same URL; the current `Page.getNavigationHistory` entry is that URL; and no navigation, close or detach arrived during the checks, which run again right before the answer. A dialog of a protected, unknown, stale or subframe owner is never answered, never handed to a handler, and its message, URL and prompt are dropped. It is recorded as `{ targetId, refused: true, at }` with a stderr line that names only the tab, and calls on that tab fail at once, instead of hanging, until the dialog closes or the tab navigates. When the target or its history shows a page that isn't ordinary, the dialog session is detached as well, and calls fail until the tab's URL changes. Whoever owns that page answers it, in the browser or through the guard's own path.

Checking and answering aren't atomic: `Page.handleJavaScriptDialog` names no dialog, and answers whichever one the page shows when it arrives. While a dialog shows, the renderer is blocked, so the page's own script can't navigate or open another dialog. A browser-initiated `Page.navigate`, `Page.reload` or close from another client still works, and discards the dialog. If that lands between the last check and the answer, the answer fails with no dialog showing, or, if the new page already opened its own dialog, answers that one. The second case is recorded as `unsure` when the navigation or the new dialog is reported before the answer's reply. playwright-cli's `dialog-hold` has the same gap; only the guard in front of the browser could close it.

A dialog that was already open before the dialog session attached still can't be answered; reloading or closing the tab frees it.

The default applies for as long as the script runs, not only while one of its own calls is running on the tab. A tighter window would leave a dialog the person sets off between two calls for them to answer, but a dialog the page opens on its own between two calls, such as a form's change handler reacting to an update the script made elsewhere, would then freeze the tab again: nothing would answer it, and the next call would hang or be refused. That is the case the dialog session exists for, so the wider window and Playwright's default win. A script that runs on a tab people also use can register `onDialog` and choose each answer by `type`, `message` or `url`. A handler that throws or returns without answering still gets the default, so while the tab is held a dialog stays open only as long as a handler hasn't returned.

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
- `Browser.cancelDownload` on page, child or worker routes; a browser route forwards the command.
- `Target.disposeBrowserContext` (unless this connection created the named context and `Target.getBrowserContexts` still lists it)
- `Page.close` (without a verified page route)
- `Target.activateTarget` without control of the named page
- `Target.closeTarget` for an unrelated page on a page route, on a worker route, or when the named tab is not eligible. A browser-route close of an eligible tab needs no creation or attachment by the caller. An ordinary page may still be loading or navigating; the guard rechecks eligibility without waiting for it to settle.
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

The guarded Rust client supports document-scoped operations, origin-scoped cookies and guarded interception. Persistent page capabilities that cannot be restricted to verified ordinary documents are refused before sending, including generic init scripts, bindings, page overrides and automatic attachment. Outside the locked-document setup described above, `Target.setAutoAttach` with `autoAttach: true` is refused. `Target.autoAttachRelated` remains refused everywhere, so published guard vectors gated on the `autoAttach` capability are not measured on this route and skip as `not-supported:autoAttach` until an explicit-attach setup exists. `Network.emulateNetworkConditions` is the one network override admitted, and only as Playwright's offline toggle on an ordinary page session. `eval-attach --early` is the only pre-script execution path. It accepts caller-supplied source and verifies the document, loader and unique context through the ordinary eval gates before evaluating it. Its private instrumentation lease uses `Debugger.enable`, `Debugger.setInstrumentationBreakpoint`, `Debugger.pause`, `Debugger.resume`, `Debugger.removeBreakpoint` and `Debugger.disable`.

Public debugger subscriptions do not acquire or share that lease. `Debugger.enable` accepts no parameters except an optional non-negative numeric `maxScriptsCacheSize`. `Debugger.disable` takes no parameters. A plain `Debugger.resume` (no parameters) is accepted only for a current ordinary pause published to that session. A successful reply consumes that pause’s one client resume. If the reply times out, the client cannot retry that pause; the guard will release it if it becomes stale. On a verified ordinary page, `Debugger.setSkipAllPauses` accepts a boolean `skip` on an enabled debugger, and `Debugger.getScriptSource` accepts a published, current script ID. Call-frame evaluation, breakpoint writes and other Debugger, DOMDebugger and EventBreakpoints commands remain refused.

The private early-eval lease handles its own pauses before the public guard decides whether to publish or resume a pause. The guard checks the parsing context first: it withholds public debugger content in a protected, sealed, locked or failed-read context, and drops stale or unplaced worlds. On a verified ordinary page, parse events (including enable-time replay), pauses and `Debugger.getScriptSource` use the script’s real URL, `embedderName`, not its `sourceURL` comment. Realm-owned scripts and fetched scripts follow the [coverage proof rules](#stock-binding-and-coverage-commands). A missing, protected or unparseable embedder is withheld. A protected source map or external debug symbol also withholds the script. The guard resumes withheld pauses itself. New targets need their own debugger subscription; CSS and Profiler coverage do not create one.

`Runtime.addBinding` is refused before forwarding, whether target-wide (`{name}`), name-scoped (`executionContextName`) or context-scoped (`executionContextId`). slicc-browsers 1.67.1 includes the engine’s [shared rule](https://github.com/ai-ecoverse/slicc-browsers/pull/508) for names and races. This route does not adopt it yet, so every form stays refused. `Runtime.removeBinding` still takes only `{name}`, with a non-empty name, on a verified ordinary session: it stops notifications for that name but does not delete an existing JavaScript function or restore a replaced global. See the [stock command inventory](#stock-binding-and-coverage-commands).

The production method lifetime [inventory](crates/cdp-client/src/capability_inventory_test.rs) is checked against the CLI sources. The Node `CDPClient` is a raw CDP transport, not the guarded Rust client. To update event-routing state in wire order, `send(method, params, sessionId, timeout, onReply)` accepts an optional synchronous callback `(error, result)` for the matching CDP reply. It runs before the next incoming event; a timeout or disconnect still rejects the promise without invoking the callback. Both clients send message IDs from 1 through 2^30 - 1 and refuse further sends when that range is exhausted; IDs never wrap.

### Stock binding and coverage commands

The catalog checks Debugger, Console, Overlay, LayerTree, Animation, Media and Runtime.addBinding separately; Console, Overlay, LayerTree, Animation, Media and binding registration are not admitted.

Coverage on the guarded Rust route uses the stock pull commands on verified ordinary documents. All binding registrations and code-bearing new-document scripts are refused. This route does not declare `stockSetup`, `persistentSubscriptions`, `coverage`, `clientStartupScripts` or `startupDocumentHold`, so published guard vectors gated on them skip as `not-supported`.

| Stock API | Chromium protocol used | Guard behavior |
| --- | --- | --- |
| Puppeteer exposeFunction / Playwright exposeBinding | Register dispatch names with `Runtime.addBinding`, install wrappers with `Page.addScriptToEvaluateOnNewDocument` and evaluate in existing frames. Calls arrive as `Runtime.bindingCalled`. | Both binding registration and the code-bearing new-document script are refused before forwarding. |
| JS coverage | Enable Profiler, start precise coverage, enable Debugger and set skip-all-pauses. Read published scripts with `Debugger.getScriptSource`. Take and stop precise coverage, then disable both domains. | `Profiler.startPreciseCoverage` accepts optional boolean `callCount` and `detailed`; `allowTriggeredUpdates` must be absent or `false`. Triggered updates are not published. `Profiler.takePreciseCoverage` and `Profiler.getBestEffortCoverage` return only entries matching a published script ID, its URL and its live execution world. |
| CSS coverage | Enable DOM and CSS, call `CSS.startRuleUsageTracking`, and read `CSS.getStyleSheetText` on `CSS.styleSheetAdded`. Stop with `CSS.stopRuleUsageTracking` and disable both domains. | Text and rule usage require a published stylesheet ID placed in a current ordinary frame and loader. A stylesheet URL alone does not identify its document. |

`Debugger.getScriptSource`, `CSS.getStyleSheetText` and pull coverage require a verified ordinary document. A protected, sealed, locked or failed-read context supplies neither. An ordinary page locks when the guard places a known protected child frame in it, including a same-process frame or an out-of-process iframe target whose parent frame belongs to the page. Confirmed extension iframe targets are excluded from this child-frame check. On a verified ordinary document:

| Source | Publication, reads by script or stylesheet ID, and pull coverage |
| --- | --- |
| Script | An empty `embedderName` needs no network receipt. A missing name is withheld. A `sourceURL` comment is only a display label. |
| Document-URL script | Inline scripts and handlers qualify when their real embedder equals the loader’s original commit URL without its fragment. The private Network session must have observed the navigation request before the full commit, with no matching `Script` request for that frame and loader. Pending requests, failed requests and redirect hops count. A later matching request retires the inline proof. Same-document history and fragment changes do not replace the commit URL. |
| `data:` or `blob:` resource | A `data:` script or ordinary tuple-origin `blob:` script or sheet needs no final-response receipt. A non-inline `data:` sheet needs a positive backend `ownerNode` from its unannotated sheet header. An ownerless data import does not qualify. Opaque and protected blob origins do not qualify on their URL. |
| Inline or constructed stylesheet | An explicitly inline regular sheet belongs to its verified frame. A regular non-inline sheet with an explicitly empty `sourceURL` and no source override also qualifies. A missing `sourceURL` or `isInline` is withheld. Inspector and injected sheets have no client-ownership receipt on this route. |
| Other fetched resources | A nonempty script embedder or unannotated linked stylesheet URL needs a correlated ordinary final `Script` or `Stylesheet` response. |

**Before a reload:** late attachment does not establish inline proof for the already committed document. Fetched scripts and linked sheets outside the realm-owned cases above need a request and ordinary final 2xx response observed by the private Network session before publication. The request ID, frame, loader, resource type and URL must agree through redirects. `Page.getResourceTree` and the absence of a recorded redirect are not proof. Without a receipt, the guard withholds the event, refuses `Debugger.getScriptSource` or `CSS.getStyleSheetText` for that ID, and omits the entry from pull coverage.

**The guarded Rust adapter refuses URL-based resource reads.** `Page.getResourceContent` and `Page.searchInResource` return `slicc: refused: URL-based resource reads are not supported` before forwarding, for every resource type, including ordinary documents and images. Neither a reload nor a public script or stylesheet ID authorizes either lookup. `Debugger.getScriptSource` and `CSS.getStyleSheetText` still accept a current public ID under the rules above. This is an adapter restriction, not a slicc-browsers engine rule.

**After a reload:** the old loader’s receipt cannot authorize the new document. New resources become readable as their matching final responses and publication events arrive. Reload alone does not make a missing, stale or ambiguous receipt valid. A reload observed from its navigation request can establish inline proof for the new document. For a sealed error tree, the same private session must observe the failed commit and read the tree. A separate `playwright-cli reload` run cannot supply that observation to a later `frames` command.

Source maps and every script `debugSymbols[].externalURL` remain checked; relative map URLs resolve against the resource URL or, for inline code, the frame URL. Reads and samples recheck ownership and resources marked protected since publication. After navigation, samples omit retired, unplaced and ambiguously reused IDs, even when the backend still reports their ranges.

Console profile start and finish events are withheld under a document lock. In otherwise deliverable `Profiler.stop` replies and `Profiler.consoleProfileFinished` events on ordinary pages, the guard preserves the CPU sample graph but anonymizes call frames without a matching, still-ordinary published script ID and display URL. Only a verified script’s matching display label is exempt from the loaded-URL check; normal URL redaction still applies. Anonymized nodes omit `positionTicks` and `deoptReason`. Scriptless V8 nodes (script ID `"0"` and empty URL) retain the names `(root)`, `(program)`, `(idle)` and `(garbage collector)`.

A refusal is not a rollback. The browser may already have applied `Debugger.setSkipAllPauses`, `Profiler.startPreciseCoverage` or `CSS.startRuleUsageTracking` when the guard refuses the reply. Likewise, `Profiler.takePreciseCoverage` may already have reset counters, `CSS.stopRuleUsageTracking` may already have stopped tracking, and `Profiler.stop` may already have stopped CPU profiling.

Until detach, each client session remembers up to 65,536 distinct script and stylesheet IDs combined, and up to 65,536 numeric execution context IDs. This history prevents ID reuse from attributing old measurements to a new document. At the source limit, new IDs are not published or readable and their coverage entries are omitted. At the context limit, debugger enable-time replay cannot establish ownership from a new numeric context ID. A fresh session starts with empty histories. The private Network session tracks up to 65,536 resource keys and 65,536 request IDs. If a new entry would exceed either limit, that session stops authorizing fetched resources, `data:` and `blob:` resources, and document-URL inline scripts. Empty-embedder scripts and explicitly inline or constructed sheets with no resource URL still use their document checks.

The inline observer separately tracks up to 65,536 navigation requests, commits and script URL records combined. A malformed event that breaks frame, loader, URL or redirect attribution, overflow of this limit, or a target crash disables inline proof for the rest of the private session. A reload in that session cannot restore it. A new private session must observe the next navigation request and commit.

The guard supplies the [1.67.1 engine](https://github.com/ai-ecoverse/slicc-browsers/blob/v1.67.1/src/engine/client_tools.rs) with the current script or stylesheet owner. The engine checks publication and projects `Debugger.getScriptSource`, precise JS coverage and CSS rule usage. Best-effort coverage, CPU profiles and stylesheet text use the same published-owner record. The engine also exports `./classifier` and a startup prefix (`./startup` in npm, `startup_script` in Rust). This route neither installs the prefix nor emulates a binding.

Sources inspected (not browser traces): [Puppeteer 26.0.0 Page](https://unpkg.com/puppeteer-core@26.0.0/src/cdp/Page.ts), [Frame](https://unpkg.com/puppeteer-core@26.0.0/src/cdp/Frame.ts), [FrameManager](https://unpkg.com/puppeteer-core@26.0.0/src/cdp/FrameManager.ts), [Coverage](https://unpkg.com/puppeteer-core@26.0.0/src/cdp/Coverage.ts); [Playwright 1.65.2 Chromium implementation](https://unpkg.com/playwright-core@1.65.2/lib/coreBundle.js) (FrameSession, BrowserContext, JSCoverage and CSSCoverage).

### Session-level domains

- `Page`
- `Runtime`
- `Debugger`
- `DOM`
- `Input`
- `Network`
- `Fetch`
- `Inspector` (private guard only)

Guard sessions enable Inspector before renderer-side domains. Chrome then reports an already-crashed target on the new session, rather than letting Network.enable consume the guard deadline. A reported renderer crash refuses the call; it is never retried silently.

## Crates

### slicc-cdp-client

The Chrome DevTools Protocol connection behind `playwright-cli` and `curlwright`. One browser WebSocket, flat sessions, and a guard that keeps seven's origins out of reach.

```
cdp-client = { package = "slicc-cdp-client", version = "1" }
```

`cdp_client::resolve` picks the browser for both CLIs: `resolve(cdp, env, &mut finder)` walks the order from [Finding a browser](https://github.com/ai-ecoverse/slicc-cdp#finding-a-browser) and returns the endpoint, the step that chose it, and a trail of the steps passed over; `describe` and `not_found` print them, and `CONNECT_ORDER`, `CDP_FORMS` and `CDP_REPORT` are the help text both CLIs show.

#### Fetch interception

The Fetch helper checks named hosts before enabling interception. In a CDP URL pattern, `?` matches one character; `\?` is a literal query delimiter. The helper refuses a named authority containing an ambiguous `?`. A wildcard in the path is not a host wildcard. Broad unnamed patterns such as `*` are allowed; the guard still checks the actual paused request.

Before forwarding an answer that needs redirect tracking, the guard waits for its own catch-all `Fetch.enable` to succeed. Before sending that enable, the guard waits for outstanding Fetch configuration on the session. If an ordinary configuration reply is lost, each arm attempt waits up to 10 seconds and is refused until the reply arrives or a later configuration is confirmed. While that enable is pending or the catch-all is armed, unmatched request-stage pauses and auth challenges stay out of `next_paused()`, deciders and the event stream. The guard continues an ordinary unmatched request and gives an unmatched challenge the default response. If arming times out, the answer is not sent or replayed. A retry that needs arming is refused while the catch-all remains unconfirmed and its reply is outstanding. A late success confirms the catch-all; a late error allows a fresh arm if no other catch-all is pending or confirmed. On an armed session, a pending filter change can narrow but not expand delivery before success. A rejected change keeps the previous filter and does not release outstanding deliveries.

A delivered Fetch pause belongs to its request on the session that received it. A pause queued during another call does not yet belong to the client. `pump()` publishes current pauses to `events()` for event consumers, including `wait_event()`. Returning a pause from `next_paused()` or passing it to a decider also delivers it. Reading the same pause through both the event and typed APIs does not grant a second answer. An auth challenge is delivered when its event is published. Once a client answer is sent, a second answer for that stage is refused, even if the first call times out. A matching success consumes only that stage. A matching error permits a retry while the client still owns the stage; an installed decider can then answer its current queued view. Neither reply consumes a later delivery. A successful disable cleans up stages queued or delivered before the send, even if they were handed to the client while the reply was outstanding. It leaves later stages alone. When the catch-all stays armed, cleanup waits for an answer already in flight and releases the stage only if that answer fails.

On a live, unblocked session, a pending protected navigation, a protected child commit, a document seal or lock, or a failed origin read does not revoke an earlier delivery. The client can continue with URL, method, header or body overrides, fulfil or fail the request, continue a response, or answer an auth challenge as appropriate for that stage. Settlement returns an empty acknowledgement, not access to a protected response or the new document.

The guard checks destination overrides and redirect hops against the request, not the frame’s new document. Protected or unparseable URL overrides are refused. Request `Host` and `:authority` overrides and response `Refresh` overrides that name a protected target are refused on ordinary pages too. A protected root commit blocks the session and starts Fetch disable and detach. A blocked or detached session cannot settle an old pause.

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

`open` attaches to a running Chrome or launches one. Pass `--cdp <port|url>` or set `SLICC_CDP_URL` to pick a browser; otherwise it searches as described under Finding a browser in the [slicc-cdp README](https://github.com/ai-ecoverse/slicc-cdp#finding-a-browser). `--verbose` names the endpoint and the step that picked it.

Prebuilt binaries: `curl -fsSL https://get.sliccy.ai/playwright-cli | sh`. See [slicc-cdp](https://github.com/ai-ecoverse/slicc-cdp).

### curlwright

curl-style requests run as `fetch()` inside an already-open browser tab, so that tab's cookies and origin apply.

```
cargo install curlwright
curlwright -i https://example.com/
curlwright --cdp http://127.0.0.1:9333 -I https://example.com/
```

It never launches a browser. It finds one exactly as `playwright-cli` does (`--cdp`, `SLICC_CDP_URL`, `slicc browsers`, `DevToolsActivePort`, the endpoint `playwright-cli` saved for this directory, which `curlwright` reads but never writes, then `127.0.0.1:9222-9229`; see Finding a browser in the [slicc-cdp README](https://github.com/ai-ecoverse/slicc-cdp#finding-a-browser)), and `-v` prints which endpoint it used and why. Without `--tab` it uses the tab `playwright-cli` last selected, else the one open tab on the URL's origin. `--intent` and `SLICC_INTENT` work as for `playwright-cli` (see [Intent](#intent)) and go into the request's `Slicc.action`.

`curlwright upgrade`, or `curlwright update`, replaces a prebuilt `curlwright` with the latest release, under the same rules as `playwright-cli upgrade`. A copy installed with Cargo is left to `cargo install curlwright`. As the first argument the word is always that command, so write `./update` for a relative URL.

#### Web Bot Auth signing

`--sign-key <file>` signs every request curlwright sends in that run, redirect hops included, with [Web Bot Auth](https://datatracker.ietf.org/doc/draft-ietf-webbotauth-httpsig-protocol/) (RFC 9421 HTTP Message Signatures). The file is an Ed25519 private JWK (`kty` `OKP`, `crv` `Ed25519`, `d`, and `x` if you like); any other key exits 2 without printing it. Each hop gets `Signature-Input` and `Signature` under the label `sig1`, covering that hop's `@authority`, with `created`, `expires` 60 seconds later, `keyid` (the key's RFC 7638 JWK thumbprint), `alg="ed25519"`, a random `nonce` and `tag="web-bot-auth"`.

```
curlwright --sign-key bot.jwk --signature-agent https://bot.example https://example.com/
```

`--signature-agent <https URL>` names your key directory: it sends `Signature-Agent: sig1="<url>"`, the dictionary form of draft -00, and covers it as `"signature-agent";key="sig1"`. Cloudflare's verifier still expects the older bare string, so `--signature-agent-legacy` sends `Signature-Agent: "<url>"` and covers `"signature-agent"`. The draft wants Signature-Agent on every signed request; leave it out only for a verifier that already holds your key. Serving the directory is up to you.

Nothing is signed without `--sign-key`, and `playwright-cli` never signs: its navigations, `fetch` and `discover` probes are the user's own browser traffic. The headers ride on the page's `fetch()`, so a cross-origin server has to allow them in a CORS preflight, which the browser sends unsigned. Signing needs an absolute http(s) URL. The signer is tested against Cloudflare's published Ed25519 test vectors, the draft's Appendix E.2.

Prebuilt binaries: `curl -fsSL https://get.sliccy.ai/curlwright | sh`. See [slicc-cdp](https://github.com/ai-ecoverse/slicc-cdp).
