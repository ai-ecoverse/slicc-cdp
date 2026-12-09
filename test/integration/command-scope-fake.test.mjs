import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import test, { before } from 'node:test';
import { fakeCdp } from './fake-cdp.mjs';
import { guarded } from './guard-client.mjs';

const SCOPE = 'slicc: refused: this command is outside the client command scope\n';
const NEVER_FORWARD = [
  'BackgroundService.clearEvents',
  'Emulation.addScreen',
  'Emulation.getScreenInfos',
  'Emulation.removeScreen',
  'Emulation.setPrimaryScreen',
  'Emulation.updateScreen',
  'Network.deleteDeviceBoundSession',
  'Network.enableDeviceBoundSessions',
  'ServiceWorker.stopAllWorkers',
  'Storage.getPrivateVerificationTokens',
  'Storage.getTrustTokens',
  'Browser.addMockCamera',
  'Browser.addPrivacySandboxEnrollmentOverride',
  'Browser.close',
  'Browser.crash',
  'Browser.crashGpuProcess',
  'Browser.executeBrowserCommand',
  'Browser.getBrowserCommandLine',
  'Browser.setDockTile',
  'Browser.setGlobalPrivacyControl',
  'Cast.*',
  'Extensions.*',
  'Memory.forciblyPurgeJavaScriptMemory',
  'Memory.getAllTimeSamplingProfile',
  'Memory.getDOMCountersForLeakDetection',
  'Memory.getBrowserSamplingProfile',
  'Memory.getSamplingProfile',
  'Memory.prepareForLeakDetection',
  'Memory.setPressureNotificationsSuppressed',
  'Memory.simulatePressureNotification',
  'Memory.startSampling',
  'Memory.stopSampling',
  'Network.clearBrowserCache',
  'PWA.changeAppUserSettings',
  'PWA.install',
  'PWA.launch',
  'PWA.launchFilesInApp',
  'PWA.openCurrentPageInApp',
  'PWA.uninstall',
  'Page.setDownloadBehavior',
  'Security.setIgnoreCertificateErrors',
  'Security.setOverrideCertificateErrors',
  'SystemInfo.getInfo',
  'SystemInfo.getProcessInfo',
  'Target.exposeDevToolsProtocol',
  'Target.getDevToolsTarget',
  'Target.openDevTools',
  'Target.sendMessageToTarget',
  'Target.setRemoteLocations',
  'Tethering.*',
  'Tracing.*',
];
const DOMAINS = {
  Cast: [
    'enable',
    'disable',
    'setSinkToUse',
    'startDesktopMirroring',
    'startTabMirroring',
    'stopCasting',
  ],
  Extensions: [
    'triggerAction',
    'loadUnpacked',
    'getExtensions',
    'uninstall',
    'getStorageItems',
    'removeStorageItems',
    'clearStorageItems',
    'setStorageItems',
  ],
  Tethering: ['bind', 'unbind'],
  Tracing: [
    'clone',
    'end',
    'flush',
    'getCategories',
    'getTrackEventDescriptor',
    'recordClockSyncMarker',
    'requestMemoryDump',
    'start',
  ],
};
const METHODS = NEVER_FORWARD.flatMap((entry) => {
  if (!entry.endsWith('.*')) return [entry];
  const domain = entry.slice(0, -2);
  return [...DOMAINS[domain], 'madeUpCommand'].map((name) => `${domain}.${name}`);
});
const TARGETS = [
  { targetId: 'PAGE', url: 'https://ordinary.example/' },
  { targetId: 'CHILD', type: 'iframe', parentFrameId: 'PAGE', url: 'https://child.example/' },
  { targetId: 'WORKER', type: 'worker', url: 'https://ordinary.example/worker.js' },
  { targetId: 'SHARED', type: 'shared_worker', url: 'https://ordinary.example/shared.js' },
  { targetId: 'SERVICE', type: 'service_worker', url: 'https://ordinary.example/sw.js' },
];

before(() => {
  for (const target of [[], ['--target', 'wasm32-wasip1']])
    execFileSync(
      'cargo',
      ['build', '--locked', '-p', 'slicc-cdp-client', '--example', 'guard_bridge', ...target],
      { stdio: 'inherit' }
    );
});

function params(method, targetId) {
  if (method === 'Page.setDownloadBehavior') return { behavior: 'deny' };
  return {
    targetId,
    manifestId: 'https://ordinary.example/manifest.json',
    id: 'E',
    sinkName: 'sink',
    port: 9300,
  };
}

