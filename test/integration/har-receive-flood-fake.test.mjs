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
const { BYTES_LIMIT, MESSAGES_LIMIT, receiveProxy, textFrame } = await import(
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

async function flood(name, size, suffix) {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-har-flood-'));
  const backend = await fakeCdp();
  assert.ok(backend.port < 9222 || backend.port > 9229, String(backend.port));
  allowed.add(backend.port);
  const proxy = await receiveProxy(backend.url);
  backend.targets.push({ targetId: 'TAB', url: 'https://example.test/', loaderId: 'L' });
  const file = path.join(home, 'flood.har');
  const held = harHolder(proxy.url, ['har-start', '--tab', 'TAB', file], home, { killMs: 540000 });
  const rss = sampler(held.child.pid);
  try {
    await held.event('ready');
    const [connection] = proxy.connections;
    const setup = { bytes: connection.toHolder.bytes, messages: connection.toHolder.messages };
    const frame = tick(size);
    const started = Date.now();
    const sent = await proxy.flood(connection, frame, 400000);
    await proxy.until(() => connection.closed || connection.holderEnded);
    const latchedMs = Date.now() - started;
    await rss.sample();
    const ended = await held.ended;
    const exitMs = Date.now() - started - latchedMs;
    rss.stop();
    const stopped = held.events().at(-1);
    console.log(
      [
        'HAR-RECEIVE-FLOOD',
        `case=${name}`,
        `frameBytes=${frame.length}`,
        `payloadBytes=${size}`,
        `setupBytes=${setup.bytes}`,
        `setupMessages=${setup.messages}`,
        `floodFramesWritten=${sent}`,
        `forwardedBytes=${connection.toHolder.bytes}`,
        `forwardedMessages=${connection.toHolder.messages}`,
        `elapsedToCloseMs=${latchedMs}`,
        `closeToExitMs=${exitMs}`,
        `holderRssPeakKiB=${rss.peak()}`,
        `rssMethod=${rss.method}`,
        `platform=${process.platform}`,
        `reason=${stopped?.reason}`,
        `exit=${ended.code}`,
      ].join(' ')
    );
    assert.equal(ended.code, 0, ended.stderr);
    assert.equal(stopped.reason, 'receive-limit');
    assert.equal(stopped.error, undefined);
    assert.deepEqual(
      ended.stderr.split('\n').filter((line) => line.includes('receive limit')),
      [
        `har-start: the recording ended because the browser connection reached its receive limit ${suffix}`,
      ]
    );
    assert.ok(rss.peak() > 0, 'the holder RSS was sampled');
    assert.ok(rss.peak() < CEILING_KIB, `holder RSS peak ${rss.peak()} KiB is above 2 GiB`);
    return { connection, setup, frame };
  } finally {
    rss.stop();
    held.child.kill('SIGKILL');
    await proxy.close();
    await backend.close();
    allowed.delete(backend.port);
    await rm(home, { recursive: true, force: true });
  }
}

test('a flood of 1 KiB ID-less events ends the recording when the 128 MiB receive budget binds', {
  timeout: 600000,
}, async () => {
  const { connection, frame } = await flood('bytes-1KiB', 1024, '(128 MiB)');
  assert.ok(connection.toHolder.bytes > BYTES_LIMIT);
  assert.ok(connection.toHolder.messages < MESSAGES_LIMIT);
  assert.equal(frame.length, 1028);
});

test('a flood of 399 B ID-less events ends the recording when the 150,000 message budget binds', {
  timeout: 600000,
}, async () => {
  const { connection, frame } = await flood('messages-399B', 399, '(150,000 messages)');
  assert.ok(connection.toHolder.messages > MESSAGES_LIMIT);
  assert.ok(connection.toHolder.bytes < BYTES_LIMIT);
  assert.equal(frame.length, 403);
});
