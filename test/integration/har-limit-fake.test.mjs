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
const { chmod, mkdir, mkdtemp, readFile, rm, stat } = await import('node:fs/promises');
const { tmpdir } = await import('node:os');
const path = (await import('node:path')).default;
const { after, default: test } = await import('node:test');
const { fakeCdp } = await import('./fake-cdp.mjs');
const { harCommand, harHolder } = await import('./har-support.mjs');
await import('./watchdog.mjs');

const LIMIT = 10000;
const WARNING = 'the recording ended because it reached the limit of 10,000 requests';
const spawned = [];

after(() => {
  process.stderr.write(`har-limit-fake blocked attempts: ${blocked.length}\n`);
  for (const attempt of blocked) process.stderr.write(`blocked: ${attempt}\n`);
  process.stderr.write(`har-limit-fake spawns: ${spawned.length}\n`);
  assert.equal(blocked.length, 0, blocked.join('\n'));
});

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function until(check) {
  while (!check()) await pause(10);
}

async function fixture(body) {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-har-limit-'));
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
  const frameTree = (message) =>
    message.method === 'Page.getFrameTree' && message.sessionId === state.recording;
  const disable = (message) =>
    message.method === 'Target.setAutoAttach' &&
    message.sessionId === state.recording &&
    message.params?.autoAttach === false;
  const responseBody = (id) => (message) =>
    message.method === 'Network.getResponseBody' && message.params?.requestId === id;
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
      tab,
      run,
      command,
      send,
      record,
      finished,
      extraInfo,
      navigated,
      destroyed,
      hook,
      hooked,
      frameTree,
      disable,
      body: responseBody,
      lock,
      state,
    });
  } finally {
    for (const held of holders) held.child.kill('SIGKILL');
    await backend.close();
    await chmod(path.join(home, 'locked'), 0o755).catch(() => {});
    await rm(home, { recursive: true, force: true });
  }
}

async function terminal(held, file) {
  await held.event('stopped');
  const found = await stat(file);
  return { text: await readFile(file, 'utf8'), mtimeMs: found.mtimeMs, ino: found.ino };
}

