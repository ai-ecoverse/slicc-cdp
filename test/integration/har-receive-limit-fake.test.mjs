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
const { globSync } = await import('node:fs');
const { chmod, mkdir, mkdtemp, readFile, readdir, rm, writeFile } = await import(
  'node:fs/promises'
);
const { tmpdir } = await import('node:os');
const path = (await import('node:path')).default;
const { fileURLToPath } = await import('node:url');
const { after, default: test } = await import('node:test');
const { fakeCdp } = await import('./fake-cdp.mjs');
const { harCommand, harHolder } = await import('./har-support.mjs');
const { MESSAGE_LIMIT, limitsFor, receiveProxy, textFrame } = await import('./receive-proxy.mjs');
await import('./watchdog.mjs');

const RECEIVE = 'the recording ended because the browser connection reached its receive limit';
const LIMITED = 'websocket closed: the browser connection reached its receive limit';
const SUFFIX = { size: '(12 MiB per message)' };
const MIB = 1024 * 1024;
const FLAG = '--receive-limit-mib';
const RANGE = 'har-start: --receive-limit-mib must be a whole number of MiB from 1 to 1048576';
const ONCE = 'har-start: --receive-limit-mib may be given at most once';
const REFUSED = [
  '0',
  '00',
  '01',
  '0256',
  '1048577',
  '',
  'abc',
  '12.5',
  '+256',
  '-256',
  '1e3',
  ' 256',
  '256 ',
  '0x100',
  '\u0662\u0665\u0666',
  '18446744073709551616',
];
const TWICE = [
  [FLAG, '256', FLAG, '256'],
  [`${FLAG}=256`, `${FLAG}=512`],
  [`${FLAG}=256`, FLAG, '256'],
  [FLAG, '1', `${FLAG}=2`],
];
const embedded = process.platform !== 'win32';
const lockable = { skip: process.platform === 'win32' || process.getuid?.() === 0 };
const root = fileURLToPath(new URL('../../', import.meta.url));
const spawned = [];
const times = [];

after(() => {
  process.stderr.write(`har-receive-limit-fake blocked attempts: ${blocked.length}\n`);
  for (const attempt of blocked) process.stderr.write(`blocked: ${attempt}\n`);
  process.stderr.write(`har-receive-limit-fake spawns: ${spawned.length}\n`);
  for (const [name, ms] of times) process.stderr.write(`RECEIVE-ROW ms=${ms} ${name}\n`);
  assert.equal(blocked.length, 0, blocked.join('\n'));
});

function row(name, options, body) {
  const [settings, work] = typeof options === 'function' ? [{}, options] : [options, body];
  return test(name, settings, async () => {
    const started = Date.now();
    await work();
    times.push([name, Date.now() - started]);
  });
}

