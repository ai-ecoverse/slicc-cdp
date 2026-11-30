import net from 'node:net';
import tls from 'node:tls';

const blocked = [];
globalThis.fetch = async (resource) => {
  blocked.push(`fetch ${String(resource)}`);
  throw new Error('fetch is blocked in this file');
};
net.Socket.prototype.connect = function (...args) {
  blocked.push(`connect ${JSON.stringify(args[0])}`);
  throw new Error('socket connect is blocked in this file');
};
net.connect = net.createConnection = (...args) => {
  blocked.push(`net.connect ${JSON.stringify(args[0])}`);
  throw new Error('net connect is blocked in this file');
};
tls.connect = (...args) => {
  blocked.push(`tls.connect ${JSON.stringify(args[0])}`);
  throw new Error('tls connect is blocked in this file');
};
process.env.PATH = '/usr/bin:/bin:/usr/sbin:/sbin';
delete process.env.SLICC_CDP_URL;

const { default: assert } = await import('node:assert/strict');
const { chmodSync, globSync } = await import('node:fs');
const { chmod, mkdir, mkdtemp, readFile, rm } = await import('node:fs/promises');
const { tmpdir } = await import('node:os');
const path = (await import('node:path')).default;
const { after, default: test } = await import('node:test');
const { fakeCdp } = await import('./fake-cdp.mjs');
const { harCommand, harHolder } = await import('./har-support.mjs');
await import('./watchdog.mjs');

const OLD_CAP = 10000;
const WARNING = 'the recording ended because';
const spawned = [];

after(() => {
  process.stderr.write(`har-volume-and-endings-fake blocked attempts: ${blocked.length}\n`);
  for (const attempt of blocked) process.stderr.write(`blocked: ${attempt}\n`);
  process.stderr.write(`har-volume-and-endings-fake spawns: ${spawned.length}\n`);
  assert.equal(blocked.length, 0, blocked.join('\n'));
});

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function until(check) {
  while (!check()) await pause(10);
}

async function fixture(body) {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-har-volume-'));
  const emitters = new Map();
  const state = { browser: undefined, recording: undefined, hook: undefined };
  const backend = await fakeCdp({
    onCommand(message, emit) {
      if (message.sessionId) emitters.set(message.sessionId, emit);
      else state.browser = emit;
      if (
        message.method === 'Target.setAutoAttach' &&
        message.params?.autoAttach &&
        message.sessionId &&
        !state.recording
      )
        state.recording = message.sessionId;
    },
    intercept(message, send) {
      const hook = state.hook;
      if (!hook?.when(message)) return false;
      state.hook = undefined;
      return hook.act(message, send) === true;
    },
  });
  assert.ok(backend.port < 9222 || backend.port > 9229, String(backend.port));
  const tab = { targetId: 'TAB', url: 'https://example.test/', loaderId: 'L' };
  backend.targets.push(tab);
  const holders = [];
  const run = (args, options) => {
    spawned.push(['--cdp', backend.url, ...args]);
    const held = harHolder(backend.url, args, home, options);
    holders.push(held);
    return held;
  };
  const command = (args) => {
    spawned.push(['--cdp', backend.url, ...args]);
    return harCommand(backend.url, args, home);
  };
  const detached = (session) =>
    backend.calls.some(
      (call) => call.method === 'Target.detachFromTarget' && call.params.sessionId === session
    );
  const send = (method, params) => {
    for (const [session, emit] of emitters) if (!detached(session)) emit(method, params);
  };
  const record = (method, params) => emitters.get(state.recording)(method, params);
  const finished = (id, emit = send) => {
    const url = `https://example.test/api/${id}`;
    emit('Network.requestWillBeSent', {
      requestId: id,
      loaderId: 'L',
      documentURL: tab.url,
      request: { url },
    });
    emit('Network.responseReceived', { requestId: id, response: { url, status: 200 } });
    emit('Network.loadingFinished', { requestId: id });
  };
  const extraInfo = (id) => {
    send('Network.requestWillBeSentExtraInfo', { requestId: id, headers: {} });
    send('Network.responseReceivedExtraInfo', { requestId: id, statusCode: 200, headers: {} });
  };
  const navigated = (page = tab) =>
    send('Page.frameNavigated', {
      frame: {
        id: page.targetId,
        loaderId: page.loaderId,
        url: page.url,
        securityOrigin: 'https://example.test',
      },
    });
  const destroyed = (targetId = tab.targetId) =>
    state.browser('Target.targetDestroyed', { targetId });
  const hook = (when, act) => {
    state.hook = { when, act };
  };
  const hooked = () => !state.hook;
  const disable = (message) =>
    message.method === 'Target.setAutoAttach' &&
    message.sessionId === state.recording &&
    message.params?.autoAttach === false;
  const lock = async () => {
    const locked = path.join(home, 'locked');
    await mkdir(locked);
    return {
      file: path.join(locked, 'traffic.har'),
      close: () => chmod(locked, 0o555),
      open: () => chmodSync(locked, 0o755),
    };
  };
  try {
    await body({
      home,
      backend,
      run,
      command,
      record,
      finished,
      extraInfo,
      navigated,
      destroyed,
      hook,
      hooked,
      disable,
      lock,
    });
  } finally {
    for (const held of holders) held.child.kill('SIGKILL');
    await backend.close();
    await chmod(path.join(home, 'locked'), 0o755).catch(() => {});
    await rm(home, { recursive: true, force: true });
  }
}

