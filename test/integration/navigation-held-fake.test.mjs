import assert from 'node:assert/strict';
import path from 'node:path';
import test from 'node:test';
import { fakeCdp } from './fake-cdp.mjs';
import { kernelRunner, nativeRunner } from './runners.mjs';

const root = path.resolve(import.meta.dirname, '../..');
const native = path.join(root, 'target/debug');
const wasm = path.join(root, 'target/wasm32-wasip1/debug');
const binary = (name) => path.join(native, `${name}${process.platform === 'win32' ? '.exe' : ''}`);
const START = 'https://example.test/start';
const NEXT = 'https://example.test/next';
const REFUSAL = 'slicc: refused: this page or frame is protected';
const UNOWNED =
  'slicc: refused: this session has no record of that request. Use a request ID reported to this session.';
const HELD = `slicc: navigation held: slicc's Fetch.continueRequest for the document request was refused: ${REFUSAL}\n`;

async function setup(transport, mode) {
  const trail = [];
  let guard;
  let navigation;
  let releasedBy;
  const frame = (url, loaderId) => ({
    id: 'T',
    loaderId,
    url,
    securityOrigin: new URL(url).origin,
  });
  const release = (send, cause) => {
    if (!navigation) return;
    const { message } = navigation;
    navigation = undefined;
    releasedBy = cause;
    const committed = frame(NEXT, 'L2');
    Object.assign(backend.targets[0], { url: NEXT, loaderId: 'L2', frame: committed });
    send({
      id: message.id,
      sessionId: message.sessionId,
      result: { frameId: 'T', loaderId: 'L2' },
    });
    for (const sessionId of [message.sessionId, guard]) {
      send({
        sessionId,
        method: 'Page.frameNavigated',
        params: { frame: committed, type: 'Navigation' },
      });
      send({ sessionId, method: 'Page.loadEventFired', params: { timestamp: 1 } });
    }
  };
  const backend = await fakeCdp({
    attachEvents: true,
    intercept(message, send) {
      trail.push({ method: message.method, sessionId: message.sessionId, params: message.params });
      if (
        message.method === 'Fetch.enable' &&
        JSON.stringify(message.params?.patterns ?? []).includes('Document')
      ) {
        guard = message.sessionId;
        return false;
      }
      if (message.method === 'Page.navigate' && message.sessionId !== guard) {
        navigation = { message };
        send({
          sessionId: guard,
          method: 'Fetch.requestPaused',
          params: {
            requestId: 'NAV',
            networkId: 'NET',
            frameId: 'T',
            resourceType: 'Document',
            request: { url: message.params.url, method: 'GET', headers: {} },
          },
        });
        return true;
      }
      if (message.method === 'Fetch.continueRequest' && message.sessionId === guard) {
        const refuse = (text) =>
          send({
            id: message.id,
            sessionId: message.sessionId,
            error: { code: -32000, message: text },
          });
        if (mode === 'held') refuse(REFUSAL);
        else if (mode === 'late') {
          release(send, 'someone else');
          refuse(UNOWNED);
        } else {
          send({ id: message.id, sessionId: message.sessionId, result: {} });
          release(send, 'Fetch.continueRequest');
        }
        return true;
      }
      if (message.method === 'Fetch.disable' && message.sessionId === guard) {
        send({ id: message.id, sessionId: message.sessionId, result: {} });
        release(send, 'Fetch.disable');
        return true;
      }
      return false;
    },
  });
  backend.targets.push({ targetId: 'T', url: START, loaderId: 'L1', frame: frame(START, 'L1') });
  const runner =
    transport === 'native'
      ? nativeRunner(binary('playwright-cli'), binary('curlwright'), backend.url)
      : await kernelRunner(
          path.join(wasm, 'playwright-cli.wasm'),
          path.join(wasm, 'curlwright.wasm'),
          backend.url
        );
  const cwd = await runner.fresh();
  return {
    backend,
    runner,
    cwd,
    trail,
    guard: () => guard,
    releasedBy: () => releasedBy,
  };
}

function cleanup(trail, guard) {
  const answered = trail.findLastIndex(
    (call) => call.method === 'Fetch.continueRequest' && call.sessionId === guard
  );
  return trail
    .slice(answered + 1)
    .filter((call) => call.method === 'Fetch.disable' || call.method === 'Target.detachFromTarget')
    .map((call) => {
      const session = call.method === 'Fetch.disable' ? call.sessionId : call.params?.sessionId;
      return `${call.method}@${session === guard ? 'guard' : 'caller'}`;
    });
}

for (const transport of ['native', 'kernel']) {
  test(`a refused guard continue ends goto at once with the refusal and the cleanup releases it (${transport})`, {
    timeout: 120_000,
  }, async () => {
    const plain = await setup(transport, 'plain');
    let expected;
    try {
      const result = await plain.runner.playwright(['goto', NEXT], plain.cwd);
      assert.equal(result.code, 0, result.stderr);
      assert.equal(plain.releasedBy(), 'Fetch.continueRequest');
      expected = cleanup(plain.trail, plain.guard());
      assert.deepEqual(expected, [
        'Target.detachFromTarget@caller',
        'Fetch.disable@guard',
        'Target.detachFromTarget@guard',
      ]);
    } finally {
      await plain.runner.close();
      await plain.backend.close();
    }
    const held = await setup(transport, 'held');
    try {
      const began = Date.now();
      const result = await held.runner.playwright(['goto', NEXT], held.cwd);
      const elapsed = Date.now() - began;
      assert.notEqual(result.code, 0);
      assert.equal(result.stderr, HELD);
      assert.ok(elapsed < 20_000, `took ${elapsed} ms`);
      assert.equal(
        held.trail.filter(
          (call) => call.method === 'Fetch.continueRequest' && call.sessionId === held.guard()
        ).length,
        1
      );
      assert.equal(held.releasedBy(), 'Fetch.disable');
      assert.deepEqual(cleanup(held.trail, held.guard()), expected);
    } finally {
      await held.runner.close();
      await held.backend.close();
    }
  });

  test(`an error for a continue someone else already released does not fail a committed goto (${transport})`, {
    timeout: 120_000,
  }, async () => {
    const { backend, runner, cwd, releasedBy } = await setup(transport, 'late');
    try {
      const result = await runner.playwright(['goto', NEXT], cwd);
      assert.equal(result.code, 0, result.stderr);
      assert.match(result.stdout, /Navigated to https:\/\/example\.test\/next/);
      assert.equal(releasedBy(), 'someone else');
    } finally {
      await runner.close();
      await backend.close();
    }
  });
}