async function fixture(body, options = {}) {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-har-receive-'));
  const emitters = new Map();
  const state = { browser: undefined, recording: undefined, recordings: [], upgrades: 0 };
  const backend = await fakeCdp({
    answers: options.answers ?? {},
    intercept: options.intercept,
    onEnd: () => options.onEnd?.(backend.calls.slice()),
    onUpgrade() {
      state.upgrades += 1;
    },
    onCommand(message, emit) {
      if (message.sessionId) emitters.set(message.sessionId, emit);
      else state.browser = emit;
      if (
        message.method === 'Target.setAutoAttach' &&
        message.params?.autoAttach &&
        message.params?.filter?.some((item) => item.type === 'worker') &&
        message.sessionId
      ) {
        state.recording = message.sessionId;
        state.recordings.push(message.sessionId);
      }
    },
  });
  assert.ok(backend.port < 9222 || backend.port > 9229, String(backend.port));
  allowed.add(backend.port);
  const proxy = await receiveProxy(backend.url);
  const tab = { targetId: 'TAB', url: 'https://example.test/', loaderId: 'L' };
  backend.targets.push(tab);
  const file = path.join(home, 'traffic.har');
  const holders = [];
  const run = (args, holderOptions) => {
    const endpoint = options.direct ? backend.url : proxy.url;
    spawned.push(['--cdp', endpoint, ...args]);
    const held = harHolder(endpoint, args, home, holderOptions);
    holders.push(held);
    return held;
  };
  const command = (args) => {
    spawned.push(['--cdp', proxy.url, ...args]);
    return harCommand(proxy.url, args, home);
  };
  const record = (method, params) => emitters.get(state.recording)(method, params);
  const finished = (id) => {
    const url = `https://example.test/api/${id}`;
    record('Network.requestWillBeSent', {
      requestId: id,
      loaderId: 'L',
      documentURL: tab.url,
      type: 'Fetch',
      timestamp: 1,
      wallTime: 1700000000,
      request: { url, method: 'GET', headers: {} },
    });
    record('Network.responseReceived', {
      requestId: id,
      timestamp: 1.1,
      response: { url, status: 200, headers: {}, mimeType: 'text/plain' },
    });
    record('Network.loadingFinished', { requestId: id, timestamp: 1.2, encodedDataLength: 13 });
  };
  const navigated = (url = tab.url, loaderId = tab.loaderId) =>
    record('Page.frameNavigated', {
      frame: { id: tab.targetId, loaderId, url, securityOrigin: new URL(url).origin },
    });
  const frameTree = (message) =>
    message.method === 'Page.getFrameTree' && message.sessionId === state.recording;
  try {
    await body({
      home,
      backend,
      proxy,
      tab,
      file,
      run,
      command,
      record,
      finished,
      navigated,
      frameTree,
      state,
      emitters,
    });
  } finally {
    for (const held of holders) held.child.kill('SIGKILL');
    await proxy.close();
    await backend.close();
    allowed.delete(backend.port);
    await chmod(path.join(home, 'locked'), 0o755).catch(() => {});
    await rm(home, { recursive: true, force: true });
  }
}

async function poll(check) {
  while (!check()) await new Promise((resolve) => setTimeout(resolve, 10));
}

function lines(stderr, text) {
  return stderr.split('\n').filter((line) => line.includes(text));
}

async function onDisk(file) {
  return JSON.parse(await readFile(file, 'utf8')).log.entries;
}

async function endedAtReceiveLimit(held, suffix, { code = 0 } = {}) {
  const ended = await held.ended;
  assert.equal(ended.code, code, ended.stderr);
  const stopped = held.events().at(-1);
  assert.equal(stopped.event, 'stopped');
  assert.equal(stopped.state, 'stopped');
  assert.equal(stopped.reason, 'receive-limit');
  assert.equal(held.events().filter((event) => event.event === 'stopped').length, 1);
  assert.deepEqual(lines(ended.stderr, RECEIVE), [`har-start: ${RECEIVE} ${suffix}`]);
  assert.deepEqual(lines(ended.stderr, 'the recording ended because'), [
    `har-start: ${RECEIVE} ${suffix}`,
  ]);
  if (code === 0) assert.equal(stopped.error, undefined, JSON.stringify(stopped));
  return { ended, stopped };
}

async function acknowledged(command, stopped, file, code = 0) {
  const stop = await command(['har-stop']);
  assert.equal(stop.code, code, stop.stderr);
  assert.deepEqual(JSON.parse(stop.stdout), stopped);
  assert.deepEqual(lines(stop.stderr, RECEIVE), []);
  assert.equal(stopped.entries, (await onDisk(file)).length);
  const again = await command(['har-stop']);
  assert.equal(again.code, 1);
  assert.equal(again.stderr, 'har-stop: no HAR recording in progress\n');
}

function quiet(connection) {
  assert.ok(connection.injected, 'the oversized frame reached the holder');
  assert.equal(connection.fromHolder.after, 0, JSON.stringify(connection.commands.slice(-3)));
}