async function endedWithError(held, reason, warned) {
  const ended = await held.ended;
  assert.equal(ended.code, 1, ended.stderr);
  const stopped = held.events().at(-1);
  assert.equal(stopped.event, 'stopped');
  assert.equal(stopped.reason, reason);
  assert.equal(held.events().filter((event) => event.event === 'stopped').length, 1);
  assert.equal(warnings(ended.stderr).length, warned, ended.stderr);
  assert.match(stopped.error, /^session: /);
  return { ended, stopped };
}

async function onDisk(file) {
  return JSON.parse(await readFile(file, 'utf8')).log.entries.length;
}

function warnings(stderr) {
  return stderr.split('\n').filter((line) => line.includes(WARNING));
}

test('a target destruction keeps reason closed and prints no warning', async () => {
  await fixture(async ({ home, run, finished, navigated, destroyed }) => {
    const file = path.join(home, 'traffic.har');
    const held = run(['har-start', '--tab', 'TAB', file]);
    await held.event('ready');
    for (let index = 1; index <= 3; index += 1) finished(`R${index}`);
    navigated();
    await held.event('checkpoint', (event) => event.entries === 3);
    destroyed();
    const stopped = await held.event('stopped');
    const ended = await held.ended;
    assert.equal(ended.code, 0, ended.stderr);
    assert.equal(stopped.reason, 'closed');
    assert.equal(stopped.teardown, undefined);
    assert.equal(stopped.entries, 3);
    assert.equal(warnings(ended.stderr).length, 0, ended.stderr);
    assert.equal(JSON.parse(await readFile(file, 'utf8')).log.entries.length, 3);
  });
});

const lockable = { skip: process.platform === 'win32' || process.getuid?.() === 0 };

test('a failed final write reports the last saved entry count and fails har-stop', {
  skip: process.platform === 'win32' || process.getuid?.() === 0,
}, async () => {
  await fixture(async ({ home, run, command, finished, navigated }) => {
    const locked = path.join(home, 'locked');
    await mkdir(locked);
    const file = path.join(locked, 'traffic.har');
    const held = run(['har-start', '--tab', 'TAB', file]);
    await held.event('ready');
    for (let index = 1; index <= 3; index += 1) finished(`R${index}`);
    navigated();
    await held.event('checkpoint', (event) => event.entries === 3);
    await chmod(locked, 0o555);
    for (let index = 4; index <= 5; index += 1) finished(`R${index}`);
    const stop = await command(['har-stop']);
    assert.equal(stop.code, 1, stop.stdout);
    const answered = JSON.parse(stop.stdout);
    assert.equal(answered.reason, 'stop');
    assert.equal(answered.entries, 3);
    assert.match(answered.error, /^session: /);
    assert.equal(stop.stderr, `${answered.error}\n`);
    const ended = await held.ended;
    assert.notEqual(ended.code, 0);
    const stopped = held.events().at(-1);
    assert.equal(stopped.event, 'stopped');
    assert.equal(stopped.entries, 3);
    assert.equal(stopped.error, answered.error);
    assert.equal(JSON.parse(await readFile(file, 'utf8')).log.entries.length, 3);
  });
});

test(
  'a failing navigation checkpoint keeps reason error and reports the error',
  lockable,
  async () => {
    await fixture(async ({ run, command, finished, navigated, hook, hooked, disable, lock }) => {
      const locked = await lock();
      const held = run(['har-start', '--tab', 'TAB', locked.file]);
      await held.event('ready');
      for (let index = 1; index <= 3; index += 1) finished(`R${index}`);
      navigated();
      await held.event('checkpoint', (event) => event.entries === 3);
      await locked.close();
      finished('R4');
      hook(disable, () => {
        locked.open();
      });
      navigated();
      await held.event('stopped');
      const { stopped } = await endedWithError(held, 'error', 0);
      assert.ok(hooked());
      assert.equal(stopped.entries, await onDisk(locked.file));
      const stop = await command(['har-stop']);
      assert.equal(stop.code, 1, stop.stdout);
      assert.equal(JSON.parse(stop.stdout).reason, 'error');
    });
  }
);

test(
  'a recording whose first checkpoint cannot be written exits 1 before ready without a completion or a warning',
  lockable,
  async () => {
    await fixture(async ({ home, run, command, lock }) => {
      const locked = await lock();
      await locked.close();
      const held = run(['har-start', '--tab', 'TAB', locked.file]);
      const ended = await held.ended;
      assert.equal(ended.code, 1, ended.stderr);
      assert.match(ended.stderr, /^session: /);
      assert.equal(warnings(ended.stderr).length, 0);
      assert.ok(!held.events().some((event) => event.event === 'ready'));
      assert.ok(!held.events().some((event) => event.event === 'stopped'));
      assert.deepEqual(globSync(`${home}/**/*.done`), []);
      const stop = await command(['har-stop']);
      assert.equal(stop.code, 1);
      assert.equal(stop.stderr, 'har-stop: no HAR recording in progress\n');
    });
  }
);

