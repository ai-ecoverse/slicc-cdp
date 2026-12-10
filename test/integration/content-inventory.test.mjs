import assert from 'node:assert/strict';
import { readdir, readFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../', import.meta.url));
const literals = (text) =>
  [...text.matchAll(/"([A-Z][A-Za-z0-9]*\.[a-zA-Z][a-zA-Z0-9]*)"/g)].map((match) => match[1]);
const events = new Set([
  'Accessibility.nodesUpdated',
  'Audits.issueAdded',
  'BackgroundService.backgroundServiceEventReceived',
  'Browser.downloadProgress',
  'Browser.downloadWillBegin',
  'CSS.styleSheetAdded',
  'CSS.styleSheetChanged',
  'CSS.styleSheetRemoved',
  'DOM.attributeModified',
  'DOM.childNodeInserted',
  'DOM.childNodeRemoved',
  'DOM.documentUpdated',
  'DOMStorage.domStorageItemAdded',
  'DOMStorage.domStorageItemRemoved',
  'DOMStorage.domStorageItemUpdated',
  'DOMStorage.domStorageItemsCleared',
  'Debugger.paused',
  'Debugger.resumed',
  'Debugger.scriptFailedToParse',
  'Debugger.scriptParsed',
  'Fetch.authRequired',
  'Fetch.requestPaused',
  'HeapProfiler.addHeapSnapshotChunk',
  'Inspector.detached',
  'Inspector.targetCrashed',
  'Log.entryAdded',
  'Media.playerEventsAdded',
  'Network.dataReceived',
  'Network.loadingFailed',
  'Network.loadingFinished',
  'Network.requestIntercepted',
  'Network.requestWillBeSent',
  'Network.requestWillBeSentExtraInfo',
  'Network.responseReceived',
  'Network.responseReceivedExtraInfo',
  'Network.webSocketCreated',
  'Network.webSocketFrameReceived',
  'Network.webSocketHandshakeResponseReceived',
  'Network.webSocketWillSendHandshakeRequest',
  'Page.documentOpened',
  'Page.domContentEventFired',
  'Page.downloadProgress',
  'Page.downloadWillBegin',
  'Page.fileChooserOpened',
  'Page.frameAttached',
  'Page.frameDetached',
  'Page.frameNavigated',
  'Page.frameRequestedNavigation',
  'Page.frameStartedNavigating',
  'Page.frameStoppedLoading',
  'Page.javascriptDialogClosed',
  'Page.javascriptDialogOpening',
  'Page.lifecycleEvent',
  'Page.loadEventFired',
  'Page.navigatedWithinDocument',
  'Page.screencastFrame',
  'Page.windowOpen',
  'Performance.metrics',
  'Profiler.consoleProfileFinished',
  'Profiler.consoleProfileStarted',
  'Profiler.preciseCoverageDeltaUpdate',
  'Runtime.bindingCalled',
  'Runtime.consoleAPICalled',
  'Runtime.exceptionThrown',
  'Runtime.executionContextCreated',
  'Runtime.executionContextDestroyed',
  'Runtime.executionContextsCleared',
  'Runtime.inspectRequested',
  'ServiceWorker.workerRegistrationUpdated',
  'ServiceWorker.workerVersionUpdated',
  'Storage.cacheStorageContentUpdated',
  'Storage.cacheStorageListUpdated',
  'Storage.indexedDBContentUpdated',
  'Storage.indexedDBListUpdated',
  'Storage.sharedStorageAccessed',
  'Storage.storageBucketCreatedOrUpdated',
  'Target.attachedToTarget',
  'Target.detachedFromTarget',
  'Target.receivedMessageFromTarget',
  'Target.targetCreated',
  'Target.targetDestroyed',
  'Target.targetInfoChanged',
]);
const nonMethods = new Set([
  'AbortSignal.timeout',
  'EXAMPLE.com',
  'Info.plist',
  'JSON.stringify',
  'README.md',
  'SKILL.md',
]);

async function sources(directory) {
  const out = [];
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    const file = path.join(directory, entry.name);
    if (entry.isDirectory()) out.push(...(await sources(file)));
    else if (entry.name.endsWith('.rs')) out.push(file);
  }
  return out;
}