row(
  'har-start refuses a 13 MiB reply during setup before ready while tab-list accepts the same reply on the default connection',
  async () => {
    const targets = (tab) => ({
      targetInfos: [
        {
          targetId: tab.targetId,
          type: 'page',
          url: tab.url,
          title: 'Fixture',
          attached: false,
          browserContextId: 'CTX',
        },
      ],
      padding: 'p'.repeat(MESSAGE_LIMIT + 1024 * 1024),
    });
    const tab = { targetId: 'TAB', url: 'https://example.test/', loaderId: 'L' };
    await fixture(
      async ({ run, command, proxy, file, home }) => {
        const listing = run(['tab-list'], { killMs: 300000 });
        listing.child.stdin.end();
        const listed = await listing.ended;
        assert.equal(listed.code, 0, listed.stderr);
        assert.match(listed.stdout, /TAB/);
        assert.equal(proxy.connections.length, 1);
        assert.ok(proxy.connections[0].injected?.forwarded);
        const held = run(['har-start', '--tab', 'TAB', file]);
        const ended = await held.ended;
        assert.equal(ended.code, 1, ended.stdout);
        assert.equal(held.events().length, 0, ended.stdout);
        assert.equal(ended.stderr, `${LIMITED}\n`);
        const connection = proxy.connections[1];
        await proxy.holderClosed(connection);
        quiet(connection);
        assert.ok(connection.closed);
        assert.equal(globSync(`${home}/**/*.done`).length, 0);
        assert.equal(globSync(`${home}/**/*.har.json`).length, 0);
        await assert.rejects(readFile(file, 'utf8'));
      },
      { answers: { 'Target.getTargets': targets(tab) } }
    );
  }
);

row(
  'a frame header above 12 MiB mid-recording ends the recording with receive-limit, keeps every admitted entry and reads nothing more',
  async () => {
    await fixture(async ({ run, command, proxy, file, finished, navigated, frameTree }) => {
      const held = run(['har-start', '--tab', 'TAB', file]);
      await held.event('ready');
      for (const id of ['R1', 'R2', 'R3']) finished(id);
      navigated();
      await held.event('checkpoint', (event) => event.entries === 3);
      const injected = await proxy.injectOn(frameTree);
      const { stopped } = await endedAtReceiveLimit(held, SUFFIX.size);
      assert.equal(stopped.entries, 3);
      await proxy.holderClosed(injected.connection);
      quiet(injected.connection);
      assert.ok(injected.connection.closed);
      const har = JSON.parse(await readFile(file, 'utf8'));
      assert.equal(har.log.version, '1.2');
      assert.deepEqual(
        har.log.entries.map((entry) => entry.request.url),
        ['R1', 'R2', 'R3'].map((id) => `https://example.test/api/${id}`)
      );
      await acknowledged(command, stopped, file);
    });
  }
);

row(
  'a breach on the recording session frame tree read during setup exits 1 with the receive-limit error alone and no ready event, completion or archive file',
  async () => {
    await fixture(async ({ run, proxy, file, home, frameTree }) => {
      const injected = proxy.injectOn(frameTree);
      const held = run(['har-start', '--tab', 'TAB', file]);
      const ended = await held.ended;
      const found = await injected;
      assert.equal(ended.code, 1, ended.stdout);
      assert.equal(held.events().length, 0, ended.stdout);
      assert.equal(ended.stderr, `${LIMITED}\n`);
      await proxy.holderClosed(found.connection);
      quiet(found.connection);
      assert.equal(proxy.connections.length, 1);
      assert.equal(globSync(`${home}/**/*.done`).length, 0);
      assert.equal(globSync(`${home}/**/*.har.json`).length, 0);
      await assert.rejects(readFile(file, 'utf8'));
    });
  }
);

row(
  'record exits 1 with the receive-limit error alone when the breach lands on the new tab guard attach, before its cleanup runs',
  async () => {
    await fixture(async ({ run, proxy, home }) => {
      let created = false;
      const injected = proxy.injectOn((message) => {
        if (message.method === 'Target.createTarget') created = true;
        return created && message.method === 'Target.attachToTarget' && !message.sessionId;
      });
      const held = run(['record']);
      const ended = await held.ended;
      const found = await injected;
      assert.equal(ended.code, 1, ended.stdout);
      assert.equal(held.events().length, 0, ended.stdout);
      assert.equal(ended.stderr, `${LIMITED}\n`);
      await proxy.holderClosed(found.connection);
      quiet(found.connection);
      assert.equal(proxy.connections.length, 1);
      assert.equal(globSync(`${home}/**/*.done`).length, 0);
      assert.equal(globSync(`${home}/**/*.har.json`).length, 0);
      assert.equal(globSync(`${home}/**/recordings/*/recording.har`).length, 0);
    });
  }
);

