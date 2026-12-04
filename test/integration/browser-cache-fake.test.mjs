import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import test, { before } from 'node:test';
import { fakeCdp } from './fake-cdp.mjs';
import { guarded } from './guard-client.mjs';

const REFUSAL = "slicc: refused: Network.clearBrowserCache would clear seven's cache\n";
const PERSISTENT = 'slicc: refused: persistent page capabilities are not supported by slicc-cdp\n';
const TARGETS = [
  { targetId: 'PAGE', url: 'https://ordinary.example/' },
  { targetId: 'CHILD', type: 'iframe', parentFrameId: 'PAGE', url: 'https://child.example/' },
  { targetId: 'WORKER', type: 'worker', url: 'https://ordinary.example/worker.js' },
  { targetId: 'SHARED', type: 'shared_worker', url: 'https://ordinary.example/shared.js' },
  { targetId: 'SERVICE', type: 'service_worker', url: 'https://ordinary.example/sw.js' },
];

before(() => {
  execFileSync(
    'cargo',
    ['build', '--locked', '-p', 'slicc-cdp-client', '--example', 'guard_bridge'],
    {
      stdio: 'inherit',
    }
  );
});

async function withRoutes(body) {
  const recorded = [];
  const backend = await fakeCdp({
    onCommand: (message) => {
      if (/^Network\.(clearBrowserCache|setCacheDisabled)$/.test(message.method))
        recorded.push({ method: message.method, sessionId: message.sessionId });
    },
  });
  assert.ok(backend.port < 9222 || backend.port > 9229, `fake port ${backend.port}`);
  backend.targets.push(...TARGETS.map((target) => ({ ...target })));
  let client;
  try {
    client = await guarded(backend.url, 'https://private.example.invalid', {
      variant: 'prompt',
      detachDelay: 0,
    });
    const routes = [['browser', undefined]];
    for (const { targetId } of TARGETS) {
      const { sessionId } = await client.send('Target.attachToTarget', {
        targetId,
        flatten: true,
      });
      assert.ok(sessionId, targetId);
      routes.push([targetId, sessionId]);
    }
    await body({ client, backend, routes, recorded });
  } finally {
    await client?.close();
    await backend.close();
  }
}

const refusedWith = (expected, label) => (error) => {
  assert.equal(error.message, expected, label);
  return true;
};

test('fake: Network.clearBrowserCache is refused before forwarding on browser, page, child, worker and service worker sessions', async () => {
  await withRoutes(async ({ client, backend, routes, recorded }) => {
    for (const [label, sessionId] of routes) {
      await assert.rejects(
        client.send('Network.clearBrowserCache', {}, sessionId),
        refusedWith(REFUSAL, label)
      );
    }
    assert.deepEqual(recorded, []);
    assert.equal(
      backend.calls.some((call) => call.method === 'Network.clearBrowserCache'),
      false
    );
  });
});

test('fake: Network.setCacheDisabled keeps its refusal on every session', async () => {
  await withRoutes(async ({ client, backend, routes, recorded }) => {
    for (const [label, sessionId] of routes) {
      await assert.rejects(
        client.send('Network.setCacheDisabled', { cacheDisabled: true }, sessionId),
        refusedWith(PERSISTENT, label)
      );
    }
    assert.deepEqual(recorded, []);
    assert.equal(
      backend.calls.some((call) => call.method === 'Network.setCacheDisabled'),
      false
    );
  });
});