async function withRoutes(transport, body) {
  const backend = await fakeCdp();
  assert.ok(backend.port < 9222 || backend.port > 9229, `fake port ${backend.port}`);
  backend.targets.push(...TARGETS.map((target) => ({ ...target })));
  const previous = process.env.SLICC_GUARD_TRANSPORT;
  let client;
  try {
    process.env.SLICC_GUARD_TRANSPORT = transport;
    client = await guarded(backend.url, 'https://private.example.invalid', {
      variant: 'prompt',
      detachDelay: 0,
    });
    const routes = [['browser', undefined, 'PAGE']];
    for (const { targetId } of TARGETS) {
      const { sessionId } = await client.send('Target.attachToTarget', {
        targetId,
        flatten: true,
      });
      assert.ok(sessionId, targetId);
      routes.push([targetId, sessionId, targetId]);
    }
    await body({ client, backend, routes });
  } finally {
    if (previous === undefined) delete process.env.SLICC_GUARD_TRANSPORT;
    else process.env.SLICC_GUARD_TRANSPORT = previous;
    await client?.close();
    await backend.close();
  }
}

for (const transport of ['native', 'wasi']) {
  test(`fake: ${transport} guard refuses the catalog command scope before forwarding on browser, page, child and worker routes`, {
    timeout: 600000,
  }, async () => {
    assert.equal(METHODS.length, 75);
    for (const method of METHODS) {
      await withRoutes(transport, async ({ client, backend, routes }) => {
        for (const [label, sessionId, targetId] of routes) {
          for (const sent of [{}, params(method, targetId)]) {
            await assert.rejects(
              client.send(method, sent, sessionId),
              (error) => {
                assert.match(error.message, /^slicc: refused: /, `${method} ${label}`);
                return true;
              },
              `${method} ${label}`
            );
          }
        }
        assert.deepEqual(
          backend.calls.filter((call) => call.method === method),
          [],
          method
        );
        await client.send('Target.getTargets');
        assert.ok(backend.calls.some((call) => call.method === 'Target.getTargets'));
      });
    }
  });

  test(`fake: ${transport} guard names the command scope for system and command-line reads`, {
    timeout: 120000,
  }, async () => {
    await withRoutes(transport, async ({ client, backend, routes }) => {
      for (const method of [
        'Browser.getBrowserCommandLine',
        'SystemInfo.getInfo',
        'SystemInfo.getProcessInfo',
      ]) {
        for (const [label, sessionId] of routes)
          await assert.rejects(client.send(method, {}, sessionId), (error) => {
            assert.equal(error.message, SCOPE, `${method} ${label}`);
            return true;
          });
        assert.equal(
          backend.calls.some((call) => call.method === method),
          false,
          method
        );
      }
    });
  });
}

const PERSISTENT = 'slicc: refused: persistent page capabilities are not supported by slicc-cdp\n';
const CANCEL = 'slicc: refused: download cancellation requires a browser route\n';

for (const transport of ['native', 'wasi']) {
  test(`fake: ${transport} guard keeps download behaviour and cancellation as they were`, {
    timeout: 120000,
  }, async () => {
    await withRoutes(transport, async ({ client, backend, routes }) => {
      const behaviours = [
        { behavior: 'deny' },
        { behavior: 'allow', downloadPath: '/downloads' },
        { behavior: 'default' },
      ];
      for (const [label, sessionId] of routes) {
        for (const behaviour of behaviours)
          await assert.rejects(
            client.send('Browser.setDownloadBehavior', behaviour, sessionId),
            (error) => {
              assert.equal(error.message, PERSISTENT, `${label} ${behaviour.behavior}`);
              return true;
            }
          );
        if (sessionId)
          await assert.rejects(
            client.send('Browser.cancelDownload', { guid: 'D' }, sessionId),
            (error) => {
              assert.equal(error.message, CANCEL, label);
              return true;
            }
          );
      }
      assert.equal(
        backend.calls.some((call) => call.method === 'Browser.setDownloadBehavior'),
        false
      );
      assert.equal(
        backend.calls.some((call) => call.method === 'Browser.cancelDownload'),
        false
      );
      assert.deepEqual(await client.send('Browser.cancelDownload', { guid: 'D' }), {});
      assert.deepEqual(
        backend.calls
          .filter((call) => call.method === 'Browser.cancelDownload')
          .map((call) => [call.params, call.sessionId]),
        [[{ guid: 'D' }, undefined]]
      );
    });
  });
}