async function settledFile(file, before) {
  await pause(750);
  const later = await stat(file);
  assert.equal(later.mtimeMs, before.mtimeMs);
  assert.equal(later.ino, before.ino);
  assert.equal(await readFile(file, 'utf8'), before.text);
  return before;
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

async function endedAtLimit(held) {
  const ended = await held.ended;
  assert.equal(ended.code, 0, ended.stderr);
  const stopped = held.events().at(-1);
  assert.equal(stopped.event, 'stopped');
  assert.equal(stopped.reason, 'limit');
  assert.equal(held.events().filter((event) => event.event === 'stopped').length, 1);
  assert.equal(warnings(ended.stderr).length, 1, ended.stderr);
  return { ended, stopped };
}

test('har-start ends at 10,000 finished requests and keeps a complete archive of them', async () => {
  await fixture(async ({ home, run, command, backend, finished, record, state }) => {
    const file = path.join(home, 'traffic.har');
    const held = run(['har-start', '--tab', 'TAB', file], { killMs: 180000 });
    await held.event('ready');
    for (let index = 1; index <= LIMIT + 25; index += 1) finished(`R${index}`, record);
    const last = await terminal(held, file);
    const { ended, stopped } = await endedAtLimit(held);
    assert.equal(stopped.entries, LIMIT);
    assert.match(warnings(ended.stderr)[0], /^har-start: /);
    const final = await settledFile(file, last);
    const [done] = globSync(`${home}/**/*.done`);
    assert.ok(done);
    assert.ok((await stat(file)).mtimeMs <= (await stat(done)).mtimeMs);
    const har = JSON.parse(final.text);
    assert.equal(har.log.version, '1.2');
    assert.equal(har.log.entries.length, LIMIT);
    assert.equal(har.log.entries.at(-1).request.url, `https://example.test/api/R${LIMIT}`);
    assert.ok(!final.text.includes(`/api/R${LIMIT + 1}"`));
    assert.ok(
      backend.calls.some(
        (call) =>
          call.method === 'Target.setAutoAttach' &&
          call.sessionId === state.recording &&
          call.params.autoAttach === false
      )
    );
    assert.ok(backend.calls.some((call) => call.method === 'Target.detachFromTarget'));
    const stop = await command(['har-stop']);
    assert.equal(stop.code, 0, stop.stderr);
    const answered = JSON.parse(stop.stdout);
    assert.equal(answered.recordingId, stopped.recordingId);
    assert.equal(answered.reason, 'limit');
    assert.equal(answered.state, 'stopped');
    assert.equal(answered.entries, LIMIT);
    assert.equal(warnings(stop.stderr).length, 0);
    const again = await command(['har-stop']);
    assert.equal(again.code, 1);
    assert.equal(again.stderr, 'har-stop: no HAR recording in progress\n');
    const untouched = await stat(file);
    assert.equal(untouched.mtimeMs, final.mtimeMs);
    assert.equal(untouched.ino, final.ino);
    assert.equal(await readFile(file, 'utf8'), final.text);
    assert.deepEqual(globSync(`${home}/**/*.har.stop`), []);
  });
});

test('har-start with 9,999 request ids keeps recording until har-stop', async () => {
  await fixture(async ({ home, run, command, finished, extraInfo, navigated }) => {
    const file = path.join(home, 'traffic.har');
    const held = run(['har-start', '--tab', 'TAB', file]);
    await held.event('ready');
    for (let index = 1; index <= 3; index += 1) finished(`R${index}`);
    for (let index = 4; index < LIMIT; index += 1) extraInfo(`X${index}`);
    navigated();
    await held.event('checkpoint', (event) => event.entries === 3);
    assert.equal(held.child.exitCode, null);
    assert.equal(warnings(held.output().stderr).length, 0);
    const stop = await command(['har-stop']);
    assert.equal(stop.code, 0, stop.stderr);
    assert.equal(JSON.parse(stop.stdout).reason, 'stop');
    const ended = await held.ended;
    assert.equal(ended.code, 0, ended.stderr);
    assert.equal(warnings(ended.stderr).length, 0);
    const har = JSON.parse(await readFile(file, 'utf8'));
    assert.equal(har.log.version, '1.2');
    assert.equal(har.log.entries.length, 3);
  });
});

test('record ends at the 9,997th ExtraInfo-only request id after three completed requests', async () => {
  await fixture(
    async ({ run, command, send, finished, extraInfo, navigated, backend, frameTree }) => {
      const held = run(['record', 'https://example.test/page']);
      const ready = await held.event('ready');
      await until(() => backend.calls.some((call) => call.method === 'Page.navigate'));
      const page = backend.targets.find((target) => target.targetId === ready.tab);
      for (let index = 1; index <= 2; index += 1) finished(`F${index}`);
      const third = [];
      finished('F3', (method, params) => third.push([method, params]));
      for (const [method, params] of third.slice(0, 2)) send(method, params);
      navigated(page);
      await held.event('checkpoint', (event) => event.entries === 2);
      for (let index = 1; index <= LIMIT - 4; index += 1) extraInfo(`X${index}`);
      send(...third[2]);
      navigated({ ...page, url: 'https://example.test/barrier', loaderId: 'BARRIER' });
      const barrier = await held.event('checkpoint', (event) => event.entries === 3);
      assert.equal(barrier.entries, 3);
      const trees = () => backend.calls.filter(frameTree).length;
      const seen = trees();
      await until(() => trees() >= seen + 2 || held.child.exitCode !== null);
      assert.equal(held.child.exitCode, null);
      assert.ok(!held.events().some((event) => event.event === 'stopped'));
      assert.equal(warnings(held.output().stderr).length, 0);
      extraInfo(`X${LIMIT - 3}`);
      const last = await terminal(held, ready.path);
      const { stopped } = await endedAtLimit(held);
      assert.equal(stopped.entries, 3);
      assert.equal(stopped.teardown, undefined);
      const final = await settledFile(ready.path, last);
      const har = JSON.parse(final.text);
      assert.equal(har.log.version, '1.2');
      assert.equal(har.log.entries.length, 3);
      const stop = await command(['stop-recording', ready.recordingId]);
      assert.equal(stop.code, 0, stop.stderr);
      assert.equal(JSON.parse(stop.stdout).reason, 'limit');
      const again = await command(['har-stop']);
      assert.equal(again.code, 1);
      assert.equal(again.stderr, 'har-stop: no HAR recording in progress\n');
      assert.equal(await readFile(ready.path, 'utf8'), final.text);
    }
  );
});

test('the 10,000th request id and the target destruction in one receive batch end with reason limit and one warning', async () => {
  await fixture(async ({ home, run, extraInfo, destroyed, hook, hooked, frameTree }) => {
    const file = path.join(home, 'traffic.har');
    const held = run(['har-start', '--tab', 'TAB', file]);
    await held.event('ready');
    for (let index = 1; index < LIMIT; index += 1) extraInfo(`X${index}`);
    hook(frameTree, () => {
      extraInfo(`X${LIMIT}`);
      destroyed();
    });
    await held.event('stopped');
    assert.ok(hooked());
    await endedAtLimit(held);
    assert.equal(JSON.parse(await readFile(file, 'utf8')).log.entries.length, 0);
  });
});

test('a target destruction sent after the event snapshot that holds the 10,000th pair, on its body read or on the terminal auto-attach disable where bodies are withheld, keeps reason limit and one warning', async () => {
  await fixture(
    async ({ home, run, backend, extraInfo, finished, destroyed, hook, hooked, body, disable }) => {
      const file = path.join(home, 'traffic.har');
      const embedded = process.platform !== 'win32';
      const held = run(['har-start', '--tab', 'TAB', '--content', 'embed', file]);
      const ready = await held.event('ready');
      assert.equal(ready.embed, embedded ? undefined : 'withheld');
      for (let index = 1; index < LIMIT; index += 1) extraInfo(`X${index}`);
      hook(embedded ? body('LAST') : disable, () => {
        destroyed();
      });
      finished('LAST');
      await held.event('stopped');
      assert.ok(hooked());
      assert.equal(backend.calls.some(body('LAST')), embedded);
      const { stopped } = await endedAtLimit(held);
      assert.equal(stopped.entries, 1);
      assert.equal(await onDisk(file), 1);
    }
  );
});

test('a manual stop that crosses the limit inside its terminal path ends with reason limit and one warning', async () => {
  await fixture(async ({ home, run, command, extraInfo, navigated, hook, hooked, state }) => {
    const file = path.join(home, 'traffic.har');
    const held = run(['har-start', '--tab', 'TAB', file]);
    await held.event('ready');
    for (let index = 1; index < LIMIT; index += 1) extraInfo(`X${index}`);
    navigated();
    await held.event('checkpoint');
    hook(
      (message) =>
        message.method === 'Target.setAutoAttach' &&
        message.sessionId === state.recording &&
        message.params.autoAttach === false,
      () => {
        extraInfo(`X${LIMIT}`);
      }
    );
    const stop = await command(['har-stop']);
    assert.ok(hooked());
    assert.equal(stop.code, 0, stop.stderr);
    assert.equal(JSON.parse(stop.stdout).reason, 'limit');
    await endedAtLimit(held);
  });
});

test('a stop marker and the limit both present before the terminal decision end with reason limit whichever the holder checks first', async () => {
  await fixture(async ({ home, run, command, extraInfo, hook, hooked, frameTree, tab }) => {
    const file = path.join(home, 'traffic.har');
    const held = run(['har-start', '--tab', 'TAB', file]);
    await held.event('ready');
    for (let index = 1; index < LIMIT; index += 1) extraInfo(`X${index}`);
    let release;
    hook(frameTree, (message, send) => {
      release = () =>
        send({
          id: message.id,
          sessionId: message.sessionId,
          result: {
            frameTree: {
              frame: {
                id: tab.targetId,
                loaderId: tab.loaderId,
                url: tab.url,
                securityOrigin: 'https://example.test',
              },
              childFrames: [],
            },
          },
        });
      return true;
    });
    await until(() => hooked() && release);
    extraInfo(`X${LIMIT}`);
    const stopping = command(['har-stop']);
    await until(() => globSync(`${home}/**/*.har.stop`).length > 0);
    release();
    const stop = await stopping;
    assert.equal(stop.code, 0, stop.stderr);
    assert.equal(JSON.parse(stop.stdout).reason, 'limit');
    await endedAtLimit(held);
  });
});

test('a target destruction without the limit keeps reason closed and prints no warning', async () => {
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

const lockable = { skip: process.platform === 'win32' || process.getuid?.() === 0 };

test(
  'the 10,000th pair before a queued navigation whose checkpoint fails ends with reason limit, one warning and the error',
  lockable,
  async () => {
    await fixture(
      async ({ run, command, extraInfo, navigated, hook, hooked, frameTree, disable, lock }) => {
        const locked = await lock();
        const held = run(['har-start', '--tab', 'TAB', locked.file]);
        await held.event('ready');
        await locked.close();
        for (let index = 1; index < LIMIT; index += 1) extraInfo(`X${index}`);
        hook(frameTree, () => {
          extraInfo(`X${LIMIT}`);
          navigated();
          hook(disable, () => {
            locked.open();
          });
        });
        await held.event('stopped');
        const { stopped } = await endedWithError(held, 'limit', 1);
        assert.ok(hooked());
        assert.equal(stopped.entries, await onDisk(locked.file));
        const stop = await command(['har-stop']);
        assert.equal(stop.code, 1, stop.stdout);
        const answered = JSON.parse(stop.stdout);
        assert.equal(answered.reason, 'limit');
        assert.equal(answered.error, stopped.error);
        assert.equal(stop.stderr, `${stopped.error}\n`);
      }
    );
  }
);

test(
  'a navigation sent after the event snapshot that holds the 10,000th pair fails its checkpoint in the terminal catch-up and keeps reason limit, one warning and the error',
  lockable,
  async () => {
    await fixture(
      async ({
        run,
        command,
        extraInfo,
        finished,
        navigated,
        hook,
        hooked,
        body,
        disable,
        lock,
      }) => {
        const locked = await lock();
        const held = run(['har-start', '--tab', 'TAB', '--content', 'embed', locked.file]);
        await held.event('ready');
        await locked.close();
        for (let index = 1; index < LIMIT; index += 1) extraInfo(`X${index}`);
        hook(body('LAST'), () => {
          navigated();
          hook(disable, () => {
            locked.open();
          });
        });
        finished('LAST');
        await held.event('stopped');
        const { stopped } = await endedWithError(held, 'limit', 1);
        assert.ok(hooked());
        assert.equal(stopped.entries, 1);
        assert.equal(await onDisk(locked.file), 1);
        const stop = await command(['har-stop']);
        assert.equal(stop.code, 1, stop.stdout);
        assert.equal(JSON.parse(stop.stdout).reason, 'limit');
      }
    );
  }
);

test(
  'a failing navigation checkpoint with a target close queued behind it after the limit keeps reason limit and the error',
  lockable,
  async () => {
    await fixture(
      async ({ run, extraInfo, navigated, destroyed, hook, hooked, frameTree, disable, lock }) => {
        const locked = await lock();
        const held = run(['har-start', '--tab', 'TAB', locked.file]);
        await held.event('ready');
        await locked.close();
        for (let index = 1; index < LIMIT; index += 1) extraInfo(`X${index}`);
        hook(frameTree, () => {
          extraInfo(`X${LIMIT}`);
          navigated();
          destroyed();
          hook(disable, () => {
            locked.open();
          });
        });
        await held.event('stopped');
        const { stopped } = await endedWithError(held, 'limit', 1);
        assert.ok(hooked());
        assert.equal(stopped.entries, await onDisk(locked.file));
      }
    );
  }
);

test(
  'a failing navigation checkpoint with a stop marker already written after the limit keeps reason limit and the error',
  lockable,
  async () => {
    await fixture(
      async ({
        home,
        run,
        command,
        extraInfo,
        navigated,
        hook,
        hooked,
        frameTree,
        disable,
        lock,
        tab,
      }) => {
        const locked = await lock();
        const held = run(['har-start', '--tab', 'TAB', locked.file]);
        await held.event('ready');
        await locked.close();
        for (let index = 1; index < LIMIT; index += 1) extraInfo(`X${index}`);
        let release;
        hook(frameTree, (message, send) => {
          release = () =>
            send({
              id: message.id,
              sessionId: message.sessionId,
              result: {
                frameTree: {
                  frame: {
                    id: tab.targetId,
                    loaderId: tab.loaderId,
                    url: tab.url,
                    securityOrigin: 'https://example.test',
                  },
                  childFrames: [],
                },
              },
            });
          return true;
        });
        await until(() => hooked() && release);
        extraInfo(`X${LIMIT}`);
        navigated();
        const stopping = command(['har-stop']);
        await until(() => globSync(`${home}/**/*.har.stop`).length > 0);
        hook(disable, () => {
          locked.open();
        });
        release();
        const stop = await stopping;
        assert.equal(stop.code, 1, stop.stdout);
        const answered = JSON.parse(stop.stdout);
        assert.equal(answered.reason, 'limit');
        assert.match(answered.error, /^session: /);
        const { stopped } = await endedWithError(held, 'limit', 1);
        assert.ok(hooked());
        assert.equal(stopped.entries, await onDisk(locked.file));
      }
    );
  }
);

test(
  'a failing navigation checkpoint without the limit keeps reason error and reports the error',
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

test('an explicit embed request at the limit prints no private-output notice and no embed marker off Windows, the notice once before the cap warning and a marked ready line on Windows, and the cap warning as the last stderr line', async () => {
  await fixture(async ({ home, run, extraInfo, finished }) => {
    const file = path.join(home, 'traffic.har');
    const held = run(['har-start', '--tab', 'TAB', '--content', 'embed', file]);
    const ready = await held.event('ready');
    for (let index = 1; index < LIMIT; index += 1) extraInfo(`X${index}`);
    finished('LAST');
    const { ended, stopped } = await endedAtLimit(held);
    const notice =
      'bodies are not embedded on this platform because private output cannot be verified';
    const withheld = process.platform === 'win32';
    const lines = ended.stderr.split('\n');
    assert.equal(ready.embed, withheld ? 'withheld' : undefined);
    assert.equal(
      lines.filter((line) => line.includes(notice)).length,
      withheld ? 1 : 0,
      ended.stderr
    );
    if (withheld)
      assert.ok(ended.stderr.indexOf(notice) < ended.stderr.indexOf(WARNING), ended.stderr);
    assert.ok(lines.at(-2).includes(WARNING), ended.stderr);
    assert.equal(stopped.entries, 1);
    assert.equal(await onDisk(file), 1);
  });
});