row(
  'a breach read during the cleanup after a failed first checkpoint exits 1 with the receive-limit error alone instead of the checkpoint error',
  lockable,
  async () => {
    await fixture(async ({ run, proxy, home, state }) => {
      const locked = path.join(home, 'locked');
      await mkdir(locked);
      await chmod(locked, 0o555);
      const file = path.join(locked, 'traffic.har');
      const injected = proxy.injectOn(
        (message) =>
          state.recording !== undefined &&
          ((message.method === 'Target.setAutoAttach' &&
            message.sessionId === state.recording &&
            message.params?.autoAttach === false) ||
            (message.method === 'Target.detachFromTarget' &&
              message.params?.sessionId === state.recording))
      );
      const held = run(['har-start', '--tab', 'TAB', file]);
      const ended = await held.ended;
      const found = await injected;
      await chmod(locked, 0o755);
      assert.equal(ended.code, 1, ended.stdout);
      assert.equal(held.events().length, 0, ended.stdout);
      assert.equal(ended.stderr, `${LIMITED}\n`);
      await proxy.holderClosed(found.connection);
      quiet(found.connection);
      assert.equal(proxy.connections.length, 1);
      assert.equal(globSync(`${home}/**/*.done`).length, 0);
      assert.equal(globSync(`${home}/**/*.har.json`).length, 0);
      await assert.rejects(readFile(file, 'utf8'));
    });
  }
);

row(
  'a breach while the reattach replacement lists targets ends the recording with receive-limit, one warning and exit 0',
  async () => {
    await fixture(async ({ run, command, proxy, tab, file, finished, navigated }) => {
      const held = run(['har-start', '--tab', 'TAB', file]);
      await held.event('ready');
      finished('R1');
      navigated();
      await held.event('checkpoint', (event) => event.entries === 1);
      const injected = proxy.injectOn(
        (message, connection) => connection.index === 1 && message.method === 'Target.getTargets'
      );
      tab.url = 'https://seven.sliccy.ai/private';
      navigated(tab.url, 'P');
      await held.event('paused');
      const found = await injected;
      const { stopped } = await endedAtReceiveLimit(held, SUFFIX.size);
      assert.equal(stopped.entries, 1);
      assert.equal(held.events().filter((event) => event.event === 'resumed').length, 0);
      await proxy.holderClosed(found.connection);
      quiet(found.connection);
      assert.equal(proxy.connections.length, 2);
      await acknowledged(command, stopped, file);
    });
  }
);

row(
  'reattach closes a failed replacement and closes the replaced connection without retiring it',
  async () => {
    await fixture(async ({ run, proxy, tab, file, navigated }) => {
      const held = run(['har-start', '--tab', 'TAB', file]);
      await held.event('ready');
      const [original] = proxy.connections;
      const listing = proxy.hold(
        (call, peer) => peer.index === 1 && call.method === 'Target.getTargets'
      );
      const setup = proxy.hold(
        (call, peer) =>
          peer.index === 1 &&
          call.method === 'Fetch.enable' &&
          call.params.patterns?.some((pattern) => pattern.requestStage === 'Response')
      );
      tab.url = 'https://seven.sliccy.ai/private';
      navigated(tab.url, 'P');
      const list = await listing;
      const before = original.commands.length;
      tab.url = 'https://example.test/back';
      list.release();
      const failed = await setup;
      failed.connection.holder.write(
        textFrame(JSON.stringify({ id: failed.message.id, error: { message: 'setup refused' } }))
      );
      await proxy.holderClosed(failed.connection);
      assert.ok(failed.connection.holderEnded);
      await held.event('resumed');
      await proxy.holderClosed(original);
      assert.ok(original.holderEnded);
      assert.deepEqual(
        original.commands
          .slice(before)
          .filter((call) => ['Fetch.disable', 'Target.detachFromTarget'].includes(call.method)),
        []
      );
      held.child.stdin.end();
      assert.equal((await held.ended).code, 0);
    });
  }
);

