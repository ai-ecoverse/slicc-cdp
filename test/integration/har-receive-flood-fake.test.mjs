import net from 'node:net';
import tls from 'node:tls';

const blocked = [];
const allowed = new Set();
const original = net.Socket.prototype.connect;
const originalConnect = net.connect;
function destination(args) {
  const [first, second] = args;
  if (Array.isArray(first)) return destination(first);
  if (first && typeof first === 'object') return { host: first.host, port: Number(first.port) };
  return { host: typeof second === 'string' ? second : undefined, port: Number(first) };
}
function permitted(args) {
  const { host, port } = destination(args);
  return allowed.has(port) && (host === undefined || host === '127.0.0.1');
}
net.Socket.prototype.connect = function (...args) {
  if (permitted(args)) return original.apply(this, args);
  blocked.push(`connect ${JSON.stringify(args[0])}`);
  throw new Error('socket connect is blocked in this file');
};
net.connect = net.createConnection = (...args) => {
  if (permitted(args)) return originalConnect(...args);
  blocked.push(`net.connect ${JSON.stringify(args[0])}`);
  throw new Error('net connect is blocked in this file');
};
globalThis.fetch = async (resource) => {
  blocked.push(`fetch ${String(resource)}`);
  throw new Error('fetch is blocked in this file');
};
tls.connect = (...args) => {
  blocked.push(`tls.connect ${JSON.stringify(args[0])}`);
  throw new Error('tls connect is blocked in this file');
};
process.env.PATH = '/usr/bin:/bin:/usr/sbin:/sbin';
delete process.env.SLICC_CDP_URL;

const { default: assert } = await import('node:assert/strict');
const { execFile } = await import('node:child_process');
const { mkdtemp, readFile, rm } = await import('node:fs/promises');
const { tmpdir } = await import('node:os');
const path = (await import('node:path')).default;
const { after, default: test } = await import('node:test');
const { fakeCdp } = await import('./fake-cdp.mjs');
const { harHolder } = await import('./har-support.mjs');
const { OLD_BYTES_LIMIT, OLD_MESSAGES_LIMIT, receiveProxy, textFrame } = await import(
  './receive-proxy.mjs'
);
await import('./watchdog.mjs');

const CEILING_KIB = 2 * 1024 * 1024;

after(() => {
  process.stderr.write(`har-receive-flood-fake blocked attempts: ${blocked.length}\n`);
  for (const attempt of blocked) process.stderr.write(`blocked: ${attempt}\n`);
  assert.equal(blocked.length, 0, blocked.join('\n'));
});

function tick(size) {
  const empty = JSON.stringify({ method: 'Flood.tick', params: { pad: '' } });
  return textFrame(
    JSON.stringify({ method: 'Flood.tick', params: { pad: 'x'.repeat(size - empty.length) } })
  );
}

function sampler(pid) {
  const linux = process.platform === 'linux';
  let peak = 0;
  let busy = false;
  const sample = async () => {
    if (linux) {
      const status = await readFile(`/proc/${pid}/status`, 'utf8').catch(() => '');
      const value = Number.parseInt(status.match(/^VmHWM:\s+(\d+)\s+kB/m)?.[1] ?? '', 10);
      if (Number.isFinite(value) && value > peak) peak = value;
      return;
    }
    if (busy) return;
    busy = true;
    await new Promise((resolve) =>
      execFile('ps', ['-o', 'rss=', '-p', String(pid)], { timeout: 5000 }, (error, stdout) => {
        const value = Number.parseInt(String(stdout ?? '').trim(), 10);
        if (!error && Number.isFinite(value) && value > peak) peak = value;
        resolve();
      })
    );
    busy = false;
  };
  const timer = setInterval(sample, 100);
  return {
    method: linux ? 'VmHWM' : 'ps-rss',
    sample,
    peak: () => peak,
    stop: () => clearInterval(timer),
  };
}

