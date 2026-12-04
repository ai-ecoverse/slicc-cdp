import assert from 'node:assert/strict';
import test from 'node:test';
import { fakeCdp } from './fake-cdp.mjs';
import { guarded } from './guard-client.mjs';
import { observeErrorFrameSnapshot, observeNestedExtensionDetail } from './guard-diagnostics.mjs';

async function eventReached(events, predicate, label, ms = 5000) {
  const deadline = Date.now() + ms;
  while (!events.some(predicate)) {
    if (Date.now() >= deadline)
      throw new Error(`${label} did not reach the client within ${ms} ms`);
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
}

test('the C8 snapshot diagnostic reports only shape and preserves caller results', async () => {
  const marker = 'diagnostic-fixture-marker';
  const session = 'diagnostic-fixture-session';
  const error = Object.assign(new Error(marker), { cdp: { code: -32000, message: marker } });
  const malformed = { root: { nodeName: marker }, sessionId: session };
  const args = ['DOM.getDocument', { depth: 1 }, session];
  for (const loggerFails of [false, true]) {
    const replies = [{ root: { nodeName: '#document' } }, malformed, error];
    const seen = [];
    const send = observeErrorFrameSnapshot(
      async () => {
        const reply = replies.shift();
        if (reply === error) throw error;
        return reply;
      },
      (summary) => {
        seen.push(summary);
        if (loggerFails) throw new Error('logger failed');
      }
    );
    assert.equal((await send(...args)).root.nodeName, '#document');
    assert.equal(await send(...args), malformed);
    await assert.rejects(send(...args), (caught) => caught === error);
    const output = JSON.stringify(seen);
    assert.ok(
      !output.includes(marker) && !output.includes(session),
      'diagnostic was not sanitized'
    );
    assert.deepEqual(seen, [
      { method: args[0], stage: 'reply', root: true, document: false, category: 'unexpected-root' },
      {
        method: args[0],
        stage: 'error',
        root: false,
        document: false,
        code: -32000,
        category: 'protocol-error',
      },
    ]);
  }
});

test('the nested extension detail diagnostic distinguishes refusals from backend lookup failures', async () => {
  for (const [message, category] of [
    ["slicc: refused: slicc can't keep seven's origin out of this target", 'abandoned'],
    ['slicc: refused: fixture-marker', 'guard-refusal'],
    ['Target.getTargetInfo: fixture-marker', 'backend-error'],
    ['fixture-marker', 'transport-error'],
  ]) {
    const error = Object.assign(new Error(message), { cdp: { code: -32000 } });
    const seen = [];
    const send = observeNestedExtensionDetail(
      async () => {
        throw error;
      },
      (summary) => seen.push(summary)
    );
    await assert.rejects(
      send('Target.getTargetInfo', { targetId: 'fixture-target' }, 'fixture-session'),
      (caught) => caught === error
    );
    assert.deepEqual(seen, [
      { method: 'Target.getTargetInfo', stage: 'error', code: -32000, category },
    ]);
  }
});

for (const renderer of ['inline', 'remote', 'swapped', 'swap during read']) {
  const remote = renderer !== 'inline';
  const name =
    renderer === 'swap during read'
      ? 'a child swap during the origin read is read again and keeps the parent readable'
      : `settled ordinary parent of a failed ${renderer} child`;
  test(`C8.iframe-error: ${name}`, async (t) => {
    const ordinary = 'https://ordinary.test';
    const failed = 'http://nonexistent.invalid/';
    const childFrames = [];
    const root = { nodeId: 1, nodeType: 9, nodeName: '#document' };
    let framed;
    let socket;
    let swap;
    const fake = await fakeCdp({
      childFrames,
      attachEvents: renderer === 'swapped' || renderer === 'swap during read',
      answers: { 'DOM.getDocument': { root } },
      intercept(message, send) {
        socket = send;
        if (
          message.method === 'Page.getFrameTree' &&
          fake.calls.at(-1)?.target === 'CHILD' &&
          swap
        ) {
          swap();
          swap = undefined;
        }
        if (
          message.method !== 'Runtime.evaluate' ||
          message.params.expression !== 'Boolean(document.body)'
        )
          return false;
        send({
          id: message.id,
          sessionId: message.sessionId,
          result: { result: { type: 'boolean', value: true } },
        });
        return true;
      },
      onCommand({ method, params }, event) {
        if (method !== 'Page.navigate' || !params.url.startsWith(`${ordinary}/framed?`)) return;
        framed = () => {
          const frame = {
            id: 'CHILD',
            parentId: 'P',
            loaderId: 'LE',
            url: 'chrome-error://chromewebdata/',
            securityOrigin: '://',
            unreachableUrl: failed,
          };
          event('Page.frameAttached', { frameId: 'CHILD', parentFrameId: 'P' });
          event('Network.requestWillBeSent', {
            frameId: 'CHILD',
            loaderId: 'LE',
            type: 'Document',
            requestId: 'R',
            request: { url: failed },
          });
          event('Network.loadingFailed', {
            requestId: 'R',
            type: 'Document',
            errorText: 'net::ERR_NAME_NOT_RESOLVED',
          });
          if (remote)
            fake.targets.push({
              targetId: 'CHILD',
              type: 'iframe',
              parentFrameId: 'P',
              url: failed,
              tree: { frame },
            });
          else childFrames.push({ frame });
          if (renderer === 'swapped' || renderer === 'swap during read') {
            const targetInfo = {
              targetId: 'CHILD',
              type: 'iframe',
              parentId: 'P',
              parentFrameId: 'P',
              browserContextId: 'CTX',
              attached: false,
            };
            socket({
              method: 'Target.targetCreated',
              params: { targetInfo: { ...targetInfo, url: '' } },
            });
            socket({
              method: 'Target.targetInfoChanged',
              params: { targetInfo: { ...targetInfo, url: failed } },
            });
          }
          const detach = () => event('Page.frameDetached', { frameId: 'CHILD', reason: 'swap' });
          if (renderer === 'swap during read') swap = detach;
          else if (remote) detach();
          else event('Page.frameNavigated', { frame });
        };
      },
    });
    fake.targets.push({ targetId: 'P', type: 'page', url: `${ordinary}/doc` });
    const client = await guarded(fake.url, 'https://protected.test', {
      variant: 'prompt',
      detachDelay: 0,
    });
    const send = observeErrorFrameSnapshot(client.send, (reply) =>
      t.diagnostic(JSON.stringify(reply))
    );
    try {
      const attach = () => send('Target.attachToTarget', { targetId: 'P', flatten: true });
      const { sessionId } = await attach();
      await send('Page.enable', {}, sessionId);
      await send('Network.enable', {}, sessionId);
      await send(
        'Page.navigate',
        { url: `${ordinary}/framed?url=${encodeURIComponent(failed)}` },
        sessionId
      );
      framed();
      await eventReached(
        client.events,
        (e) => e.method === 'Network.loadingFailed' && e.sessionId === sessionId,
        'Network.loadingFailed for the child document'
      );
      assert.ok((await attach()).sessionId);
      if (renderer === 'swap during read') {
        assert.equal(swap, undefined);
        const reads = fake.calls.filter(
          (call) => call.method === 'Page.getFrameTree' && call.target === 'CHILD'
        );
        assert.equal(reads.filter((call) => call.sessionId === reads[0].sessionId).length, 2);
      }
      const reply = await send('DOM.getDocument', { depth: 1 }, sessionId);
      assert.deepEqual(reply, { root });
      const read = await send(
        'Runtime.evaluate',
        { expression: 'Boolean(document.body)', returnByValue: true },
        sessionId
      );
      assert.equal(read.result.value, true);
      await send('Page.navigate', { url: `${ordinary}/doc` }, sessionId);
    } finally {
      await client.close();
      await fake.close();
    }
  });
}

for (const unreachableUrl of ['', 'https://protected.test/doc', 'https://different.test/doc']) {
  test(`remote error root needs its own matching ordinary destination: ${unreachableUrl || 'unknown'}`, async () => {
    const fake = await fakeCdp();
    fake.targets.push(
      { targetId: 'P', type: 'page', url: 'https://ordinary.test/' },
      {
        targetId: 'CHILD',
        type: 'iframe',
        parentFrameId: 'P',
        url: 'https://missing.test/doc',
        tree: {
          frame: {
            id: 'CHILD',
            parentId: 'P',
            loaderId: 'LE',
            url: 'chrome-error://chromewebdata/',
            securityOrigin: '://',
            unreachableUrl,
          },
        },
      }
    );
    const client = await guarded(fake.url, 'https://protected.test', {
      variant: 'prompt',
      detachDelay: 0,
    });
    try {
      const { sessionId } = await client.send('Target.attachToTarget', {
        targetId: 'P',
        flatten: true,
      });
      await assert.rejects(
        client.send('DOM.getDocument', { depth: 1 }, sessionId),
        /slicc: refused:/
      );
      assert.ok(!fake.calls.some((call) => call.method === 'DOM.getDocument'));
    } finally {
      await client.close();
      await fake.close();
    }
  });
}

for (const ordinary of [false, true]) {
  test(`page scope error frame ${ordinary ? 'ordinary' : 'protected'}`, async () => {
    const childFrames = [
      {
        frame: {
          id: 'CHILD',
          parentId: 'P',
          loaderId: 'LC',
          url: 'https://ordinary.test/child',
          securityOrigin: 'https://ordinary.test',
        },
      },
    ];
    const fake = await fakeCdp({ childFrames });
    fake.targets.push({ targetId: 'P', type: 'page', url: 'https://ordinary.test/' });
    const client = await guarded(fake.url, 'https://protected.test', {
      variant: 'prompt',
      detachDelay: 0,
    });
    try {
      const { sessionId } = await client.send('Target.attachToTarget', {
        targetId: 'P',
        flatten: true,
      });
      await client.send('DOM.getDocument', { depth: 1 }, sessionId);
      childFrames[0].frame = {
        id: 'CHILD',
        parentId: 'P',
        loaderId: 'LE',
        url: 'chrome-error://chromewebdata/',
        securityOrigin: '://',
        unreachableUrl: ordinary
          ? 'https://ordinary.test/missing'
          : 'https://protected.test/missing',
      };
      if (ordinary) await client.send('DOM.getDocument', { depth: 1 }, sessionId);
      else
        await assert.rejects(
          client.send('DOM.getDocument', { depth: 1 }, sessionId),
          /slicc: refused:/
        );
    } finally {
      await client.close();
      await fake.close();
    }
  });
}