for (const stalled of [false, true]) {
  row(
    stalled
      ? 'unanswered teardown closes the recording and publishes a forced completion'
      : 'answered teardown closes the recording and publishes a completion without a teardown field',
    async () => {
      const disconnected = Promise.withResolvers();
      const order = [];
      await fixture(
        async ({ backend, run, command, file, home, finished, navigated, state }) => {
          const held = run(['har-start', '--tab', 'TAB', file]);
          await held.event('ready');
          finished('R1');
          navigated();
          await held.event('checkpoint', (event) => event.entries === 1);
          const published = held.event('stopped').then((event) => {
            order.push('stopped');
            return event;
          });
          const [record] = globSync(`${home}/**/*.har.json`);
          const { recordingId } = JSON.parse(await readFile(record, 'utf8'));
          await writeFile(record.replace(/\.har\.json$/, '.har.stop'), recordingId, {
            mode: 0o600,
          });
          const [commandsAtClose, stopped] = await Promise.all([disconnected.promise, published]);
          process.stderr.write(`HAR-TEARDOWN stalled=${stalled} observed=${order.join(',')}\n`);
          const [done] = globSync(`${home}/**/*.done`);
          assert.deepEqual(JSON.parse(await readFile(done, 'utf8')), stopped);
          assert.equal(stopped.reason, 'stop');
          assert.equal(stopped.entries, 1);
          assert.equal(stopped.error, undefined);
          assert.equal(stopped.teardown, stalled ? 'forced' : undefined);
          assert.ok(
            commandsAtClose.some(
              (call) =>
                call.method === 'Target.setAutoAttach' &&
                call.sessionId === state.recording &&
                call.params.autoAttach === false
            )
          );
          if (!stalled) assert.ok(commandsAtClose.some((call) => call.method === 'Fetch.disable'));
          const ended = await held.ended;
          assert.equal(ended.code, 0, ended.stderr);
          assert.deepEqual(lines(ended.stderr, RECEIVE), []);
          assert.equal(backend.calls.length, commandsAtClose.length);
          assert.equal(state.upgrades, 1);
          await acknowledged(command, stopped, file);
        },
        {
          direct: true,
          intercept: (message) =>
            stalled &&
            ((message.method === 'Target.setAutoAttach' && message.params.autoAttach === false) ||
              message.method === 'Target.detachFromTarget' ||
              message.method === 'Fetch.disable'),
          onEnd: (commands) => {
            order.push('close');
            disconnected.resolve(commands);
          },
        }
      );
    }
  );
}

row(
  'a checkpoint failure rides on a receive-limit ending as its error and har-stop fails with it',
  lockable,
  async () => {
    await fixture(async ({ run, command, proxy, home, finished, navigated, frameTree }) => {
      const locked = path.join(home, 'locked');
      await mkdir(locked);
      const file = path.join(locked, 'traffic.har');
      const held = run(['har-start', '--tab', 'TAB', file]);
      await held.event('ready');
      finished('R1');
      navigated();
      await held.event('checkpoint', (event) => event.entries === 1);
      await chmod(locked, 0o555);
      const injected = await proxy.injectOn(frameTree);
      const { stopped } = await endedAtReceiveLimit(held, SUFFIX.size, { code: 1 });
      await chmod(locked, 0o755);
      assert.match(stopped.error, /^session: /);
      assert.equal(stopped.entries, (await onDisk(file)).length);
      quiet(injected.connection);
      const stop = await command(['har-stop']);
      assert.equal(stop.code, 1, stop.stdout);
      assert.deepEqual(JSON.parse(stop.stdout), stopped);
      assert.equal(stop.stderr, `${stopped.error}\n`);
    });
  }
);

