import assert from 'node:assert/strict';
import path from 'node:path';
import test from 'node:test';
import { fakeCdp } from './fake-cdp.mjs';
import { kernelRunner } from './runners.mjs';
import './watchdog.mjs';

const holder =
  '(while sleep 5; do echo || break; done) | playwright-cli -s har har-start --tab TAB /tmp/traffic.har > /tmp/har.log 2>&1 &';

async function until(what, check, ms = 60000) {
  const end = Date.now() + ms;
  for (;;) {
    const found = await check();
    if (found) return found;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
}

test('a backgrounded har-start fed by a sleep loop records across bash calls until har-stop in the kernel', async () => {
  const emitters = new Map();
  const backend = await fakeCdp({
    onCommand(message, emit) {
      if (message.sessionId) emitters.set(message.sessionId, emit);
    },
  });
  backend.targets.push({ targetId: 'TAB', url: 'https://example.test/', loaderId: 'L' });
  const send = (method, params) => {
    for (const emit of emitters.values()) emit(method, params);
  };
  let runner;
  try {
    runner = await kernelRunner(
      path.resolve('target/wasm32-wasip1/debug/playwright-cli.wasm'),
      path.resolve('target/wasm32-wasip1/debug/curlwright.wasm'),
      backend.url
    );
    await runner.install('@ai-ecoverse/wasm-bash');
    await runner.install('@ai-ecoverse/wasm-coreutils');
    const cwd = await runner.fresh();
    const log = async () => {
      const text = new TextDecoder().decode(
        await runner.readFile('/tmp/har.log').catch(() => new Uint8Array())
      );
      return text
        .split('\n')
        .filter((line) => line.startsWith('{'))
        .map(JSON.parse);
    };
    const started = Date.now();
    const first = await runner.run(['bash', '-c', holder], cwd);
    assert.equal(first.code, 0, first.stderr);
    assert.ok(Date.now() - started < 30000, 'the backgrounding call returns');
    const ready = await until('ready', async () =>
      (await log()).find((event) => event.event === 'ready')
    );
    assert.match(ready.recordingId, /^rec-/);
    assert.equal(ready.path, '/tmp/traffic.har');
    const running = (await runner.processes()).map((entry) => entry.argv.join(' '));
    assert.ok(
      running.some((argv) => argv.includes('har-start')),
      running.join('\n')
    );
    assert.ok(
      running.some((argv) => argv.startsWith('bash')),
      running.join('\n')
    );
    send('Network.requestWillBeSent', {
      requestId: 'R',
      loaderId: 'L',
      timestamp: 1,
      wallTime: 1700000000,
      documentURL: 'https://example.test/',
      type: 'Fetch',
      request: { url: 'https://example.test/api/items', method: 'GET', headers: {} },
    });
    send('Network.responseReceived', {
      requestId: 'R',
      timestamp: 1.1,
      response: {
        url: 'https://example.test/api/items',
        headers: {},
        status: 200,
        statusText: 'OK',
        mimeType: 'application/json',
        encodedDataLength: 2,
      },
    });
    send('Network.loadingFinished', { requestId: 'R', timestamp: 1.2 });
    send('Page.frameNavigated', {
      frame: {
        id: 'TAB',
        loaderId: 'L',
        url: 'https://example.test/',
        securityOrigin: 'https://example.test',
      },
    });
    await until('checkpoint', async () =>
      (await log()).find((event) => event.event === 'checkpoint' && event.entries === 1)
    );
    await new Promise((resolve) => setTimeout(resolve, 12000));
    assert.ok(!(await log()).some((event) => event.event === 'stopped'));
    const second = await runner.run(['bash', '-c', 'playwright-cli -s har har-stop'], cwd);
    assert.equal(second.code, 0, second.stderr);
    const stopped = JSON.parse(second.stdout.trim());
    assert.equal(stopped.event, 'stopped');
    assert.equal(stopped.reason, 'stop');
    assert.equal(stopped.recordingId, ready.recordingId);
    assert.equal(stopped.entries, 1);
    const har = JSON.parse(new TextDecoder().decode(await runner.readFile('/tmp/traffic.har')));
    assert.equal(har.log.version, '1.2');
    assert.deepEqual(
      har.log.entries.map((entry) => entry.request.url),
      ['https://example.test/api/items']
    );
    assert.equal(har.log.entries[0].response.status, 200);
    await until('the holder to log stopped', async () =>
      (await log()).find((event) => event.event === 'stopped' && event.reason === 'stop')
    );
    let left = [];
    await until(
      `no process left running: ${JSON.stringify(left)}`,
      async () => {
        left = (await runner.processes()).map((entry) => entry.argv.join(' '));
        return left.length === 0;
      },
      30000
    ).catch(() => assert.deepEqual(left, []));
    const again = await runner.run(['bash', '-c', 'playwright-cli -s har har-stop'], cwd);
    assert.equal(again.code, 1);
    assert.match(again.stderr, /no HAR recording/);
  } finally {
    runner?.close();
    await backend.close();
  }
});

test('a backgrounded har-start in the kernel ends at a reply above 12 MiB with receive-limit, closes its socket and sends nothing more', async () => {
  const emitters = new Map();
  const closed = [];
  let armed = false;
  let injected = -1;
  const backend = await fakeCdp({
    onCommand(message, emit) {
      if (message.sessionId) emitters.set(message.sessionId, emit);
    },
    intercept(message, send) {
      if (!armed || message.method !== 'Page.getFrameTree') return false;
      armed = false;
      injected = backend.calls.length;
      send({
        id: message.id,
        sessionId: message.sessionId,
        result: { padding: 'p'.repeat(12 * 1024 * 1024 + 1024) },
      });
      return true;
    },
    onDisconnect() {
      closed.push(backend.calls.length);
    },
  });
  backend.targets.push({ targetId: 'TAB', url: 'https://example.test/', loaderId: 'L' });
  const send = (method, params) => {
    for (const emit of emitters.values()) emit(method, params);
  };
  const limited =
    '(while sleep 5; do echo || break; done) | playwright-cli -s limit har-start --tab TAB /tmp/limit.har > /tmp/limit.log 2>&1 &';
  let runner;
  try {
    runner = await kernelRunner(
      path.resolve('target/wasm32-wasip1/debug/playwright-cli.wasm'),
      path.resolve('target/wasm32-wasip1/debug/curlwright.wasm'),
      backend.url
    );
    await runner.install('@ai-ecoverse/wasm-bash');
    await runner.install('@ai-ecoverse/wasm-coreutils');
    const cwd = await runner.fresh();
    const text = async () =>
      new TextDecoder().decode(
        await runner.readFile('/tmp/limit.log').catch(() => new Uint8Array())
      );
    const log = async () =>
      (await text())
        .split('\n')
        .filter((line) => line.startsWith('{'))
        .map(JSON.parse);
    const first = await runner.run(['bash', '-c', limited], cwd);
    assert.equal(first.code, 0, first.stderr);
    await until('ready', async () => (await log()).find((event) => event.event === 'ready'));
    send('Network.requestWillBeSent', {
      requestId: 'R',
      loaderId: 'L',
      timestamp: 1,
      wallTime: 1700000000,
      documentURL: 'https://example.test/',
      type: 'Fetch',
      request: { url: 'https://example.test/api/items', method: 'GET', headers: {} },
    });
    send('Network.responseReceived', {
      requestId: 'R',
      timestamp: 1.1,
      response: {
        url: 'https://example.test/api/items',
        headers: {},
        status: 200,
        mimeType: 'application/json',
      },
    });
    send('Network.loadingFinished', { requestId: 'R', timestamp: 1.2 });
    send('Page.frameNavigated', {
      frame: {
        id: 'TAB',
        loaderId: 'L',
        url: 'https://example.test/',
        securityOrigin: 'https://example.test',
      },
    });
    await until('checkpoint', async () =>
      (await log()).find((event) => event.event === 'checkpoint' && event.entries === 1)
    );
    armed = true;
    const stopped = await until('stopped', async () =>
      (await log()).find((event) => event.event === 'stopped')
    );
    assert.equal(stopped.reason, 'receive-limit');
    assert.equal(stopped.entries, 1);
    assert.equal(stopped.error, undefined);
    const warnings = (await text()).split('\n').filter((line) => line.includes('receive limit'));
    assert.deepEqual(warnings, [
      'har-start: the recording ended because the browser connection reached its receive limit (12 MiB per message)',
    ]);
    assert.ok(injected > 0);
    assert.deepEqual(
      backend.calls.slice(injected).map((call) => call.method),
      []
    );
    await until('the kernel to close the upstream socket', async () => closed.length > 0, 30000);
    assert.equal(closed[0], injected);
    let left = [];
    await until(
      `no process left running: ${JSON.stringify(left)}`,
      async () => {
        left = (await runner.processes()).map((entry) => entry.argv.join(' '));
        return left.length === 0;
      },
      30000
    ).catch(() => assert.deepEqual(left, []));
    const stop = await runner.run(['bash', '-c', 'playwright-cli -s limit har-stop'], cwd);
    assert.equal(stop.code, 0, stop.stderr);
    assert.deepEqual(JSON.parse(stop.stdout.trim()), stopped);
    const har = JSON.parse(new TextDecoder().decode(await runner.readFile('/tmp/limit.har')));
    assert.deepEqual(
      har.log.entries.map((entry) => entry.request.url),
      ['https://example.test/api/items']
    );
  } finally {
    runner?.close();
    await backend.close();
  }
});