test('har-start keeps recording past 10,001 distinct request ids and archives every finished one until har-stop', async () => {
  await fixture(async ({ home, run, command, finished, extraInfo, navigated, record }) => {
    const file = path.join(home, 'traffic.har');
    const held = run(['har-start', '--tab', 'TAB', file], { killMs: 180000 });
    await held.event('ready');
    for (let index = 1; index <= OLD_CAP + 1; index += 1) finished(`R${index}`, record);
    for (let index = 1; index <= 25; index += 1) extraInfo(`X${index}`);
    navigated();
    const checkpoint = await held.event('checkpoint', (event) => event.entries === OLD_CAP + 1);
    assert.equal(checkpoint.entries, OLD_CAP + 1);
    finished('AFTER', record);
    navigated();
    await held.event('checkpoint', (event) => event.entries === OLD_CAP + 2);
    assert.equal(held.child.exitCode, null);
    assert.ok(!held.events().some((event) => event.event === 'stopped'));
    assert.equal(warnings(held.output().stderr).length, 0, held.output().stderr);
    const stop = await command(['har-stop']);
    assert.equal(stop.code, 0, stop.stderr);
    const answered = JSON.parse(stop.stdout);
    assert.equal(answered.reason, 'stop');
    assert.equal(answered.entries, OLD_CAP + 2);
    const ended = await held.ended;
    assert.equal(ended.code, 0, ended.stderr);
    assert.equal(warnings(ended.stderr).length, 0, ended.stderr);
    const stopped = held.events().at(-1);
    assert.equal(stopped.event, 'stopped');
    assert.equal(stopped.reason, 'stop');
    assert.equal(stopped.entries, OLD_CAP + 2);
    const har = JSON.parse(await readFile(file, 'utf8'));
    assert.equal(har.log.version, '1.2');
    assert.equal(har.log.entries.length, OLD_CAP + 2);
    assert.equal(har.log.entries.at(-2).request.url, `https://example.test/api/R${OLD_CAP + 1}`);
    assert.equal(har.log.entries.at(-1).request.url, 'https://example.test/api/AFTER');
  });
});

test('record keeps recording past 10,001 ExtraInfo-only request ids after three completed requests', async () => {
  await fixture(async ({ run, command, finished, extraInfo, navigated, backend }) => {
    const held = run(['record', 'https://example.test/page'], { killMs: 180000 });
    const ready = await held.event('ready');
    await until(() => backend.calls.some((call) => call.method === 'Page.navigate'));
    const page = backend.targets.find((target) => target.targetId === ready.tab);
    for (let index = 1; index <= 3; index += 1) finished(`F${index}`);
    for (let index = 1; index <= OLD_CAP + 1; index += 1) extraInfo(`X${index}`);
    finished('F4');
    navigated({ ...page, url: 'https://example.test/barrier', loaderId: 'BARRIER' });
    await held.event('checkpoint', (event) => event.entries === 4);
    assert.equal(held.child.exitCode, null);
    assert.ok(!held.events().some((event) => event.event === 'stopped'));
    assert.equal(warnings(held.output().stderr).length, 0, held.output().stderr);
    const stop = await command(['stop-recording', ready.recordingId]);
    assert.equal(stop.code, 0, stop.stderr);
    assert.equal(JSON.parse(stop.stdout).reason, 'stop');
    const ended = await held.ended;
    assert.equal(ended.code, 0, ended.stderr);
    assert.equal(warnings(ended.stderr).length, 0, ended.stderr);
    assert.equal(JSON.parse(await readFile(ready.path, 'utf8')).log.entries.length, 4);
  });
});

test('an explicit embed request prints no private-output notice and no embed marker off Windows, and the notice once with a marked ready line on Windows', async () => {
  await fixture(async ({ home, run, finished, navigated }) => {
    const file = path.join(home, 'traffic.har');
    const held = run(['har-start', '--tab', 'TAB', '--content', 'embed', file]);
    const ready = await held.event('ready');
    finished('LAST');
    navigated();
    await held.event('checkpoint', (event) => event.entries === 1);
    held.child.stdin.end();
    const ended = await held.ended;
    assert.equal(ended.code, 0, ended.stderr);
    const notice =
      'bodies are not embedded on this platform because private output cannot be verified';
    const withheld = process.platform === 'win32';
    assert.equal(ready.embed, withheld ? 'withheld' : undefined);
    assert.equal(
      ended.stderr.split('\n').filter((line) => line.includes(notice)).length,
      withheld ? 1 : 0,
      ended.stderr
    );
    assert.equal(warnings(ended.stderr).length, 0, ended.stderr);
    assert.equal(held.events().at(-1).reason, 'stdin');
    assert.equal(await onDisk(file), 1);
  });
});