row(
  'with --receive-limit-mib 1 the replacement connection made by a reattach continues the one recording budget instead of starting a new one',
  async () => {
    await fixture(async ({ run, command, proxy, tab, file, finished, navigated, state }) => {
      const { messages } = limitsFor(1);
      assert.equal(messages, 1171);
      const held = run(['har-start', FLAG, '1', '--tab', 'TAB', file], { killMs: 120000 });
      await held.event('ready');
      finished('R1');
      navigated();
      await held.event('checkpoint', (event) => event.entries === 1);
      const tick = textFrame(JSON.stringify({ method: 'Flood.tick', params: {} }));
      const [first] = proxy.connections;
      assert.equal(await proxy.flood(first, tick, 700), 700);
      tab.url = 'https://seven.sliccy.ai/private';
      navigated(tab.url, 'P');
      await held.event('paused');
      tab.url = 'https://example.test/back';
      await held.event('resumed');
      assert.equal(proxy.connections.length, 2);
      const [, second] = proxy.connections;
      assert.equal(state.recordings.length, 2);
      const before = second.toHolder.messages;
      assert.ok(first.toHolder.messages + before < messages);
      assert.ok(before + 600 < messages);
      assert.ok(first.toHolder.messages + before + 600 > messages + 100);
      const flooded = await proxy.flood(second, tick, 600);
      const destroyed = { method: 'Target.targetDestroyed', params: { targetId: 'TAB' } };
      await proxy.flood(second, textFrame(JSON.stringify(destroyed)), 1);
      const { stopped } = await endedAtReceiveLimit(held, '(1,171 messages)');
      await proxy.holderClosed(second);
      assert.ok(flooded > 0);
      assert.ok(second.toHolder.messages < messages);
      assert.equal(stopped.entries, 1);
      assert.ok(second.closed);
      await acknowledged(command, stopped, file);
    });
  }
);

row(
  'every --receive-limit-mib value outside 1 to 1048576, with a leading zero or not plain digits, and every second valid flag, is refused at parse on both commands and starts no connection, holder, lease or archive',
  async () => {
    await fixture(async ({ run, proxy, home, state }) => {
      const before = (await readdir(home, { recursive: true })).sort();
      for (const command of [['har-start', '--tab', 'TAB', 'refused.har'], ['record']])
        for (const value of REFUSED)
          for (const spelled of [[FLAG, value], [`${FLAG}=${value}`]]) {
            const held = run([command[0], ...spelled, ...command.slice(1)]);
            held.child.stdin.end();
            const ended = await held.ended;
            assert.equal(ended.code, 1, `${command[0]} ${JSON.stringify(spelled)}`);
            assert.equal(ended.stdout, '');
            assert.equal(ended.stderr, `${RANGE}\n`, JSON.stringify(spelled));
          }
      for (const command of [['har-start', '--tab', 'TAB', 'refused.har'], ['record']])
        for (const spelled of TWICE) {
          const held = run([command[0], ...spelled, ...command.slice(1)]);
          held.child.stdin.end();
          const ended = await held.ended;
          assert.equal(ended.code, 1, `${command[0]} ${JSON.stringify(spelled)}`);
          assert.equal(ended.stdout, '');
          assert.equal(ended.stderr, `${ONCE}\n`, JSON.stringify(spelled));
        }
      assert.equal(proxy.connections.length, 0);
      assert.equal(state.upgrades, 0);
      assert.deepEqual((await readdir(home, { recursive: true })).sort(), before);
    });
  }
);

row(
  'with --receive-limit-mib 2 a recording still checkpoints within 80 KiB of 2 MiB and ends past 2 MiB with the one warning naming 2 MiB',
  async () => {
    await fixture(async ({ run, command, proxy, file, finished, navigated }) => {
      const { bytes, messages } = limitsFor(2);
      assert.deepEqual({ bytes, messages }, { bytes: 2 * MIB, messages: 2343 });
      const held = run(['har-start', FLAG, '2', '--tab', 'TAB', file], { killMs: 120000 });
      await held.event('ready');
      finished('R1');
      navigated();
      await held.event('checkpoint', (event) => event.entries === 1);
      const [connection] = proxy.connections;
      const empty = JSON.stringify({ method: 'Flood.tick', params: { pad: '' } });
      const frame = textFrame(
        JSON.stringify({
          method: 'Flood.tick',
          params: { pad: 'x'.repeat(4 * 1024 - empty.length) },
        })
      );
      const count = Math.floor((bytes - 64 * 1024 - connection.toHolder.bytes) / frame.length);
      assert.equal(await proxy.flood(connection, frame, count), count);
      finished('R2');
      navigated();
      await held.event('checkpoint', (event) => event.entries === 2);
      assert.ok(connection.toHolder.bytes > bytes - 80 * 1024, String(connection.toHolder.bytes));
      assert.ok(connection.toHolder.bytes <= bytes, String(connection.toHolder.bytes));
      assert.equal(held.child.exitCode, null);
      await proxy.flood(connection, frame, 400);
      const { stopped } = await endedAtReceiveLimit(held, '(2 MiB)');
      await proxy.holderClosed(connection);
      assert.ok(connection.toHolder.bytes > bytes);
      assert.ok(connection.toHolder.messages < messages);
      assert.equal(stopped.entries, 2);
      await acknowledged(command, stopped, file);
    });
  }
);

