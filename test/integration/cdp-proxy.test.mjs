import assert from 'node:assert/strict';
import { connect } from 'node:net';
import test from 'node:test';
import { cdpProxy } from './cdp-proxy.mjs';
import { fakeCdp } from './fake-cdp.mjs';

test('attach delay belongs to the newly created target, not an inventory probe', {
  timeout: 5000,
}, async () => {
  const backend = await fakeCdp();
  backend.targets.push({ targetId: 'OLD', type: 'page', url: 'about:blank' });
  const proxy = await cdpProxy(backend.url, { delayGuardAttachMs: 500 });
  const socket = new WebSocket(proxy.url);
  try {
    await new Promise((resolve, reject) => {
      socket.onopen = resolve;
      socket.onerror = reject;
    });
    const pair = (id, method, params) =>
      new Promise((resolve) => {
        const replies = [];
        socket.onmessage = ({ data }) => {
          const message = JSON.parse(data);
          if (message.id === id || message.id === id + 1) replies.push(message);
          if (replies.length === 2) resolve(replies);
        };
        socket.send(JSON.stringify({ id, method, params }));
        socket.send(JSON.stringify({ id: id + 1, method: 'Target.getTargets', params: {} }));
      });
    const attach = (id, targetId) => pair(id, 'Target.attachToTarget', { targetId, flatten: true });
    const old = await attach(1, 'OLD');
    assert.deepEqual(
      old.map((msg) => msg.id),
      [1, 2]
    );
    assert.ok(old[0].result.sessionId);
    const [created] = await pair(3, 'Target.createTarget', { url: 'about:blank' });
    const fresh = await attach(5, created.result.targetId);
    assert.deepEqual(
      fresh.map((msg) => msg.id),
      [6, 5]
    );
    assert.ok(fresh[1].result.sessionId);
  } finally {
    socket.close();
    await proxy.close();
    await backend.close();
  }
});

for (const split of [false, true]) {
  test(`proxy declines compression negotiation (${split ? 'split' : 'complete'} upgrade)`, {
    timeout: 5000,
  }, async () => {
    let observed;
    const upgraded = new Promise((resolve) => {
      observed = resolve;
    });
    const backend = await fakeCdp({ onUpgrade: observed });
    const proxy = await cdpProxy(backend.url);
    const url = new URL(proxy.url);
    const socket = connect(Number(url.port), url.hostname);
    try {
      await new Promise((resolve, reject) => {
        socket.once('connect', resolve);
        socket.once('error', reject);
      });
      const request = `GET ${url.pathname} HTTP/1.1\r\nHost: ${url.host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Extensions: permessage-deflate\r\n\r\n`;
      if (split) {
        const at = request.indexOf('sions:');
        socket.write(request.slice(0, at));
        await new Promise((resolve) => setTimeout(resolve, 20));
        socket.write(request.slice(at));
      } else socket.write(request);
      assert.equal((await upgraded)['sec-websocket-extensions'], undefined);
    } finally {
      socket.destroy();
      await proxy.close();
      await backend.close();
    }
  });
}