test('every Rust CLI and client method has an explicit content policy', async () => {
  const client = await readFile(path.join(root, 'crates/cdp-client/src/cdp.rs'), 'utf8');
  const policy = client.split('fn content_command(', 2)[1]?.split('\nfn harmless(', 1)[0];
  assert.ok(policy, 'the content classifier is required');
  const refused = policy.match(/match method \{([\s\S]*?)=> None,/)?.[1];
  const content = policy.match(/=> None,([\s\S]*?)=> Some\(true\),/)?.[1];
  const control = policy.match(/=> Some\(true\),([\s\S]*?)=> Some\(false\),/)?.[1];
  assert.ok(
    refused && content && control,
    'explicit refusal, content and control arms are required'
  );
  assert.match(policy, /if method == "Page\.addScriptToEvaluateOnNewDocument" \{\s*return Some\(/);
  const classified = new Set([
    ...literals(refused),
    ...literals(content),
    ...literals(control),
    'Page.addScriptToEvaluateOnNewDocument',
  ]);
  const missing = [];
  const used = new Set();
  for (const file of await sources(path.join(root, 'crates'))) {
    for (const method of literals(await readFile(file, 'utf8'))) {
      if (events.has(method) || nonMethods.has(method)) continue;
      used.add(method);
      if (!classified.has(method)) missing.push(`${path.relative(root, file)}: ${method}`);
    }
  }
  for (const method of [
    'Target.setAutoAttach',
    'Target.attachToTarget',
    'Target.detachFromTarget',
    'Target.getTargets',
    'Target.getTargetInfo',
    'Page.getFrameTree',
    'Page.getResourceTree',
    'Page.navigateToHistoryEntry',
    'Runtime.enable',
    'Fetch.disable',
    'Page.enable',
    'Network.enable',
    'Target.closeTarget',
  ])
    assert.ok(literals(control).includes(method), method);
  assert.ok(literals(refused).includes('Runtime.addBinding'));
  assert.ok(literals(content).includes('Runtime.removeBinding'));
  assert.ok(literals(content).includes('Network.getResponseBody'));
  for (const event of [
    'Page.loadEventFired',
    'Target.targetDestroyed',
    'Page.frameNavigated',
    'Network.requestWillBeSent',
    'Network.responseReceived',
    'Network.loadingFinished',
    'Target.targetCreated',
    'Target.targetInfoChanged',
  ]) {
    assert.ok(events.has(event), event);
    assert.ok(!classified.has(event), event);
  }
  const scripted = {
    'browser_close_parity_test.rs': {
      sent: ['Page.getFrameTree', 'Target.closeTarget', 'Target.createTarget'],
      events: ['Target.targetInfoChanged'],
    },
    'tab_control_lifetime_test.rs': {
      sent: [
        'Browser.cancelDownload',
        'Page.close',
        'Page.getFrameTree',
        'Page.navigate',
        'ServiceWorker.enable',
        'ServiceWorker.stopWorker',
        'Target.activateTarget',
        'Target.closeTarget',
        'Target.createTarget',
        'Target.getTargetInfo',
        'Target.getTargets',
      ],
      events: [
        'Page.frameNavigated',
        'Page.frameStartedNavigating',
        'ServiceWorker.workerVersionUpdated',
        'Target.attachedToTarget',
        'Target.detachedFromTarget',
        'Target.targetDestroyed',
        'Target.targetInfoChanged',
      ],
    },
    'command_ownership_test.rs': {
      sent: [
        'Browser.close',
        'Browser.executeBrowserCommand',
        'Browser.getVersion',
        'Browser.grantPermissions',
        'Browser.resetPermissions',
        'Browser.setDockTile',
        'Browser.setPermission',
        'DOM.getDocument',
        'Extensions.getExtensions',
        'Extensions.loadUnpacked',
        'Extensions.uninstall',
        'PWA.install',
        'PWA.launch',
        'PWA.uninstall',
        'Page.close',
        'Page.getFrameTree',
        'ServiceWorker.disable',
        'ServiceWorker.enable',
        'ServiceWorker.startWorker',
        'ServiceWorker.stopAllWorkers',
        'ServiceWorker.stopWorker',
        'ServiceWorker.unregister',
        'Storage.clearCookies',
        'Target.activateTarget',
        'Target.attachToTarget',
        'Target.closeTarget',
        'Target.disposeBrowserContext',
        'Target.getTargetInfo',
        'Target.getTargets',
        'Tracing.end',
        'Tracing.getCategories',
        'Tracing.recordClockSyncMarker',
        'Tracing.requestMemoryDump',
        'Tracing.start',
      ],
      events: [
        'ServiceWorker.workerRegistrationUpdated',
        'ServiceWorker.workerVersionUpdated',
        'Target.detachedFromTarget',
      ],
    },
    'browser_cache_test.rs': {
      sent: [
        'Network.clearBrowserCache',
        'Network.clearBrowserCookies',
        'Network.deleteCookies',
        'Network.setCacheDisabled',
        'Storage.clearCookies',
        'Target.getBrowserContexts',
      ],
      events: ['Page.frameNavigated', 'Target.targetInfoChanged'],
    },
    'command_scope_test.rs': {
      sent: [
        'BackgroundService.clearEvents',
        'Browser.addMockCamera',
        'Browser.addPrivacySandboxEnrollmentOverride',
        'Browser.cancelDownload',
        'Browser.close',
        'Browser.crash',
        'Browser.crashGpuProcess',
        'Browser.executeBrowserCommand',
        'Browser.getBrowserCommandLine',
        'Browser.setDockTile',
        'Browser.setDownloadBehavior',
        'Browser.setGlobalPrivacyControl',
        'Emulation.addScreen',
        'Emulation.getScreenInfos',
        'Emulation.removeScreen',
        'Emulation.setPrimaryScreen',
        'Emulation.updateScreen',
        'Memory.forciblyPurgeJavaScriptMemory',
        'Memory.getAllTimeSamplingProfile',
        'Memory.getBrowserSamplingProfile',
        'Memory.getDOMCountersForLeakDetection',
        'Memory.getSamplingProfile',
        'Memory.prepareForLeakDetection',
        'Memory.setPressureNotificationsSuppressed',
        'Memory.simulatePressureNotification',
        'Memory.startSampling',
        'Memory.stopSampling',
        'Network.clearBrowserCache',
        'Network.deleteDeviceBoundSession',
        'Network.enableDeviceBoundSessions',
        'PWA.changeAppUserSettings',
        'PWA.install',
        'PWA.launch',
        'PWA.launchFilesInApp',
        'PWA.openCurrentPageInApp',
        'PWA.uninstall',
        'Page.setDownloadBehavior',
        'Security.setIgnoreCertificateErrors',
        'Security.setOverrideCertificateErrors',
        'ServiceWorker.stopAllWorkers',
        'Storage.getPrivateVerificationTokens',
        'Storage.getTrustTokens',
        'SystemInfo.getInfo',
        'SystemInfo.getProcessInfo',
        'Target.exposeDevToolsProtocol',
        'Target.getBrowserContexts',
        'Target.getDevToolsTarget',
        'Target.getTargetInfo',
        'Target.getTargets',
        'Target.openDevTools',
        'Target.sendMessageToTarget',
        'Target.setRemoteLocations',
      ],
      events: [
        'Browser.downloadProgress',
        'Browser.downloadWillBegin',
        'Page.downloadProgress',
        'Page.downloadWillBegin',
      ],
    },
    'client_issued_test.rs': {
      sent: [
        'Fetch.enable',
        'Fetch.disable',
        'Fetch.continueRequest',
        'Fetch.continueResponse',
        'Fetch.continueWithAuth',
        'Fetch.failRequest',
        'Fetch.fulfillRequest',
        'Network.continueInterceptedRequest',
        'Network.replayXHR',
      ],
      events: [
        'Fetch.authRequired',
        'Fetch.requestPaused',
        'Network.requestWillBeSent',
        'Network.responseReceivedExtraInfo',
      ],
    },
    'pause_disable_test.rs': {
      sent: ['Fetch.enable', 'Fetch.disable', 'Fetch.continueRequest', 'Fetch.continueResponse'],
      events: ['Fetch.requestPaused'],
    },
    'pause_ownership_test.rs': {
      sent: [
        'Page.getFrameTree',
        'Fetch.enable',
        'Fetch.continueRequest',
        'Fetch.continueResponse',
        'Fetch.continueWithAuth',
        'Fetch.fulfillRequest',
        'Fetch.failRequest',
        'Fetch.disable',
        'Fetch.getResponseBody',
        'Fetch.takeResponseBodyAsStream',
        'Network.continueInterceptedRequest',
        'Network.getResponseBody',
        'Runtime.evaluate',
        'Target.detachFromTarget',
      ],
      events: [
        'Fetch.requestPaused',
        'Fetch.authRequired',
        'Network.responseReceived',
        'Page.frameNavigated',
        'Page.frameStartedNavigating',
        'Target.detachedFromTarget',
      ],
    },
    'iframe_error_swap_test.rs': {
      sent: [
        'DOM.getDocument',
        'Page.getFrameTree',
        'Runtime.enable',
        'Runtime.evaluate',
        'Target.attachToTarget',
        'Target.detachFromTarget',
        'Target.getTargetInfo',
        'Target.getTargets',
      ],
      events: [
        'Network.loadingFailed',
        'Network.requestWillBeSent',
        'Page.frameAttached',
        'Page.frameDetached',
        'Page.frameNavigated',
        'Page.navigatedWithinDocument',
        'Runtime.executionContextCreated',
        'Target.detachedFromTarget',
        'Target.targetCreated',
        'Target.targetInfoChanged',
      ],
    },
    '../../playwright-cli/src/discover_header_pages_test.rs': {
      sent: [],
      events: [
        'Page.frameDetached',
        'Page.frameNavigated',
        'Network.requestWillBeSent',
        'Network.responseReceived',
        'Network.loadingFinished',
        'Network.loadingFailed',
        'Target.targetInfoChanged',
      ],
    },
    'zone_rows_test.rs': {
      sent: [
        'DOMStorage.getDOMStorageItems',
        'IndexedDB.requestDatabaseNames',
        'CacheStorage.requestEntries',
        'Storage.clearDataForStorageKey',
        'FileSystem.getDirectory',
      ],
      events: [
        'DOMStorage.domStorageItemAdded',
        'DOMStorage.domStorageItemUpdated',
        'Storage.cacheStorageContentUpdated',
        'Storage.indexedDBContentUpdated',
        'Storage.storageBucketCreatedOrUpdated',
      ],
    },
    'document_verification_test.rs': {
      sent: ['Target.getTargets', 'Page.getFrameTree', 'Runtime.disable', 'Runtime.enable'],
      events: [
        'Page.frameDetached',
        'Page.frameNavigated',
        'Page.loadEventFired',
        'Target.targetCreated',
        'Target.targetDestroyed',
        'Target.targetInfoChanged',
      ],
    },
    'coverage_test.rs': {
      sent: [
        'DOM.enable',
        'CSS.enable',
        'CSS.disable',
        'Runtime.addBinding',
        'Debugger.enable',
        'Debugger.disable',
        'Profiler.startPreciseCoverage',
        'Profiler.takePreciseCoverage',
        'Profiler.getBestEffortCoverage',
        'Profiler.stopPreciseCoverage',
        'Profiler.stop',
        'Debugger.getScriptSource',
        'Debugger.setSkipAllPauses',
        'CSS.getStyleSheetText',
        'CSS.startRuleUsageTracking',
        'CSS.stopRuleUsageTracking',
      ],
      events: [
        'CSS.styleSheetAdded',
        'Debugger.scriptParsed',
        'Debugger.scriptFailedToParse',
        'Network.requestWillBeSent',
        'Network.responseReceivedExtraInfo',
        'Profiler.consoleProfileFinished',
        'Profiler.consoleProfileStarted',
        'Profiler.preciseCoverageDeltaUpdate',
        'Page.frameNavigated',
        'Runtime.executionContextsCleared',
      ],
    },
    'subscriptions_test.rs': {
      sent: [
        'Browser.getVersion',
        'Debugger.enable',
        'Debugger.disable',
        'Debugger.resume',
        'Debugger.getScriptSource',
        'Runtime.addBinding',
        'Runtime.removeBinding',
        'Page.navigate',
        'Page.createIsolatedWorld',
        'Profiler.startPreciseCoverage',
        'Profiler.takePreciseCoverage',
        'CSS.startRuleUsageTracking',
        'CSS.stopRuleUsageTracking',
        'Debugger.setSkipAllPauses',
        'Page.addScriptToEvaluateOnNewDocument',
      ],
      events: [
        'Runtime.bindingCalled',
        'Runtime.executionContextCreated',
        'Runtime.executionContextDestroyed',
        'Runtime.executionContextsCleared',
        'Network.requestWillBeSent',
        'Debugger.scriptParsed',
        'Debugger.paused',
        'Debugger.resumed',
        'Inspector.targetCrashed',
        'Page.javascriptDialogOpening',
        'Page.javascriptDialogClosed',
        'Page.frameDetached',
        'Page.frameNavigated',
        'Page.frameStartedNavigating',
        'Target.attachedToTarget',
      ],
    },
    'worlds_test.rs': {
      sent: ['Runtime.addBinding'],
      events: ['Runtime.executionContextCreated', 'Runtime.executionContextDestroyed'],
    },
    'batch_test.rs': {
      sent: ['DOM.describeNode', 'Page.getFrameTree'],
      events: [
        'Page.frameAttached',
        'Page.frameNavigated',
        'Page.frameStartedNavigating',
        'Page.navigatedWithinDocument',
        'Target.detachedFromTarget',
        'Target.targetCreated',
        'Target.targetInfoChanged',
      ],
    },
    'fetch.rs': {
      sent: ['Target.getTargetInfo', 'Target.attachToTarget', 'Page.getFrameTree', 'Fetch.enable'],
      events: ['Fetch.requestPaused'],
    },
    'frame_listing.rs': { sent: ['Target.getTargets', 'Page.getFrameTree'], events: [] },
    'notice_session_test.rs': {
      sent: [
        'Target.getTargetInfo',
        'Target.attachToTarget',
        'Page.getFrameTree',
        'Target.detachFromTarget',
      ],
      events: [
        'Target.targetCreated',
        'Target.targetInfoChanged',
        'Target.attachedToTarget',
        'Target.detachedFromTarget',
        'Target.targetDestroyed',
        'Page.frameNavigated',
      ],
    },
    'origin_revision_test.rs': {
      sent: [
        'Target.setDiscoverTargets',
        'Target.getTargets',
        'Target.getTargetInfo',
        'Target.attachToTarget',
        'Target.detachFromTarget',
        'Page.getFrameTree',
        'Fetch.disable',
      ],
      events: [
        'Target.targetCreated',
        'Target.targetInfoChanged',
        'Target.attachedToTarget',
        'Target.detachedFromTarget',
        'Target.targetDestroyed',
        'Page.frameNavigated',
      ],
    },
    'extension_frame_test.rs': {
      sent: ['Target.getTargets', 'Target.getTargetInfo', 'Target.attachToTarget'],
      events: ['Target.targetInfoChanged'],
    },
    'iframe_ancestor_test.rs': {
      sent: [
        'Target.getTargets',
        'Target.getTargetInfo',
        'Target.attachToTarget',
        'Page.getFrameTree',
        'Runtime.evaluate',
      ],
      events: [
        'Target.targetCreated',
        'Target.targetInfoChanged',
        'Target.attachedToTarget',
        'Target.detachedFromTarget',
        'Target.targetDestroyed',
        'Page.frameNavigated',
        'Page.loadEventFired',
      ],
    },
    'page_scope_retry_test.rs': {
      sent: ['Target.attachToTarget', 'Page.enable', 'DOM.getDocument'],
      events: ['Target.detachedFromTarget'],
    },
    'unplaceable_test.rs': {
      sent: [
        'Page.getFrameTree',
        'Page.createIsolatedWorld',
        'DOM.getDocument',
        'Runtime.evaluate',
        'Accessibility.getFullAXTree',
        'Page.captureScreenshot',
      ],
      events: ['Log.entryAdded'],
    },
    'nested_oopif_test.rs': {
      sent: [
        'Target.setDiscoverTargets',
        'Target.getTargets',
        'Target.getTargetInfo',
        'Target.attachToTarget',
        'Page.getFrameTree',
        'Page.navigate',
        'Page.enable',
        'Network.enable',
        'Runtime.enable',
        'Runtime.evaluate',
      ],
      events: ['Target.attachedToTarget', 'Target.targetCreated', 'Target.targetInfoChanged'],
    },
    'seal_boundary_test.rs': {
      sent: [
        'Browser.getVersion',
        'Page.enable',
        'Page.getFrameTree',
        'Page.getNavigationHistory',
        'Page.navigate',
        'Page.reload',
        'Page.stopLoading',
      ],
      events: [
        'Page.frameNavigated',
        'Runtime.executionContextsCleared',
        'Runtime.executionContextCreated',
        'Network.requestWillBeSent',
        'Network.loadingFailed',
        'Network.webSocketFrameReceived',
        'Page.frameStartedNavigating',
        'Page.navigatedWithinDocument',
        'Audits.issueAdded',
        'Log.entryAdded',
        'Page.javascriptDialogOpening',
        'Network.responseReceived',
        'Fetch.requestPaused',
      ],
    },
    'sealed_recovery_test.rs': {
      sent: ['Target.attachToTarget', 'Network.getResponseBody', 'Network.getRequestPostData'],
      events: [
        'Audits.issueAdded',
        'Fetch.requestPaused',
        'Network.loadingFailed',
        'Network.requestWillBeSent',
        'Network.requestWillBeSentExtraInfo',
        'Network.responseReceived',
        'Network.responseReceivedExtraInfo',
        'Page.frameAttached',
        'Page.frameNavigated',
        'Page.frameStartedNavigating',
        'Page.frameStoppedLoading',
      ],
    },
    'sealed_test.rs': {
      sent: [
        'Performance.enable',
        'Audits.enable',
        'CSS.enable',
        'DOM.enable',
        'Page.enable',
        'Emulation.setDeviceMetricsOverride',
        'Debugger.enable',
        'Page.getFrameTree',
        'Page.getResourceTree',
        'Emulation.setFocusEmulationEnabled',
        'Emulation.setEmulatedMedia',
        'Fetch.enable',
        'DOM.getDocument',
        'Runtime.evaluate',
        'Runtime.addBinding',
        'Emulation.setTouchEmulationEnabled',
        'Target.setAutoAttach',
        'Page.handleJavaScriptDialog',
        'Audits.getEncodedResponse',
        'Runtime.enable',
        'Log.enable',
        'Network.enable',
        'Page.captureScreenshot',
        'DOM.describeNode',
      ],
      events: [
        'Page.frameNavigated',
        'Page.frameDetached',
        'Accessibility.nodesUpdated',
        'Performance.metrics',
        'Target.attachedToTarget',
        'Audits.issueAdded',
        'CSS.styleSheetAdded',
        'DOM.documentUpdated',
        'Runtime.executionContextCreated',
        'Fetch.requestPaused',
        'Network.requestWillBeSent',
        'Network.requestIntercepted',
        'Network.requestWillBeSentExtraInfo',
        'Network.responseReceivedExtraInfo',
        'Page.javascriptDialogOpening',
        'Page.javascriptDialogClosed',
        'Debugger.scriptParsed',
        'Runtime.bindingCalled',
        'Media.playerEventsAdded',
      ],
    },
    'discovery_test.rs': {
      sent: ['Network.enable', 'Target.getTargets', 'Target.setDiscoverTargets'],
      events: [
        'Network.requestWillBeSent',
        'Target.targetCreated',
        'Target.targetDestroyed',
        'Target.targetInfoChanged',
      ],
    },
    'discovery.rs': {
      sent: ['Target.getTargets', 'Target.setDiscoverTargets'],
      events: ['Target.targetCreated', 'Target.targetDestroyed', 'Target.targetInfoChanged'],
    },
    'frame_carrier_test.rs': {
      sent: ['Page.getFrameTree', 'Page.getResourceTree'],
      events: ['Page.frameAttached', 'Page.frameNavigated', 'Runtime.executionContextCreated'],
    },
    'worker_records_test.rs': {
      sent: [
        'Browser.getVersion',
        'Target.detachFromTarget',
        'Target.getTargetInfo',
        'Target.getTargets',
      ],
      events: [
        'Log.entryAdded',
        'Target.attachedToTarget',
        'Target.targetCreated',
        'Target.targetInfoChanged',
      ],
    },
    'worker_listing_test.rs': {
      sent: [
        'Network.enable',
        'Page.enable',
        'Page.getFrameTree',
        'Page.getResourceTree',
        'Runtime.enable',
        'Runtime.evaluate',
        'Runtime.runIfWaitingForDebugger',
        'Target.attachToTarget',
        'Target.detachFromTarget',
        'Target.getTargetInfo',
        'Target.getTargets',
        'Target.setAutoAttach',
        'Target.setDiscoverTargets',
      ],
      events: [
        'Network.requestWillBeSent',
        'Page.domContentEventFired',
        'Page.frameAttached',
        'Page.frameNavigated',
        'Page.frameStoppedLoading',
        'Page.loadEventFired',
        'Runtime.executionContextCreated',
        'Runtime.executionContextsCleared',
        'Target.attachedToTarget',
        'Target.detachedFromTarget',
        'Target.targetCreated',
        'Target.targetDestroyed',
        'Target.targetInfoChanged',
      ],
    },
  };
  const exactPeers = [
    'browser_close_parity_test.rs',
    'tab_control_lifetime_test.rs',
    'command_ownership_test.rs',
    'browser_cache_test.rs',
    'command_scope_test.rs',
    'iframe_error_swap_test.rs',
    'client_issued_test.rs',
    'pause_ownership_test.rs',
    'pause_disable_test.rs',
  ];
  for (const file of exactPeers) assert.ok(scripted[file], `${file} needs a per-file inventory`);
  for (const method of ['Target.createTarget', 'Target.closeTarget', 'Page.getFrameTree'])
    assert.ok(scripted['tab_control_lifetime_test.rs'].sent.includes(method));
  for (const method of ['Target.activateTarget', 'Target.closeTarget', 'Page.close'])
    assert.ok(scripted['command_ownership_test.rs'].sent.includes(method));
  const treeReads = ['Page.getFrameTree', 'Page.getResourceTree'];
  const dispatch = client.split('fn tree_read(', 2)[1]?.split('\n}', 1)[0];
  assert.deepEqual(literals(dispatch ?? '').sort(), treeReads);
  for (const method of treeReads) assert.ok(scripted['sealed_test.rs'].sent.includes(method));
  for (const [file, { sent, events: scriptedEvents }] of Object.entries(scripted)) {
    const text = await readFile(path.join(root, 'crates/cdp-client/src', file), 'utf8');
    const found = new Set(literals(text));
    if (exactPeers.includes(file))
      assert.deepEqual(found, new Set([...sent, ...scriptedEvents]), file);
    for (const method of sent) {
      assert.ok(found.has(method), `${file} scripts ${method}`);
      assert.ok(classified.has(method), `${file}: ${method} is classified`);
    }
    for (const event of scriptedEvents) {
      assert.ok(found.has(event), `${file} scripts ${event}`);
      assert.ok(events.has(event) && !classified.has(event), `${file}: ${event} is an event`);
    }
  }
  assert.ok(used.has('Runtime.evaluate'));
  assert.ok(used.has('Fetch.fulfillRequest'));
  assert.ok(used.has('Target.createTarget'));
  assert.deepEqual(
    [...new Set(missing)].sort(),
    [],
    'classify new method literals before sending them'
  );
});