row(
  'with --receive-limit-mib=1 a recording still checkpoints within 40 messages of 1,171 and ends past 1,171 messages with the one warning naming them',
  async () => {
    await fixture(async ({ run, command, proxy, file, finished, navigated }) => {
      const { bytes, messages } = limitsFor(1);
      const held = run(['har-start', '--tab', 'TAB', `${FLAG}=1`, file], { killMs: 120000 });
      await held.event('ready');
      finished('R1');
      navigated();
      await held.event('checkpoint', (event) => event.entries === 1);
      const [connection] = proxy.connections;
      const tick = textFrame(JSON.stringify({ method: 'Flood.tick', params: {} }));
      const count = messages - 40 - connection.toHolder.messages;
      assert.equal(await proxy.flood(connection, tick, count), count);
      finished('R2');
      navigated();
      await held.event('checkpoint', (event) => event.entries === 2);
      assert.ok(connection.toHolder.messages > messages - 40);
      assert.ok(connection.toHolder.messages <= messages);
      assert.equal(held.child.exitCode, null);
      await proxy.flood(connection, tick, 200);
      const { stopped } = await endedAtReceiveLimit(held, '(1,171 messages)');
      await proxy.holderClosed(connection);
      assert.ok(connection.toHolder.messages > messages);
      assert.ok(connection.toHolder.bytes < bytes);
      assert.equal(stopped.entries, 2);
      await acknowledged(command, stopped, file);
    });
  }
);

row(
  'record with --receive-limit-mib 1048576 still ends at a frame header above 12 MiB with the per message warning',
  async () => {
    await fixture(async ({ run, proxy, home }) => {
      const held = run(['record', FLAG, '1048576', 'https://example.test/page']);
      await held.event('ready');
      const [connection] = proxy.connections;
      proxy.inject(connection);
      const { stopped } = await endedAtReceiveLimit(held, SUFFIX.size);
      await proxy.holderClosed(connection);
      assert.ok(connection.closed);
      assert.equal(proxy.connections.length, 1);
      assert.equal(stopped.entries, 0);
      assert.equal(globSync(`${home}/**/recordings/*/recording.har`).length, 1);
    });
  }
);

row(
  'the receive limit comes only from the command flag: a limited recording before it in the same session and receive limit environment values leave the next recording without a limit past 1 MiB and 1,171 messages',
  async () => {
    await fixture(async ({ run, proxy, home, file, finished, navigated }) => {
      const limits = limitsFor(1);
      const first = run(['har-start', FLAG, '1', '--tab', 'TAB', path.join(home, 'first.har')]);
      await first.event('ready');
      first.child.stdin.end();
      const done = await first.ended;
      assert.equal(done.code, 0, done.stderr);
      assert.equal(first.events().at(-1).reason, 'stdin');
      const names = [
        'SLICC_RECEIVE_LIMIT_MIB',
        'SLICC_CDP_RECEIVE_LIMIT_MIB',
        'SLICC_HAR_RECEIVE_LIMIT_MIB',
        'PLAYWRIGHT_CLI_RECEIVE_LIMIT_MIB',
        'RECEIVE_LIMIT_MIB',
      ];
      for (const name of names) process.env[name] = '1';
      let held;
      try {
        held = run(['har-start', '--tab', 'TAB', file], { killMs: 120000 });
      } finally {
        for (const name of names) delete process.env[name];
      }
      await held.event('ready');
      const connection = proxy.connections.at(-1);
      assert.equal(proxy.connections.length, 2);
      const empty = JSON.stringify({ method: 'Flood.tick', params: { pad: '' } });
      const frame = textFrame(
        JSON.stringify({ method: 'Flood.tick', params: { pad: 'x'.repeat(1024 - empty.length) } })
      );
      assert.equal(await proxy.flood(connection, frame, 3000), 3000);
      finished('R1');
      navigated();
      await held.event('checkpoint', (event) => event.entries === 1);
      assert.ok(connection.toHolder.messages > 2 * limits.messages);
      assert.ok(connection.toHolder.bytes > 2 * limits.bytes);
      held.child.stdin.end();
      const ended = await held.ended;
      assert.equal(ended.code, 0, ended.stderr);
      assert.equal(held.events().at(-1).reason, 'stdin');
      assert.equal(held.events().at(-1).entries, 1);
      assert.deepEqual(lines(ended.stderr, RECEIVE), []);
    });
  }
);

