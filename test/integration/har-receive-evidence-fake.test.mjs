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

const { default: assert } = await import('node:assert/strict');
const { EventEmitter } = await import('node:events');
const { after, default: test } = await import('node:test');
const { forcedEvidence, forcedEvidenceLine, forcedInjection, frameTreeRead, holderEvents } =
  await import('./har-receive-evidence.mjs');
const { OVERSIZED, receiveProxy, textFrame } = await import('./receive-proxy.mjs');
await import('./watchdog.mjs');

after(() => {
  process.stderr.write(`har-receive-evidence-fake blocked attempts: ${blocked.length}\n`);
  for (const attempt of blocked) process.stderr.write(`blocked: ${attempt}\n`);
  assert.equal(blocked.length, 0, blocked.join('\n'));
});

const RECORDING = 'RECORDING-SESSION-000000AAAAAA';
const GUARD = 'GUARD-SESSION-000000BBBBBB';
const WORKER = 'WORKER-SESSION-000000CCCCCC';
const TAB = 'PAGE-TARGET-000000DDDDDD';
const PREFIX = 'forced evidence: ';

const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function frames(onMessage) {
  let pending = Buffer.alloc(0);
  return (chunk) => {
    pending = Buffer.concat([pending, chunk]);
    for (;;) {
      if (pending.length < 2) return;
      let length = pending[1] & 0x7f;
      let head = 2;
      if (length === 126) {
        if (pending.length < 4) return;
        length = pending.readUInt16BE(2);
        head = 4;
      }
      const mask = pending[1] & 0x80 ? 4 : 0;
      if (pending.length < head + mask + length) return;
      const payload = Buffer.from(pending.subarray(head + mask, head + mask + length));
      if (mask) {
        const key = pending.subarray(head, head + 4);
        for (let i = 0; i < payload.length; i += 1) payload[i] ^= key[i & 3];
      }
      pending = pending.subarray(head + mask + length);
      onMessage(JSON.parse(payload.toString('utf8')));
    }
  };
}

function upgraded(socket, onOpen) {
  let head = Buffer.alloc(0);
  const listen = (chunk) => {
    head = Buffer.concat([head, chunk]);
    const end = head.indexOf('\r\n\r\n');
    if (end < 0) return;
    socket.off('data', listen);
    onOpen(head.subarray(end + 4));
  };
  socket.on('data', listen);
}