async function flood(name, phases) {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-har-flood-'));
  const state = { recording: undefined };
  const backend = await fakeCdp({
    onCommand(message, emit) {
      if (
        message.method === 'Target.setAutoAttach' &&
        message.params?.autoAttach &&
        message.params?.filter?.some((item) => item.type === 'worker') &&
        message.sessionId
      )
        state.recording = emit;
    },
  });
  assert.ok(backend.port < 9222 || backend.port > 9229, String(backend.port));
  allowed.add(backend.port);
  const proxy = await receiveProxy(backend.url);
  const tab = { targetId: 'TAB', url: 'https://example.test/', loaderId: 'L' };
  backend.targets.push(tab);
  const file = path.join(home, 'flood.har');
  const held = harHolder(proxy.url, ['har-start', '--tab', 'TAB', file], home, { killMs: 540000 });
  const rss = sampler(held.child.pid);
  try {
    await held.event('ready');
    const [connection] = proxy.connections;
    const setup = { bytes: connection.toHolder.bytes, messages: connection.toHolder.messages };
    const started = Date.now();
    const sent = [];
    for (const { size, count } of phases)
      sent.push(await proxy.flood(connection, tick(size), count));
    const url = 'https://example.test/api/after-flood';
    state.recording('Network.requestWillBeSent', {
      requestId: 'AFTER',
      loaderId: 'L',
      documentURL: tab.url,
      type: 'Fetch',
      timestamp: 1,
      wallTime: 1700000000,
      request: { url, method: 'GET', headers: {} },
    });
    state.recording('Network.responseReceived', {
      requestId: 'AFTER',
      timestamp: 1.1,
      response: { url, status: 200, headers: {}, mimeType: 'text/plain' },
    });
    state.recording('Network.loadingFinished', {
      requestId: 'AFTER',
      timestamp: 1.2,
      encodedDataLength: 13,
    });
    state.recording('Page.frameNavigated', {
      frame: {
        id: tab.targetId,
        loaderId: tab.loaderId,
        url: tab.url,
        securityOrigin: 'https://example.test',
      },
    });
    await held.event('checkpoint', (event) => event.entries === 1);
    const checkpointMs = Date.now() - started;
    await rss.sample();
    assert.equal(held.child.exitCode, null);
    assert.ok(!connection.closed && !connection.holderEnded);
    held.child.stdin.end();
    const ended = await held.ended;
    rss.stop();
    const stopped = held.events().at(-1);
    console.log(
      [
        'HAR-RECEIVE-FLOOD',
        `case=${name}`,
        `phases=${phases.map(({ size, count }) => `${count}x${size}`).join('+')}`,
        `setupBytes=${setup.bytes}`,
        `setupMessages=${setup.messages}`,
        `floodFramesWritten=${sent.join('+')}`,
        `forwardedBytes=${connection.toHolder.bytes}`,
        `forwardedMessages=${connection.toHolder.messages}`,
        `elapsedToCheckpointMs=${checkpointMs}`,
        `holderRssPeakKiB=${rss.peak()}`,
        `rssMethod=${rss.method}`,
        `platform=${process.platform}`,
        `reason=${stopped?.reason}`,
        `exit=${ended.code}`,
      ].join(' ')
    );
    assert.deepEqual(
      sent,
      phases.map(({ count }) => count)
    );
    assert.equal(ended.code, 0, ended.stderr);
    assert.equal(stopped.event, 'stopped');
    assert.equal(stopped.reason, 'stdin');
    assert.equal(stopped.entries, 1);
    assert.equal(stopped.error, undefined);
    assert.deepEqual(
      ended.stderr.split('\n').filter((line) => line.includes('receive limit')),
      []
    );
    const har = JSON.parse(await readFile(file, 'utf8'));
    assert.deepEqual(
      har.log.entries.map((entry) => entry.request.url),
      [url]
    );
    assert.ok(rss.peak() > 0, 'the holder RSS was sampled');
    assert.ok(rss.peak() < CEILING_KIB, `holder RSS peak ${rss.peak()} KiB is above 2 GiB`);
    return { connection, setup };
  } finally {
    rss.stop();
    held.child.kill('SIGKILL');
    await proxy.close();
    await backend.close();
    allowed.delete(backend.port);
    await rm(home, { recursive: true, force: true });
  }
}

test('without --receive-limit-mib a recording passes the old 150,000 message and 128 MiB limits, still checkpoints and ends on stdin without a receive warning', {
  timeout: 600000,
}, async () => {
  const { connection } = await flood('no-limit', [
    { size: 64, count: OLD_MESSAGES_LIMIT + 10000 },
    { size: 4 * 1024 * 1024, count: 34 },
  ]);
  assert.ok(connection.toHolder.messages > OLD_MESSAGES_LIMIT + 10000);
  assert.ok(connection.toHolder.bytes > OLD_BYTES_LIMIT + 8 * 1024 * 1024);
});