async function sources(directory) {
  const out = [];
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    const file = path.join(directory, entry.name);
    if (entry.isDirectory()) out.push(...(await sources(file)));
    else if (entry.name.endsWith('.rs')) out.push(file);
  }
  return out;
}

row(
  'only har-start, record and the holder reattach construct a connection with a receive budget outside test code',
  async () => {
    const found = [];
    for (const file of await sources(path.join(root, 'crates'))) {
      const text = (await readFile(file, 'utf8')).split('\n#[cfg(test)]\nmod tests {')[0];
      for (const [index, line] of text.split('\n').entries())
        if (
          /\b(ws_connect_with|connect_with|open_dialed_with|capped_upgrade|capped_over|from_transport_with|Capped::new|ReceiveBudget::default|ReceiveBudget::new)\b/.test(
            line
          )
        )
          found.push(`${path.relative(root, file).split(path.sep).join('/')}: ${line.trim()}`);
    }
    assert.deepEqual(
      found
        .filter(
          (line) =>
            !line.startsWith('crates/cdp-client/src/receive_limit_test.rs:') &&
            !line.startsWith('crates/cdp-client/src/recording_close_test.rs:') &&
            !line.startsWith('crates/cdp-client/src/transport_error_test.rs:')
        )
        .sort(),
      [
        'crates/cdp-client/src/cdp.rs: pub fn connect_with(url: &str, budget: crate::net::ReceiveBudget) -> Result<Self, String> {',
        'crates/cdp-client/src/cdp.rs: let ws = crate::net::ws_connect_with(url, budget.clone())?;',
        'crates/cdp-client/src/cdp.rs: Ok(Self::from_transport_with(Box::new(ws), budget))',
        'crates/cdp-client/src/cdp.rs: pub fn from_transport_with(',
        'crates/cdp-client/src/cdp.rs: pub fn open_dialed_with(',
        'crates/cdp-client/src/cdp.rs: let cdp = Cdp::connect_with(&dialed, budget)?;',
        'crates/cdp-client/src/net.rs: pub fn ws_connect_with(url: &str, budget: ReceiveBudget) -> Result<Capped, String> {',
        'crates/cdp-client/src/net.rs: let upgraded = capped_upgrade(&parts, stream, budget, deadline);',
        'crates/cdp-client/src/net.rs: pub fn capped_over(stream: Box<dyn ReadWrite>, budget: ReceiveBudget) -> Result<Capped, String> {',
        'crates/cdp-client/src/net.rs: Ok(Capped::new(stream, Vec::new(), budget))',
        'crates/cdp-client/src/net.rs: fn capped_upgrade(',
        'crates/cdp-client/src/net.rs: Ok(Capped::new(stream, early, budget))',
        'crates/playwright-cli/src/commands.rs: Ok(limits) => limits.map(|limits| limits.map_or_else(crate::net::ReceiveBudget::default, crate::net::ReceiveBudget::new)),',
        'crates/playwright-cli/src/commands.rs: Some(budget) => cdp::open_dialed_with(start, runtime.as_deref(), budget.clone()),',
        'crates/playwright-cli/src/har.rs: let previous = Rc::new(RefCell::new(Some(std::mem::replace(cdp, Cdp::connect_with(endpoint, budget)?))));',
      ].sort()
    );
    const commands = await readFile(
      path.join(root, 'crates/playwright-cli/src/commands.rs'),
      'utf8'
    );
    assert.equal(commands.split('open(start.clone())').length - 1, 2);
    assert.equal(commands.split('cdp::open_dialed(').length - 1, 1);
    const har = await readFile(path.join(root, 'crates/playwright-cli/src/har.rs'), 'utf8');
    assert.ok(har.includes('let budget = cdp.receive_budget().unwrap_or_default();'));
    assert.ok(!har.includes('Cdp::connect('));
  }
);