async function fakeBrowser() {
  const sockets = new Set();
  const seen = [];
  let hang = () => false;
  const server = net.createServer((socket) => {
    sockets.add(socket);
    socket.on('close', () => sockets.delete(socket));
    socket.on('error', () => {});
    upgraded(socket, (rest) => {
      socket.write(
        'HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n'
      );
      const read = frames((message) => {
        seen.push(message);
        if (hang(message)) return;
        const reply = { id: message.id, result: {} };
        if (message.sessionId) reply.sessionId = message.sessionId;
        socket.write(textFrame(JSON.stringify(reply)));
      });
      socket.on('data', read);
      if (rest.length) read(rest);
    });
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  return {
    port: server.address().port,
    seen,
    hang(when) {
      hang = when;
    },
    emit(event) {
      for (const socket of sockets) socket.write(textFrame(JSON.stringify(event)));
    },
    close: () =>
      new Promise((resolve) => {
        for (const socket of sockets) socket.destroy();
        server.close(resolve);
      }),
  };
}

async function fakeHolder(port) {
  const socket = net.connect(port, '127.0.0.1');
  socket.on('error', () => {});
  const raw = [];
  socket.on('data', (chunk) => raw.push(chunk));
  const replies = new Map();
  let next = 0;
  await new Promise((resolve) => {
    upgraded(socket, (rest) => {
      const read = frames((message) => {
        replies.get(message.id)?.(message);
        replies.delete(message.id);
      });
      socket.on('data', read);
      if (rest.length) read(rest);
      resolve();
    });
    socket.write(
      'GET /devtools/browser/fake HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n'
    );
  });
  return {
    send(method, sessionId) {
      next += 1;
      const id = next;
      const reply = new Promise((resolve) => replies.set(id, resolve));
      socket.write(
        textFrame(JSON.stringify({ id, method, params: {}, ...(sessionId && { sessionId }) }))
      );
      return reply;
    },
    received: () => Buffer.concat(raw),
    destroy: () => socket.destroy(),
  };
}

async function within(what, ms, work) {
  let timer;
  try {
    return await Promise.race([
      work,
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error(`${what} timed out after ${ms}ms`)), ms);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

async function recorded(connection, count) {
  const end = Date.now() + 5000;
  while (connection.timeline.length < count) {
    if (Date.now() > end)
      throw new Error(`the proxy recorded ${connection.timeline.length} commands`);
    await delay(5);
  }
}

function status(event, entries) {
  return `${JSON.stringify({ entries, event, path: '/private/forced.har', recordingId: 'rec-1', tab: TAB })}\n`;
}

test('a forced injection timeout prints the rule time, the stamped holder events, the unanswered frame-tree read before the rule, what the proxy saw after it and the session suffixes', async () => {
  const browser = await fakeBrowser();
  allowed.add(browser.port);
  const proxy = await receiveProxy(`ws://127.0.0.1:${browser.port}/devtools/browser/fake`);
  allowed.add(proxy.port);
  const stdout = new EventEmitter();
  const evidence = { marks: {}, pauses: {}, sessions: {}, holder: holderEvents(stdout) };
  const holder = await fakeHolder(proxy.port);
  try {
    await holder.send('Target.attachToTarget');
    await holder.send('Page.getFrameTree', RECORDING);
    const ready = status('ready', 0);
    stdout.emit('data', `${ready}${status('paused', 0).slice(0, 9)}`);
    stdout.emit('data', Buffer.from(`${status('paused', 0).slice(9)}${status('resumed', 0)}`));
    stdout.emit('data', status('checkpoint', 0));
    Object.assign(evidence.sessions, { recording: RECORDING, guard: GUARD });
    const [connection] = proxy.connections;
    proxy.withhold(
      (message) =>
        message.method === 'Fetch.requestPaused' && message.params?.responseStatusCode !== undefined
    );
    proxy.withhold(
      (message) =>
        message.method === 'Target.attachedToTarget' &&
        message.params?.targetInfo?.type === 'worker'
    );
    browser.emit({
      method: 'Fetch.requestPaused',
      sessionId: RECORDING,
      params: {
        requestId: 'interception-1',
        responseStatusCode: 200,
        request: { url: 'http://127.0.0.1:1/held' },
      },
    });
    evidence.pauses.response = await within(
      'the response pause',
      5000,
      proxy.withheldMatching((message) => message.params?.responseStatusCode === 200)
    );
    browser.emit({
      method: 'Target.attachedToTarget',
      sessionId: RECORDING,
      params: {
        sessionId: WORKER,
        targetInfo: { targetId: 'WORKER-TARGET-000000EEEEEE', type: 'worker' },
        waitingForDebugger: true,
      },
    });
    const worker = await within(
      'the worker pause',
      5000,
      proxy.withheldMatching((message) => message.method === 'Target.attachedToTarget')
    );
    evidence.pauses.worker = worker;
    evidence.sessions.worker = worker.params.sessionId;
    await delay(10);
    evidence.marks.withholdAll = Date.now();
    proxy.withhold((message) => typeof message.method === 'string');
    evidence.marks.protectedNavigation = Date.now();
    browser.hang((message) => message.method === 'Page.getFrameTree');
    holder.send('Page.getFrameTree', RECORDING);
    await recorded(connection, 3);
    browser.emit({
      method: 'Fetch.requestPaused',
      sessionId: GUARD,
      params: {
        requestId: 'interception-2',
        resourceType: 'Document',
        request: { url: 'http://seven.sliccy.ai:1/doc' },
      },
    });
    evidence.pauses.document = await within(
      'the document pause',
      5000,
      proxy.withheldMatching((message) => message.params?.resourceType === 'Document')
    );
    stdout.emit('data', status('checkpoint', 2));
    await delay(25);
    evidence.marks.rule = Date.now();
    const injection = proxy.injectOn((message) => message.method === 'Page.getFrameTree');
    await delay(25);
    await holder.send('Target.getTargetInfo');
    browser.emit({
      method: 'Target.targetInfoChanged',
      params: { targetInfo: { targetId: TAB, type: 'page', url: 'http://seven.sliccy.ai:1/doc' } },
    });
    await within(
      'the late event',
      5000,
      proxy.until(() => connection.withheld.length === 4)
    );
    const failure = await within('the injection', 200, injection).then(
      () => null,
      (error) => error
    );
    assert.equal(failure?.message, 'the injection timed out after 200ms');
    const failedAt = Date.now();
    const printed = forcedEvidenceLine({ ...evidence, connections: proxy.connections, failedAt });
    assert.ok(printed.startsWith(PREFIX), printed);
    for (const hidden of ['http', 'sliccy', '/private/', 'rec-1', 'interception', 'SESSION-0'])
      assert.equal(printed.includes(hidden), false, `${hidden} in ${printed}`);
    const found = JSON.parse(printed.slice(PREFIX.length));
    assert.deepEqual(
      found,
      forcedEvidence({ ...evidence, connections: proxy.connections, failedAt })
    );
    assert.equal(found.ruleRegistered, true);
    assert.equal(found.marks.rule, 0);
    assert.ok(found.marks.withholdAll <= found.marks.protectedNavigation, printed);
    assert.ok(found.marks.protectedNavigation <= -10, printed);
    assert.ok(found.marks.failed >= 190, printed);
    assert.equal(found.injection, null);
    assert.deepEqual(
      found.holder.map(({ event, entries }) => [event, entries]),
      [
        ['ready', 0],
        ['paused', 0],
        ['resumed', 0],
        ['checkpoint', 0],
        ['checkpoint', 2],
      ]
    );
    for (const item of found.holder) {
      assert.deepEqual(Object.keys(item), ['event', 'entries', 'at']);
      assert.ok(Number.isInteger(item.at) && item.at <= -10, printed);
    }
    assert.deepEqual(found.sessions, { recording: 'AAAAAA', guard: 'BBBBBB', worker: 'CCCCCC' });
    assert.deepEqual(Object.keys(found.pauses), ['response', 'worker', 'document']);
    assert.deepEqual(
      Object.values(found.pauses).map(({ s, c }) => [s, c]),
      [
        ['AAAAAA', 0],
        ['AAAAAA', 0],
        ['BBBBBB', 0],
      ]
    );
    assert.ok(found.pauses.response.at <= found.pauses.worker.at, printed);
    assert.ok(found.pauses.worker.at < found.marks.withholdAll, printed);
    assert.ok(found.pauses.document.at >= found.marks.protectedNavigation, printed);
    assert.ok(found.pauses.document.at <= -10, printed);
    const last = found.lastFrameTreeBeforeRule;
    assert.equal(last.s, 'AAAAAA');
    assert.equal(last.c, 0);
    assert.equal(last.reply, null);
    assert.ok(last.at >= found.marks.protectedNavigation && last.at <= -10, printed);
    assert.deepEqual(found.frameTreesAfterRule, []);
    assert.deepEqual(found.commandsAfterRule, { 'Target.getTargetInfo': 1 });
    assert.deepEqual(found.connections, [
      {
        c: 0,
        commands: 4,
        afterRule: 1,
        unanswered: 1,
        withheld: 4,
        injected: false,
        frozen: false,
        holderEnded: false,
        closed: false,
      },
    ]);
    assert.deepEqual(
      found.entries.map(({ m, s, reply }) => [m, s, reply === null ? null : 'answered']),
      [
        ['Target.attachToTarget', null, 'answered'],
        ['Page.getFrameTree', 'AAAAAA', 'answered'],
        ['Page.getFrameTree', 'AAAAAA', null],
        ['Target.getTargetInfo', null, 'answered'],
      ]
    );
    assert.ok(found.entries.every((entry) => Number.isInteger(entry.at)));
    assert.ok(found.entries[3].at >= 10 && found.entries[3].reply >= found.entries[3].at);
    assert.equal(found.unansweredCount, 1);
    assert.equal(found.unanswered[0].method, 'Page.getFrameTree');
    assert.equal(found.unanswered[0].s, 'AAAAAA');
    assert.equal(found.unanswered[0].c, 0);
    assert.ok(found.unanswered[0].ageMs >= 200, printed);
    assert.deepEqual(found.withheldBeforeRule.counts, { 'Fetch.requestPaused': 1 });
    assert.equal(found.withheldBeforeRule.last[0].s, 'BBBBBB');
    assert.ok(found.withheldBeforeRule.last[0].at <= -10, printed);
    assert.deepEqual(found.withheldAfterRule.counts, { 'Target.targetInfoChanged': 1 });
    assert.equal(found.withheldAfterRule.first[0].t, 'DDDDDD');
    assert.ok(found.withheldAfterRule.first[0].at >= 10, printed);
  } finally {
    holder.destroy();
    await proxy.close();
    await browser.close();
  }
});

test('forced evidence before the rule uses the failure time as zero, and a broken input prints why instead of throwing', () => {
  const failedAt = Date.now();
  const found = forcedEvidence({
    connections: [],
    marks: { withholdAll: failedAt - 50 },
    pauses: { response: undefined },
    sessions: { recording: undefined },
    holder: [{ event: 'ready', entries: 0, at: failedAt - 70 }],
    failedAt,
  });
  assert.equal(found.ruleRegistered, false);
  assert.deepEqual(found.marks, {
    withholdAll: -50,
    protectedNavigation: null,
    rule: null,
    failed: 0,
  });
  assert.deepEqual(found.pauses, { response: { s: null, at: null, c: null } });
  assert.deepEqual(found.sessions, { recording: null });
  assert.deepEqual(found.holder, [{ event: 'ready', entries: 0, at: -70 }]);
  assert.equal(found.lastFrameTreeBeforeRule, null);
  assert.equal(found.unansweredCount, 0);
  assert.match(forcedEvidenceLine({}), /^forced evidence unavailable: /);
});

const OLD_ROW = (proxy) => proxy.injectOn(frameTreeRead);
const ROWS = [
  ['old', OLD_ROW],
  ['new', forcedInjection],
];

async function rig() {
  const browser = await fakeBrowser();
  allowed.add(browser.port);
  const proxy = await receiveProxy(`ws://127.0.0.1:${browser.port}/devtools/browser/fake`);
  allowed.add(proxy.port);
  const holder = await fakeHolder(proxy.port);
  const close = async () => {
    holder.destroy();
    await proxy.close();
    await browser.close();
  };
  return { browser, proxy, holder, close };
}

async function documentPause(browser, proxy) {
  browser.emit({
    method: 'Fetch.requestPaused',
    sessionId: GUARD,
    params: {
      requestId: 'interception-3',
      resourceType: 'Document',
      request: { url: 'http://seven.sliccy.ai:1/doc' },
    },
  });
  await within(
    'the document pause',
    5000,
    proxy.withheldMatching((message) => message.params?.resourceType === 'Document')
  );
}

const reads = (browser) => browser.seen.filter(frameTreeRead).map((message) => message.id);
const endsOversized = (bytes) => bytes.subarray(-OVERSIZED.length).equals(OVERSIZED);

async function outstandingOrdering(arm) {
  const { browser, proxy, holder, close } = await rig();
  try {
    await holder.send('Page.getFrameTree', RECORDING);
    proxy.withhold((message) => typeof message.method === 'string');
    browser.hang(frameTreeRead);
    holder.send('Page.getFrameTree', RECORDING);
    const [connection] = proxy.connections;
    await recorded(connection, 2);
    await documentPause(browser, proxy);
    await delay(10);
    const outcome = await within('the injection', 200, arm(proxy)).then(
      (found) => found,
      (error) => error
    );
    await delay(25);
    const received = holder.received().length;
    browser.emit({ id: 2, sessionId: RECORDING, result: {} });
    await delay(25);
    return {
      outcome,
      connection,
      reads: reads(browser),
      oversized: endsOversized(holder.received()),
      lateReplyForwarded: holder.received().length !== received,
    };
  } finally {
    await close();
  }
}

async function sentOrdering(arm) {
  const { browser, proxy, holder, close } = await rig();
  try {
    await holder.send('Page.getFrameTree', RECORDING);
    proxy.withhold((message) => typeof message.method === 'string');
    const [connection] = proxy.connections;
    await documentPause(browser, proxy);
    let fired = false;
    const injection = arm(proxy);
    injection.then(() => {
      fired = true;
    });
    await delay(25);
    const firedBeforeRead = fired || Boolean(connection.injected);
    holder.send('Page.getFrameTree', RECORDING);
    const outcome = await within('the injection', 1000, injection).then(
      (found) => found,
      (error) => error
    );
    await delay(25);
    return {
      firedBeforeRead,
      outcome,
      connection,
      reads: reads(browser),
      oversized: endsOversized(holder.received()),
    };
  } finally {
    await close();
  }
}

test('the old forced row misses a frame-tree read outstanding at registration and the new row injects on it', async () => {
  const results = {};
  for (const [name, arm] of ROWS) results[name] = await outstandingOrdering(arm);
  const { old, new: fixed } = results;
  assert.equal(old.outcome?.message, 'the injection timed out after 200ms');
  assert.equal(old.connection.injected, null);
  assert.equal(old.connection.frozen, false);
  assert.equal(old.oversized, false);
  assert.deepEqual(old.reads, [1, 2]);
  assert.ok(!(fixed.outcome instanceof Error), String(fixed.outcome?.message));
  assert.equal(fixed.outcome.outstanding, true);
  assert.equal(fixed.outcome.connection, fixed.connection);
  assert.equal(fixed.outcome.message.id, 2);
  assert.equal(fixed.outcome.message.method, 'Page.getFrameTree');
  assert.equal(fixed.outcome.message.sessionId, RECORDING);
  assert.equal(fixed.connection.frozen, true);
  assert.equal(fixed.connection.injected.bytes, OVERSIZED.length);
  assert.equal(fixed.connection.fromHolder.after, 0);
  assert.equal(fixed.oversized, true);
  assert.equal(fixed.lateReplyForwarded, false);
  assert.deepEqual(fixed.reads, [1, 2]);
});

test('both forced rows wait past an answered frame-tree read and inject on a read sent after registration without forwarding it', async () => {
  for (const [name, arm] of ROWS) {
    const found = await sentOrdering(arm);
    assert.equal(found.firedBeforeRead, false, name);
    assert.ok(!(found.outcome instanceof Error), `${name}: ${found.outcome?.message}`);
    assert.equal(found.outcome.outstanding, false, name);
    assert.equal(found.outcome.message.id, 2, name);
    assert.equal(found.outcome.connection, found.connection, name);
    assert.equal(found.connection.frozen, true, name);
    assert.equal(found.connection.fromHolder.after, 0, name);
    assert.equal(found.oversized, true, name);
    assert.deepEqual(found.reads, [1], name);
  }
});
