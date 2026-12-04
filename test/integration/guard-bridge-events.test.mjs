import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import test, { before } from 'node:test';
import { fakeCdp } from './fake-cdp.mjs';
import { guarded } from './guard-client.mjs';

before(() => {
  execFileSync(
    'cargo',
    ['build', '--locked', '-p', 'slicc-cdp-client', '--example', 'guard_bridge'],
    { stdio: 'inherit' }
  );
});

test('guard bridge releases observed attached metadata before its response', {
  timeout: 60000,
}, async () => {
  const backend = await fakeCdp({ attachEvents: true });
  let client;
  try {
    client = await guarded(backend.url, 'https://private.example.invalid', {
      variant: 'prompt',
      detachDelay: 0,
    });
    const { targetId } = await client.send('Target.createTarget', { url: 'about:blank' });
    const { sessionId } = await client.send('Target.attachToTarget', { targetId, flatten: true });
    const attached = client.events.find(
      (event) => event.method === 'Target.attachedToTarget' && event.params.sessionId === sessionId
    );
    assert(attached, 'the call must not resolve before its already-observed attached event');
    assert.equal(attached.params.targetInfo.targetId, targetId);
    assert.equal(attached.params.targetInfo.url, 'about:blank');
    assert.equal(attached.params.targetInfo.title, 'about:blank');
  } finally {
    await client?.close();
    await backend.close();
  }
});

test('guard bridge publishes an error-stage response pause once and accepts its answer', async () => {
  let owner;
  const backend = await fakeCdp({
    onCommand(message, event) {
      if (message.method === 'Fetch.enable' && message.sessionId === owner)
        event('Fetch.requestPaused', {
          requestId: 'R',
          frameId: 'F',
          resourceType: 'Fetch',
          request: { url: 'https://ordinary.example/', method: 'GET', headers: {} },
          responseErrorReason: 'Failed',
        });
    },
  });
  let client;
  try {
    client = await guarded(backend.url, 'https://private.example.invalid', {
      variant: 'prompt',
      detachDelay: 0,
    });
    const { targetId } = await client.send('Target.createTarget', { url: 'about:blank' });
    ({ sessionId: owner } = await client.send('Target.attachToTarget', {
      targetId,
      flatten: true,
    }));
    const match = (event) => event.method === 'Fetch.requestPaused' && event.sessionId === owner;
    const notice = client.waitEvent(match, 2000);
    await client.send('Fetch.enable', { patterns: [{ requestStage: 'Response' }] }, owner);
    const { params } = await notice;
    assert.equal(params.responseErrorReason, 'Failed');
    await client.send('Fetch.continueResponse', { requestId: params.requestId }, owner);
    await assert.rejects(
      client.send('Fetch.continueResponse', { requestId: params.requestId }, owner)
    );
    assert.equal(client.events.filter(match).length, 1);
    assert.equal(
      backend.calls.filter((call) => call.method === 'Fetch.continueResponse').length,
      1
    );
  } finally {
    await client?.close();
    await backend.close();
  }
});
