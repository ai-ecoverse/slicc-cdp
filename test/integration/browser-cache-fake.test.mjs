import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import test, { before } from 'node:test';
import { fakeCdp } from './fake-cdp.mjs';
import { guarded, observer } from './guard-client.mjs';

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

async function withRoutes(body, inventory = () => undefined) {
  const browserContextIds = ['CREATED'];
  const recorded = [];
  const backend = await fakeCdp({
    answers: {
      'Target.createBrowserContext': { browserContextId: 'CREATED' },
      'Target.getBrowserContexts': { browserContextIds },
    },
    intercept: (message, send) => {
      if (message.method !== 'Target.getBrowserContexts') return false;
      const reply = inventory();
      if (!reply) return false;
      send({ id: message.id, ...reply });
      return true;
    },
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
    await body({ client, backend, routes, recorded, browserContextIds });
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

test('client routes keep context disposal and page management scoped', async () => {
  await withRoutes(async ({ client, backend, routes }) => {
    const [, page] = routes.find(([name]) => name === 'PAGE');
    backend.targets.push({ targetId: 'OTHER', url: 'https://other.example/' });
    const { browserContextId } = await client.send('Target.createBrowserContext');
    const before = backend.calls.length;
    for (const [, session] of routes) {
      for (const [method, params] of [
        ['Browser.setPermission', { permission: { name: 'geolocation' }, setting: 'granted' }],
        ['Extensions.getStorageItems', { id: 'E' }],
        ['Tracing.getCategories', {}],
        ['ServiceWorker.stopAllWorkers', {}],
        ['Target.disposeBrowserContext', { browserContextId: 'OTHER' }],
      ])
        await assert.rejects(client.send(method, params, session), /slicc: refused:/);
    }
    await assert.rejects(client.send('Page.close'), /slicc: refused:/);
    for (const method of ['Target.activateTarget', 'Target.closeTarget']) {
      for (const [, session] of routes.slice(2))
        await assert.rejects(client.send(method, { targetId: 'PAGE' }, session), /slicc: refused:/);
      await assert.rejects(client.send(method, { targetId: 'OTHER' }, page), /slicc: refused:/);
    }
    await assert.rejects(
      client.send('Target.activateTarget', { targetId: 'OTHER' }),
      /slicc: refused:/
    );
    const queries = new Set(['Target.getTargetInfo', 'Target.getTargets', 'Page.getFrameTree']);
    assert.deepEqual(
      backend.calls.slice(before).filter((c) => !queries.has(c.method)),
      []
    );
    await client.send('Target.activateTarget', { targetId: 'PAGE' });
    await client.send('Target.disposeBrowserContext', { browserContextId });
    await assert.rejects(
      client.send('Target.disposeBrowserContext', { browserContextId }),
      /slicc: refused:/
    );
    assert.equal(
      backend.calls.filter((c) => c.method === 'Target.disposeBrowserContext').length,
      1
    );
    assert.equal(backend.calls.filter((c) => c.method === 'Target.activateTarget').length, 1);
  });
});

for (const [scope, own, origin] of [
  ['an owned context', true, undefined],
  ['an ordinary origin', false, 'https://ordinary.example'],
  ['an ordinary origin in an owned context', true, 'https://ordinary.example'],
]) {
  test(`stock permission commands are forwarded for ${scope}`, async () => {
    await withRoutes(async ({ client, backend }) => {
      const context = own ? await client.send('Target.createBrowserContext') : {};
      const params = { ...context, ...(origin ? { origin } : {}) };
      const expected = [
        ['Browser.grantPermissions', { ...params, permissions: ['geolocation'] }],
        [
          'Browser.setPermission',
          { ...params, permission: { name: 'geolocation' }, setting: 'granted' },
        ],
      ];
      if (own && !origin) expected.push(['Browser.resetPermissions', context]);
      const at = backend.calls.length;
      for (const [method, payload] of expected) await client.send(method, payload);
      assert.deepEqual(
        backend.calls.slice(at).map(({ method, params }) => [method, params]),
        expected
      );
    });
  });
}

for (const [state, reply, dispose] of [
  ['missing inventory field', { result: {} }, false],
  ['empty inventory', { result: { browserContextIds: [] } }, false],
  ['duplicate inventory IDs', { result: { browserContextIds: ['CREATED', 'CREATED'] } }, false],
  ['successful disposal', undefined, true],
  [
    'unavailable inventory at disposal',
    { error: { code: -32601, message: 'Method not found' } },
    true,
  ],
]) {
  test(`stock permission commands keep their context after ${state}`, async () => {
    await withRoutes(
      async ({ client, backend }) => {
        const context = await client.send('Target.createBrowserContext');
        if (!dispose) await client.send('Target.getBrowserContexts');
        else if (reply)
          await assert.rejects(
            client.send('Target.disposeBrowserContext', context),
            /slicc: refused:/
          );
        else await client.send('Target.disposeBrowserContext', context);
        const at = backend.calls.length;
        const expected = [
          ['Browser.grantPermissions', { ...context, permissions: ['geolocation'] }],
          [
            'Browser.setPermission',
            { ...context, permission: { name: 'geolocation' }, setting: 'granted' },
          ],
          ['Browser.resetPermissions', context],
        ];
        for (const [method, params] of expected) await client.send(method, params);
        assert.deepEqual(
          backend.calls.slice(at).map(({ method, params }) => [method, params]),
          expected
        );
      },
      () => reply
    );
  });
}

for (const url of ['https://seven.sliccy.ai/doc', 'https://ordinary.example/', 'about:blank']) {
  test(`the browser route closes an eligible observer-created tab at ${url} without prior control`, async () => {
    await withRoutes(async ({ client, backend }) => {
      const reader = await observer(backend.url);
      try {
        const { targetId } = await reader.send('Target.createTarget', {
          url,
        });
        if (url.startsWith('https://seven.'))
          await assert.rejects(
            client.send('Target.attachToTarget', { targetId, flatten: true }),
            /slicc: refused:/
          );
        await assert.rejects(client.send('Target.activateTarget', { targetId }), /slicc: refused:/);
        assert.deepEqual(await client.send('Target.closeTarget', { targetId }), { success: true });
        const { targetInfos } = await reader.send('Target.getTargets');
        assert.equal(
          targetInfos.some((info) => info.targetId === targetId),
          false
        );
        assert.equal(
          backend.calls.filter(
            (call) => call.method === 'Target.closeTarget' && call.params.targetId === targetId
          ).length,
          1
        );
      } finally {
        await reader.close();
      }
    });
  });
}

test('download cancellation uses the browser route and not page, child or worker sessions', async () => {
  await withRoutes(async ({ client, backend, routes }) => {
    const method = 'Browser.cancelDownload';
    for (const [, session] of routes.slice(1))
      await assert.rejects(client.send(method, { guid: 'D' }, session), /slicc: refused:/);
    assert.deepEqual(
      backend.calls.filter((c) => c.method === method),
      []
    );
    for (const params of [{ guid: 'D' }, { guid: 'D', browserContextId: 'NAMED' }])
      await client.send(method, params);
    assert.deepEqual(
      backend.calls.filter((c) => c.method === method).map((c) => [c.params, c.sessionId]),
      [
        [{ guid: 'D' }, undefined],
        [{ guid: 'D', browserContextId: 'NAMED' }, undefined],
      ]
    );
  });
});

test('a context absent at disposal is no longer owned if its ID returns', async () => {
  await withRoutes(async ({ client, backend, browserContextIds }) => {
    const created = await client.send('Target.createBrowserContext');
    browserContextIds.length = 0;
    await assert.rejects(client.send('Target.disposeBrowserContext', created), /slicc: refused:/);
    browserContextIds.push(created.browserContextId);
    await assert.rejects(client.send('Target.disposeBrowserContext', created), /slicc: refused:/);
    assert.equal(
      backend.calls.some((call) => call.method === 'Target.disposeBrowserContext'),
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
