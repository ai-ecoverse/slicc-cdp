import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { evalBackend } from './eval-backend.mjs';
import { evalCommand as command, evalHolder as holder } from './eval-support.mjs';
import './watchdog.mjs';

for (const world of ['main', 'isolated']) {
  for (const mode of ['owned', 'missed', 'miss-first', 'resumed', 'scriptless']) {
    const missPause = mode !== 'owned';
    test(`eval-attach early fake ${world}: ${mode} pause`, async () => {
      const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-early-fake-'));
      const backend = await evalBackend({
        missPause: mode === 'missed',
        noScripts: mode === 'scriptless',
        missFirstPause: mode === 'miss-first',
        resumeBeforeEval: mode === 'resumed',
      });
      const tab = { targetId: 'TAB', url: 'https://example.test/initial', loaderId: 'L' };
      backend.targets.push(tab);
      await writeFile(path.join(home, 'shim.js'), 'send({arbitrary: "early source"});');
      const held = holder(
        backend.url,
        ['eval-attach', 'shim.js', '--tab', 'TAB', '--world', world, '--early'],
        home
      );
      try {
        assert.equal((await held.event('ready')).early, true);
        await held.event('refused', (event) => event.reason === 'late');
        backend.navigate(tab, 'https://example.test/next', 'NEXT');
        if (missPause) {
          await held.event(
            'refused',
            () => held.events().filter((event) => event.event === 'refused').length === 2
          );
          assert.equal(held.events().filter((event) => event.event === 'document-ready').length, 0);
        } else {
          const ready = await held.event('document-ready');
          assert.equal(ready.early, true);
          assert.equal(ready.loaderId, 'NEXT');
          assert.deepEqual((await held.event('message')).payload, { arbitrary: 'early source' });
        }
        if (mode === 'scriptless') {
          backend.navigate(tab, 'https://vault.sliccy.ai/private', 'PROTECTED');
          const { attachmentId } = await held.event('ready');
          assert.deepEqual(await held.event('refused', (event) => event.reason === 'guard'), {
            event: 'refused',
            attachmentId,
            tab: 'TAB',
            frameId: 'TAB',
            reason: 'guard',
          });
          assert.doesNotMatch(JSON.stringify(held.events()), /vault|private|PROTECTED/);
        }
        held.child.stdin.end();
        assert.equal((await held.ended).code, 0);
        const installs = backend.calls.filter((call) =>
          call.params?.expression?.startsWith('(() => { const queue = [];')
        );
        assert.equal(installs.length, missPause ? 0 : 1);
        assert.equal(
          backend.calls.filter(
            (call) => call.method === 'Slicc.action' && call.params.phase === 'start'
          ).length,
          mode === 'resumed' ? 1 : installs.length
        );
        assert.ok(
          !backend.calls.some((call) =>
            ['Page.addScriptToEvaluateOnNewDocument', 'Runtime.addBinding'].includes(call.method)
          )
        );
      } finally {
        held.child.kill('SIGKILL');
        await backend.close();
        await rm(home, { recursive: true, force: true });
      }
    });
  }
}

for (const world of ['main', 'isolated']) {
  test(`eval-attach fake ${world}: navigation, new tabs, scope misses, send and detach`, async () => {
    const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-fake-'));
    const backend = await evalBackend();
    const tab = { targetId: 'TAB', url: 'https://example.test/a', loaderId: 'L' };
    backend.targets.push(tab, { targetId: 'MISS', url: 'https://other.test/', loaderId: 'M' });
    await writeFile(
      path.join(home, 'shim.js'),
      'send({href: location.href, data: "line\\n\\u009b"});'
    );
    const held = holder(
      backend.url,
      ['eval-attach', 'shim.js', '--host', '*.example.test', '--world', world],
      home
    );
    try {
      const ready = await held.event('ready');
      assert.match(ready.attachmentId, /^eval-[a-f0-9]{24}$/);
      const first = await held.event('document-ready');
      assert.equal(first.early, false);
      assert.equal(first.world, world);
      assert.equal(first.frameId, 'TAB');
      assert.equal(first.loaderId, 'L');
      const message = await held.event('message');
      assert.equal(message.payload.href, tab.url);
      assert.equal(message.payload.data, 'line\n\u009b');
      backend.navigate(tab, 'https://example.test/a/b', 'NEXT');
      await held.event('document-ready', (event) => event.loaderId === 'NEXT');
      await held.event('message', (event) => event.loaderId === 'NEXT');
      backend.targets.push({ targetId: 'NEW', url: 'https://x.example.test/a', loaderId: 'NEW-L' });
      await held.event('message', (event) => event.tab === 'NEW');
      assert.ok(!held.events().some((event) => event.tab === 'MISS'));
      assert.equal(
        held.events().filter((event) => event.event === 'document-ready' && event.loaderId === 'L')
          .length,
        1
      );
      const wrong = await command(backend.url, ['eval-detach', 'wrong-id'], home);
      assert.equal(wrong.code, 1);
      const detached = await command(backend.url, ['eval-detach', ready.attachmentId], home);
      assert.equal(detached.code, 0, detached.stderr);
      const result = await held.ended;
      assert.equal(result.code, 0, result.stderr);
      assert.deepEqual(JSON.parse(detached.stdout), held.events().at(-1));
      assert.equal(held.events().at(-1).reason, 'detach');
      const installed = backend.calls.filter((call) =>
        call.params?.expression?.startsWith('(() => { const queue = [];')
      );
      assert.equal(installed.length, 3);
      const actions = backend.calls.filter((call) => call.method === 'Slicc.action');
      assert.equal(actions.length, 6);
      assert.equal(
        actions.filter((call) => call.params.phase === 'start' && call.params.kind === 'eval')
          .length,
        3
      );
      assert.equal(
        actions.filter((call) => call.params.phase === 'end' && call.params.ok === true).length,
        3
      );
      assert.ok(installed.every((call) => typeof call.params.uniqueContextId === 'string'));
      assert.ok(
        backend.calls
          .filter((call) => call.method === 'Target.attachToTarget')
          .every((call) => call.params.flatten === true)
      );
      for (const forbidden of [
        'Page.addScriptToEvaluateOnNewDocument',
        'Runtime.addBinding',
        'Debugger.enable',
        'Debugger.pause',
      ])
        assert.ok(!backend.calls.some((call) => call.method === forbidden), forbidden);
    } finally {
      held.child.kill('SIGKILL');
      await backend.close();
      await rm(home, { recursive: true, force: true });
    }
  });
}

test('eval-attach fake: repeatable URL matching, protected document refusal and stdin shutdown', async () => {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-match-'));
  let navigateOnTree;
  const backend = await evalBackend({
    onCommand({ method, sessionId }) {
      if (method === 'Page.getFrameTree' && sessionId === navigateOnTree && navigateOnTree) {
        navigateOnTree = undefined;
        backend.navigate(tab, 'https://vault.sliccy.ai/SECRET?q=SECRET', 'PROTECTED');
      }
    },
  });
  const tab = { targetId: 'TAB', url: 'https://example.test/allowed/a', loaderId: 'L' };
  backend.targets.push(tab, { targetId: 'MISS', url: 'https://example.test/miss', loaderId: 'M' });
  await writeFile(path.join(home, 'shim.js'), 'send("hello");');
  const held = holder(
    backend.url,
    [
      'eval-attach',
      'shim.js',
      '--match',
      '*://example.test/allowed/*',
      '--match',
      'https://other.test/*',
    ],
    home
  );
  try {
    await held.event('message');
    backend.targets.push({ targetId: 'NEW', url: 'https://other.test/a', loaderId: 'N' });
    await held.event('message', (event) => event.tab === 'NEW');
    assert.ok(!held.events().some((event) => event.tab === 'MISS'));
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
    assert.equal(held.events().at(-1).reason, 'stdin');
    const protectedHolder = holder(backend.url, ['eval-attach', 'shim.js', '--tab', 'TAB'], home);
    try {
      await protectedHolder.event('message');
      navigateOnTree = backend.calls.findLast(installs).sessionId;
      const { attachmentId } = await protectedHolder.event('ready');
      assert.deepEqual(await protectedHolder.event('refused'), {
        event: 'refused',
        attachmentId,
        tab: 'TAB',
        frameId: 'TAB',
        reason: 'guard',
      });
      const mark = backend.calls.length;
      await until(() =>
        backend.calls.slice(mark).some((call) => call.method === 'Target.getTargets')
      );
      protectedHolder.child.stdin.end();
      assert.equal((await protectedHolder.ended).code, 0);
      assert.equal(protectedHolder.events().filter((event) => event.event === 'refused').length, 1);
      assert.ok(
        !backend.calls.some((call) => call.params?.uniqueContextId === 'default:TAB:PROTECTED')
      );
    } finally {
      protectedHolder.child.kill('SIGKILL');
    }
  } finally {
    held.child.kill('SIGKILL');
    await backend.close();
    await rm(home, { recursive: true, force: true });
  }
});

for (const first of ['loader', 'blocked']) {
  test(`eval-attach fake: ${first} first reports one root guard refusal per loader`, async (t) => {
    const extension = {
      ...childDocument('EXT'),
      url: 'chrome-extension://extensionid/frame',
      securityOrigin: 'chrome-extension://extensionid',
    };
    const hidden = {
      ...childDocument('HIDDEN'),
      parentId: 'EXT',
      url: 'https://vault.sliccy.ai/frame',
      securityOrigin: 'https://vault.sliccy.ai',
    };
    const tab = {
      targetId: 'TAB',
      loaderId: 'ONE',
      url: 'https://example.test/top',
      childFrames: [{ frame: extension, childFrames: [{ frame: hidden }] }],
    };
    let blocked = first === 'blocked';
    const reads = new Set();
    const { backend, held } = await recoveryHolder(
      t,
      tab,
      {
        refuseWhen({ method, sessionId }, calls) {
          if (
            method !== 'Page.getFrameTree' ||
            calls.at(-1).target !== 'TAB' ||
            !calls.some((c) => c.sessionId === sessionId && c.method === 'Network.enable') ||
            calls.some((c) => c.sessionId === sessionId && c.method === 'Fetch.enable')
          )
            return false;
          reads.add(blocked);
          return blocked;
        },
      },
      'main',
      ['--host', 'example.test', '--frames', 'same-origin']
    );
    const checkpoint = async (id) => {
      backend.targets.push({ targetId: id, loaderId: id, url: 'https://example.test/checkpoint' });
      await held.event('message', (e) => e.tab === id);
    };
    const { attachmentId } = await held.event('ready');
    const guard = { event: 'refused', attachmentId, tab: 'TAB', frameId: 'TAB', reason: 'guard' };
    const refusals = () => held.events().filter((e) => e.event === 'refused');
    assert.deepEqual(await held.event('refused'), guard);
    blocked = !blocked;
    await checkpoint('Z1');
    assert.deepEqual(reads, new Set([false, true]));
    assert.deepEqual(refusals(), [guard]);
    blocked = false;
    backend.navigate(tab, 'https://example.test/next', 'TWO');
    await checkpoint('Z2');
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
    assert.deepEqual(refusals(), [guard, guard]);
  });
}

test('eval-attach fake: a late context marker cannot suppress a later tab guard refusal', async (t) => {
  const tab = { targetId: 'TAB', url: 'https://example.test/', loaderId: 'L' };
  let refuseTree = false;
  let refusedReads = 0;
  const { held } = await recoveryHolder(
    t,
    tab,
    {
      intercept: (message, send) =>
        message.method === 'Runtime.enable' && contextReply(message, send, true, 'blocked'),
      refuseWhen(message) {
        if (!refuseTree || message.method !== 'Page.getFrameTree') return false;
        refusedReads++;
        return true;
      },
    },
    'main',
    ['--tab', 'TAB', '--early']
  );
  await held.event('refused', (event) => event.reason === 'late');
  refuseTree = true;
  await until(() => refusedReads >= 3);
  held.child.stdin.end();
  assert.equal((await held.ended).code, 0);
  assert.deepEqual(
    held
      .events()
      .filter((event) => event.event === 'refused')
      .map((event) => event.reason),
    ['late', 'guard']
  );
});

test('eval-attach precheck rejects protected scopes and child frames', async () => {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-precheck-'));
  try {
    for (const flags of [
      ['--host', '*.sliccy.ai'],
      ['--match', 'https://seven.sliccy.ai/*'],
      ['--tab', 'T', '--frame', 'F'],
      ['--tab', 'T', '--host', 'example.test'],
      ['--tab', 'T', '--world', 'unknown'],
    ]) {
      const result = await command(
        'http://127.0.0.1:1',
        ['eval-attach', 'shim.js', ...flags],
        home
      );
      assert.equal(result.code, 1);
      assert.ok(!result.stderr.includes('Connection refused'), result.stderr);
    }
  } finally {
    await rm(home, { recursive: true, force: true });
  }
});

test('eval-attach fake: child targets and thrown bodies are nonfatal refusals, one lease per session', async () => {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-refuse-'));
  const backend = await evalBackend();
  backend.targets.push(
    { targetId: 'TAB', url: 'https://example.test/', loaderId: 'L' },
    {
      targetId: 'CHILD',
      type: 'iframe',
      parentFrameId: 'TAB',
      url: 'https://example.test/child',
      loaderId: 'C',
    }
  );
  await writeFile(path.join(home, 'shim.js'), 'throw new Error("SECRET");');
  let held;
  try {
    held = holder(backend.url, ['eval-attach', 'shim.js', '--tab', 'CHILD'], home);
    const childRefusal = await held.event('refused');
    assert.equal(childRefusal.reason, 'guard');
    assert.ok(
      !backend.calls.some((call) => call.target === 'CHILD' && call.method === 'Runtime.evaluate')
    );
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
    held = holder(backend.url, ['eval-attach', 'shim.js', '--tab', 'TAB'], home);
    await held.event('refused', (event) => event.reason === 'installation');
    const competing = await command(backend.url, ['eval-attach', 'shim.js', '--tab', 'TAB'], home);
    assert.equal(competing.code, 1);
    assert.match(competing.stderr, /already held/);
    assert.ok(!JSON.stringify(held.events()).includes('SECRET'));
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
    assert.equal(held.events().filter((event) => event.event === 'refused').length, 1);
  } finally {
    held?.child.kill('SIGKILL');
    await backend.close();
    await rm(home, { recursive: true, force: true });
  }
});

test('eval-attach fake isolated: navigation during world creation fails closed and later documents recover', async () => {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-race-'));
  const tab = { targetId: 'TAB', url: 'https://example.test/allowed/a', loaderId: 'L' };
  let race = true;
  let backend;
  backend = await evalBackend({
    onCommand(message) {
      if (race && message.method === 'Page.createIsolatedWorld') {
        race = false;
        backend.navigate(tab, 'https://other.test/miss', 'RACE');
      }
    },
  });
  backend.targets.push(tab);
  await writeFile(path.join(home, 'shim.js'), 'send(location.href);');
  const held = holder(
    backend.url,
    ['eval-attach', 'shim.js', '--match', 'https://example.test/allowed/*', '--world', 'isolated'],
    home
  );
  try {
    await held.event('refused');
    assert.ok(
      !backend.calls.some((call) =>
        call.params?.expression?.startsWith('(() => { const queue = [];')
      )
    );
    backend.navigate(tab, 'https://example.test/allowed/recovered', 'RECOVERED');
    await held.event('message', (event) => event.loaderId === 'RECOVERED');
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
    assert.ok(!held.events().some((event) => event.loaderId === 'RACE'));
  } finally {
    held.child.kill('SIGKILL');
    await backend.close();
    await rm(home, { recursive: true, force: true });
  }
});

test('eval-attach fake main: same-document URL races cannot execute the body outside a match', async () => {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-history-'));
  const tab = { targetId: 'TAB', url: 'https://example.test/allowed/a', loaderId: 'L' };
  let backend;
  let raced = false;
  backend = await evalBackend({
    intercept(message) {
      if (!raced && message.params?.expression?.startsWith('(() => { const queue = [];')) {
        raced = true;
        tab.url = 'https://example.test/miss';
      }
      return false;
    },
  });
  backend.targets.push(tab);
  await writeFile(path.join(home, 'shim.js'), 'globalThis.didInstall = true; send("forbidden");');
  const held = holder(
    backend.url,
    ['eval-attach', 'shim.js', '--match', 'https://example.test/allowed/*'],
    home
  );
  try {
    await held.event('refused');
    assert.equal(raced, true);
    assert.ok([...backend.worlds.values()].every((world) => world.didInstall === undefined));
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
    assert.ok(
      !held.events().some((event) => event.event === 'document-ready' || event.event === 'message')
    );
  } finally {
    held.child.kill('SIGKILL');
    await backend.close();
    await rm(home, { recursive: true, force: true });
  }
});

const installs = (call) => call.params?.expression?.startsWith('(() => { const queue = [];');
const worldIndex = (calls, frameId) =>
  calls.findLastIndex(
    (call) => call.method === 'Page.createIsolatedWorld' && call.params.frameId === frameId
  );
const admissionReads = 1;
const holderTreeRead = (frameId, nth) => (message, calls) => {
  const start = worldIndex(calls, frameId);
  if (start < 0 || message.method !== 'Page.getFrameTree') return false;
  if (message.sessionId !== calls[start].sessionId) return false;
  const reads = calls
    .slice(start)
    .filter((call) => call.method === 'Page.getFrameTree' && call.sessionId === message.sessionId);
  return reads.length === admissionReads + nth;
};
const trace = (calls, frameId) =>
  calls
    .slice(Math.max(0, worldIndex(calls, frameId)))
    .slice(0, 40)
    .map((call) => `${call.method}@${call.sessionId ?? 'browser'}`)
    .join(' ');
const contextReply = (message, send, isDefault, uniqueId) => {
  send({
    method: 'Runtime.executionContextCreated',
    sessionId: message.sessionId,
    params: {
      context: {
        id: isDefault ? 1 : 999,
        uniqueId,
        origin: 'https://example.test',
        name: '',
        auxData: { frameId: 'TAB', isDefault },
      },
    },
  });
  send({
    id: message.id,
    sessionId: message.sessionId,
    result: isDefault ? {} : { executionContextId: 999 },
  });
  return true;
};
const sites = {
  'default-no-uniqueId': () => ({
    intercept: (message, send) =>
      message.method === 'Runtime.enable' && contextReply(message, send, true),
  }),
  'create-world-failed': () => ({ refuse: ['Page.createIsolatedWorld'] }),
  'context-not-absorbed': () => ({
    intercept(message, send) {
      if (message.method !== 'Page.createIsolatedWorld') return false;
      send({ id: message.id, sessionId: message.sessionId, result: { executionContextId: 999 } });
      return true;
    },
  }),
  'isolated-no-uniqueId': () => ({
    intercept: (message, send) =>
      message.method === 'Page.createIsolatedWorld' && contextReply(message, send, false),
  }),
  'tree-read-failed': () => ({ refuseWhen: holderTreeRead('TAB', 1) }),
  'tree-mismatch': (tab) => ({
    onCommand(message) {
      if (message.method === 'Page.createIsolatedWorld') tab.url = 'https://example.test/moved';
    },
  }),
  'chain-check-failed': () => ({ refuseWhen: holderTreeRead('SAME', 2) }),
};

for (const [site, setup] of Object.entries(sites)) {
  test(`eval-attach fake isolated: unverified-context refusal names ${site}`, async () => {
    const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-site-'));
    const chained = site === 'chain-check-failed';
    const frameId = chained ? 'SAME' : 'TAB';
    const same = {
      id: 'SAME',
      parentId: 'TAB',
      loaderId: 'SAME-L',
      securityOrigin: 'https://example.test',
      url: 'https://example.test/same',
    };
    const tab = {
      targetId: 'TAB',
      url: 'https://example.test/top',
      loaderId: 'L',
      ...(chained ? { childFrames: [{ frame: same }] } : {}),
    };
    const backend = await evalBackend(setup(tab));
    backend.targets.push(tab);
    await writeFile(path.join(home, 'shim.js'), 'send("installed");');
    const held = holder(
      backend.url,
      [
        'eval-attach',
        'shim.js',
        '--tab',
        'TAB',
        '--world',
        'isolated',
        ...(chained ? ['--frames', 'same-origin'] : []),
      ],
      home
    );
    try {
      const refused = await held.event('refused');
      assert.equal(refused.reason, 'unverified-context');
      assert.equal(refused.site, site, trace(backend.calls, frameId));
      assert.equal(refused.frameId, frameId);
      const diagnosed = site === 'create-world-failed' || site === 'tree-read-failed';
      if (diagnosed) {
        assert.equal(refused.cause, 'other');
        assert.equal(refused.frame, 'equal');
      } else {
        assert.equal(refused.cause, undefined);
        assert.equal(refused.frame, undefined);
      }
      assert.deepEqual(Object.keys(refused).sort(), [
        'attachmentId',
        ...(diagnosed ? ['cause'] : []),
        'event',
        ...(diagnosed ? ['frame'] : []),
        'frameId',
        ...(chained ? ['origin', 'parentFrameId'] : []),
        'reason',
        'site',
        'tab',
      ]);
      assert.ok(held.output().stdout.includes(`"reason":"unverified-context","site":"${site}"`));
      await new Promise((resolve) => setTimeout(resolve, 600));
      held.child.stdin.end();
      assert.equal((await held.ended).code, 0);
      assert.equal(held.events().filter((event) => event.event === 'refused').length, 1);
      assert.ok(
        !held
          .events()
          .some(
            (event) =>
              ['document-ready', 'message'].includes(event.event) && event.frameId === frameId
          )
      );
      assert.ok(
        !backend.calls.some(
          (call) => installs(call) && (!chained || call.params.uniqueContextId?.includes(':SAME:'))
        )
      );
    } finally {
      held.child.kill('SIGKILL');
      await backend.close();
      await rm(home, { recursive: true, force: true });
    }
  });
}

test('eval-attach fake isolated: a refusal with another reason names no site', async () => {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-site-'));
  const backend = await evalBackend();
  backend.targets.push({ targetId: 'TAB', url: 'https://example.test/top', loaderId: 'L' });
  await writeFile(path.join(home, 'shim.js'), 'throw new Error("body");');
  const held = holder(
    backend.url,
    ['eval-attach', 'shim.js', '--tab', 'TAB', '--world', 'isolated'],
    home
  );
  try {
    const refused = await held.event('refused');
    assert.equal(refused.reason, 'installation');
    assert.equal(refused.cause, undefined);
    assert.equal(refused.frame, undefined);
    assert.deepEqual(Object.keys(refused).sort(), [
      'attachmentId',
      'event',
      'frameId',
      'reason',
      'tab',
    ]);
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
  } finally {
    held.child.kill('SIGKILL');
    await backend.close();
    await rm(home, { recursive: true, force: true });
  }
});

const diagnosedKeys = [
  'attachmentId',
  'cause',
  'event',
  'frame',
  'frameId',
  'reason',
  'site',
  'tab',
];

const causeRows = {
  'guard-refused': {
    site: 'create-world-failed',
    setup: () => ({
      refuse: ['Page.createIsolatedWorld'],
      refusalMessage: 'slicc: refused: that execution context belongs to a browser extension',
    }),
  },
  'nested-read-timeout': {
    site: 'create-world-failed',
    setup: () => ({
      refuse: ['Page.createIsolatedWorld'],
      refusalMessage: 'Page.createIsolatedWorld timed out',
    }),
  },
  transport: {
    site: 'create-world-failed',
    setup: () => ({
      intercept(message, send, close) {
        if (message.method !== 'Page.createIsolatedWorld') return false;
        close(1006, 'gone');
        return true;
      },
    }),
  },
  other: {
    site: 'create-world-failed',
    setup: () => ({ refuse: ['Page.createIsolatedWorld'] }),
  },
};

for (const [cause, { site, setup }] of Object.entries(causeRows)) {
  test(`eval-attach fake isolated: create-world-failed cause is ${cause}`, async () => {
    const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-cause-'));
    const backend = await evalBackend(setup());
    backend.targets.push({ targetId: 'TAB', url: 'https://example.test/top', loaderId: 'L' });
    await writeFile(path.join(home, 'shim.js'), 'send("installed");');
    const held = holder(
      backend.url,
      ['eval-attach', 'shim.js', '--tab', 'TAB', '--world', 'isolated'],
      home
    );
    try {
      const refused = await held.event('refused');
      assert.equal(refused.reason, 'unverified-context');
      assert.equal(refused.site, site);
      assert.equal(refused.cause, cause, trace(backend.calls, 'TAB'));
      assert.equal(refused.frame, 'equal');
      assert.deepEqual(Object.keys(refused).sort(), diagnosedKeys);
      assert.ok(
        !backend.calls.some((call) => installs(call)),
        'refused create-world must not install'
      );
    } finally {
      held.child.kill('SIGKILL');
      await backend.close();
      await rm(home, { recursive: true, force: true });
    }
  });
}

test('eval-attach fake isolated: tree-read-failed carries cause and frame', async () => {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-tree-cause-'));
  const backend = await evalBackend({
    refuseWhen: holderTreeRead('TAB', 1),
    refusalMessage:
      'slicc: refused: the page changed while slicc was checking it; try again once it settles',
  });
  backend.targets.push({ targetId: 'TAB', url: 'https://example.test/top', loaderId: 'L' });
  await writeFile(path.join(home, 'shim.js'), 'send("installed");');
  const held = holder(
    backend.url,
    ['eval-attach', 'shim.js', '--tab', 'TAB', '--world', 'isolated'],
    home
  );
  try {
    const refused = await held.event('refused');
    assert.equal(refused.reason, 'unverified-context');
    assert.equal(refused.site, 'tree-read-failed');
    assert.equal(refused.cause, 'guard-refused');
    assert.equal(refused.frame, 'equal');
    assert.deepEqual(Object.keys(refused).sort(), diagnosedKeys);
  } finally {
    held.child.kill('SIGKILL');
    await backend.close();
    await rm(home, { recursive: true, force: true });
  }
});

const frameRows = {
  equal: {
    onWorld(message, send) {
      send({
        id: message.id,
        sessionId: message.sessionId,
        error: { code: -32000, message: 'Page.createIsolatedWorld refused' },
      });
    },
  },
  changed: {
    onWorld(message, send) {
      send({
        method: 'Page.frameNavigated',
        sessionId: message.sessionId,
        params: {
          frame: {
            id: 'TAB',
            loaderId: 'MOVED',
            url: 'https://example.test/moved',
            securityOrigin: 'https://example.test',
          },
        },
      });
      send({
        id: message.id,
        sessionId: message.sessionId,
        error: { code: -32000, message: 'Page.createIsolatedWorld refused' },
      });
    },
  },
  sibling: {
    onWorld(message, send) {
      send({
        method: 'Page.frameAttached',
        sessionId: message.sessionId,
        params: { frameId: 'CHILD', parentFrameId: 'TAB' },
      });
      send({
        id: message.id,
        sessionId: message.sessionId,
        error: { code: -32000, message: 'Page.createIsolatedWorld refused' },
      });
    },
  },
  absent: {
    onWorld(message, send) {
      send({
        method: 'Target.targetDestroyed',
        params: { targetId: 'TAB' },
      });
      send({
        id: message.id,
        sessionId: message.sessionId,
        error: { code: -32000, message: 'Page.createIsolatedWorld refused' },
      });
    },
  },
};

for (const [relation, { onWorld }] of Object.entries(frameRows)) {
  test(`eval-attach fake isolated: create-world-failed frame is ${relation}`, async () => {
    const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-frame-'));
    const backend = await evalBackend({
      intercept(message, send) {
        if (message.method !== 'Page.createIsolatedWorld') return false;
        onWorld(message, send);
        return true;
      },
    });
    backend.targets.push({ targetId: 'TAB', url: 'https://example.test/top', loaderId: 'L' });
    await writeFile(path.join(home, 'shim.js'), 'send("installed");');
    const held = holder(
      backend.url,
      ['eval-attach', 'shim.js', '--tab', 'TAB', '--world', 'isolated'],
      home
    );
    try {
      const refused = await held.event('refused');
      assert.equal(refused.reason, 'unverified-context');
      assert.equal(refused.site, 'create-world-failed');
      if (relation !== 'absent') assert.equal(refused.cause, 'other');
      else assert.ok(typeof refused.cause === 'string' && refused.cause.length > 0);
      assert.equal(refused.frame, relation, trace(backend.calls, 'TAB'));
      assert.deepEqual(Object.keys(refused).sort(), diagnosedKeys);
    } finally {
      held.child.kill('SIGKILL');
      await backend.close();
      await rm(home, { recursive: true, force: true });
    }
  });
}

test('eval-attach fake isolated: refused create-world CDP sequence stays counting-identical', async () => {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-count-'));
  const backend = await evalBackend({ refuse: ['Page.createIsolatedWorld'] });
  backend.targets.push({ targetId: 'TAB', url: 'https://example.test/top', loaderId: 'L' });
  await writeFile(path.join(home, 'shim.js'), 'send("installed");');
  const held = holder(
    backend.url,
    ['eval-attach', 'shim.js', '--tab', 'TAB', '--world', 'isolated'],
    home
  );
  try {
    await held.event('refused');
    const start = worldIndex(backend.calls, 'TAB');
    assert.ok(start >= 0);
    assert.equal(backend.calls[start].method, 'Page.createIsolatedWorld');
    const untilTick = backend.calls
      .slice(start + 1)
      .findIndex((call) => call.method === 'Page.getFrameTree');
    const pass =
      untilTick < 0
        ? backend.calls.slice(start + 1)
        : backend.calls.slice(start + 1, start + 1 + untilTick);
    assert.deepEqual(
      pass.map((call) => call.method),
      [],
      'refused create-world pass must not add CDP calls before the next tick tree read'
    );
    assert.ok(!backend.calls.some((call) => installs(call)));
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
  } finally {
    held.child.kill('SIGKILL');
    await backend.close();
    await rm(home, { recursive: true, force: true });
  }
});

const worldCalls = (calls) => calls.filter((call) => call.method === 'Page.createIsolatedWorld');
const moveFrames = (message, send, parentFrameId = 'TAB') => {
  for (const [method, params] of [
    ['Page.frameAttached', { frameId: 'KID', parentFrameId }],
    ['Page.frameDetached', { frameId: 'KID', reason: 'remove' }],
  ])
    send({ method, params, sessionId: message.sessionId });
  return false;
};
const retryRows = {
  'a refusal while a child frame moves is retried and installs once': {
    options: () => ({
      intercept: (message, send, _close, calls) =>
        message.method === 'Page.createIsolatedWorld' &&
        worldCalls(calls).length === 1 &&
        moveFrames(message, send),
    }),
    worlds: 2,
    installed: ['world:TAB:L'],
  },
  'a refusal that persists while the frame moves stops after three attempts': {
    options: () => ({
      intercept: (message, send) =>
        message.method === 'Page.createIsolatedWorld' && moveFrames(message, send),
    }),
    worlds: 3,
    cause: 'guard-refused',
    frame: 'sibling',
    installed: [],
  },
  'a backend error while the frame moves is final on the first attempt': {
    options: () => ({
      intercept(message, send) {
        if (message.method !== 'Page.createIsolatedWorld') return false;
        moveFrames(message, send);
        send({
          id: message.id,
          sessionId: message.sessionId,
          error: { code: -32000, message: 'Cannot create world' },
        });
        return true;
      },
    }),
    worlds: 1,
    cause: 'other',
    frame: 'sibling',
    installed: [],
  },
  'a retry stops when the document context ends while the frame moves': {
    options: () => ({
      intercept(message, send, _close, calls) {
        if (message.method !== 'Page.createIsolatedWorld') return false;
        moveFrames(message, send);
        if (worldCalls(calls).length === 2)
          send({
            method: 'Runtime.executionContextDestroyed',
            params: { executionContextId: 1 },
            sessionId: message.sessionId,
          });
        return false;
      },
    }),
    worlds: 2,
    cause: 'guard-refused',
    frame: 'changed',
    installed: [],
  },
  'a refusal on a stable frame is final on the first attempt': {
    options: () => ({ refuseWhen: holderTreeRead('TAB', 0) }),
    worlds: 1,
    cause: 'guard-refused',
    frame: 'equal',
    installed: [],
  },
  'a navigation while a retry is pending gives the next document a fresh budget': {
    options: (tab, navigate) => {
      let navigated = false;
      return {
        intercept(message, send, _close, calls) {
          if (message.method === 'Page.createIsolatedWorld' && worldCalls(calls).length === 1)
            return moveFrames(message, send);
          if (
            !navigated &&
            worldCalls(calls).length === 1 &&
            holderTreeRead('TAB', 1)(message, calls)
          ) {
            navigated = true;
            navigate(tab, 'https://example.test/next', 'NEXT');
          }
          return false;
        },
      };
    },
    worlds: 2,
    installed: ['world:TAB:NEXT'],
  },
};
const runtimes = {
  async native(backend, args) {
    const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-retry-'));
    await writeFile(path.join(home, 'shim.js'), 'send("installed");');
    const held = holder(backend.url, ['eval-attach', 'shim.js', ...args], home);
    return {
      events: async () => held.events(),
      async stop() {
        held.child.stdin.end();
        assert.equal((await held.ended).code, 0);
      },
      async close() {
        held.child.kill('SIGKILL');
        await rm(home, { recursive: true, force: true });
      },
    };
  },
  async wasi(backend, args) {
    const { kernelRunner } = await import('./runners.mjs');
    const runner = await kernelRunner(
      path.resolve(process.env.SLICC_EVAL_WASM || 'target/wasm32-wasip1/debug/playwright-cli.wasm'),
      path.resolve('target/wasm32-wasip1/debug/curlwright.wasm'),
      backend.url
    );
    try {
      await runner.install('@ai-ecoverse/wasm-bash');
      await runner.install('@ai-ecoverse/wasm-coreutils');
      const cwd = await runner.fresh();
      await runner.write(cwd, 'shim.js', 'send("installed");');
      const started = await runner.run(
        [
          'bash',
          '-c',
          `(while sleep 1; do echo || break; done) | playwright-cli -s retry eval-attach shim.js ${args.join(' ')} > eval.log 2> eval.err &`,
        ],
        cwd
      );
      assert.equal(started.code, 0, started.stderr);
      const events = async () => {
        const data = await runner.read(cwd, 'eval.log').catch(() => new Uint8Array());
        return new TextDecoder()
          .decode(data)
          .split('\n')
          .filter((line) => line.startsWith('{'))
          .map(JSON.parse);
      };
      return {
        events,
        async stop() {
          const ready = (await events()).find((event) => event.event === 'ready');
          const detached = await runner.playwright(
            ['-s', 'retry', 'eval-detach', ready.attachmentId],
            cwd
          );
          assert.equal(detached.code, 0, detached.stderr);
          await until(async () => (await events()).some((event) => event.event === 'stopped'));
        },
        async close() {
          runner.close();
        },
      };
    } catch (error) {
      runner.close();
      throw error;
    }
  },
};
const until = async (check, ms = 30000) => {
  const end = Date.now() + ms;
  for (;;) {
    const value = await check();
    if (value) return value;
    if (Date.now() >= end) throw new Error('eval holder timed out');
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
};

async function recoveryHolder(t, tab, options, world, scope = ['--tab', 'TAB']) {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-holder-budget-'));
  t.after(() => rm(home, { recursive: true, force: true }));
  const backend = await evalBackend(options);
  t.after(() => backend.close());
  backend.targets.push(tab);
  await writeFile(path.join(home, 'shim.js'), 'send("installed");');
  const held = holder(backend.url, ['eval-attach', 'shim.js', ...scope, '--world', world], home);
  t.after(() => held.child.kill('SIGKILL'));
  return { backend, held };
}

test('eval-attach recovery: missing defaults stop replaying and a later context still installs', async (t) => {
  const tab = { targetId: 'TAB', url: 'https://example.test/', loaderId: 'L' };
  let wire;
  let missing = true;
  const { backend, held } = await recoveryHolder(
    t,
    tab,
    {
      intercept(message, send) {
        wire = send;
        if (!missing || message.method !== 'Runtime.enable') return false;
        send({ id: message.id, sessionId: message.sessionId, result: {} });
        return true;
      },
    },
    'main'
  );
  const disables = () => backend.calls.filter((c) => c.method === 'Runtime.disable');
  const fourth = await until(() => disables()[3]);
  await until(
    () =>
      backend.calls
        .slice(backend.calls.indexOf(fourth))
        .filter((c) => c.method === 'Page.getFrameTree' && c.sessionId === fourth.sessionId)
        .length >= 6
  );
  await held.event('refused', (e) => e.reason === 'replay-exhausted');
  assert.equal(disables().length, 4);
  missing = false;
  wire({
    sessionId: fourth.sessionId,
    method: 'Runtime.executionContextCreated',
    params: {
      context: {
        id: 1,
        uniqueId: 'default:TAB:L',
        origin: 'https://example.test',
        name: '',
        auxData: { frameId: 'TAB', isDefault: true },
      },
    },
  });
  await held.event('document-ready', (e) => e.loaderId === 'L');
  held.child.stdin.end();
  assert.equal((await held.ended).code, 0);
  assert.deepEqual(
    backend.calls.filter(installs).map((c) => c.params.uniqueContextId),
    ['default:TAB:L']
  );
  assert.equal(held.events().filter((e) => e.reason === 'replay-exhausted').length, 1);
});

for (const faults of [
  ['create-world-failed'],
  ['context-not-absorbed'],
  ['tree-read-failed'],
  ['pre-dispatch'],
  ['create-world-failed', 'context-not-absorbed', 'tree-read-failed', 'pre-dispatch'],
  ...['create-world-failed', 'context-not-absorbed', 'tree-read-failed', 'pre-dispatch'].map(
    (site) => Array(4).fill(site)
  ),
  ['dispatched'],
]) {
  test(`eval-attach recovery: ${faults.join(' then ')}`, async (t) => {
    const tab = { targetId: 'TAB', url: 'https://example.test/top', loaderId: 'L' };
    let calls;
    let attempts = 0;
    let laterAttempts = 0;
    let guard;
    let admitting = false;
    const { backend, held } = await recoveryHolder(
      t,
      tab,
      {
        intercept(message, send) {
          const world = message.method === 'Page.createIsolatedWorld';
          if (tab.loaderId === 'LATER' && world && ++laterAttempts === 1)
            return moveFrames({ sessionId: guard }, send);
          if (tab.loaderId !== 'NEXT') return false;
          if (world) attempts++;
          if (message.method === 'Slicc.action') admitting = message.params.phase === 'start';
          const fault = faults[attempts - 1];
          const reply = (result) => send({ id: message.id, sessionId: message.sessionId, result });
          if (world && fault === 'context-not-absorbed') reply({ executionContextId: 999 });
          else if (admitting && fault === 'pre-dispatch' && message.method === 'Target.getTargets')
            reply({ targetInfos: [] });
          else if (
            (world && fault === 'create-world-failed') ||
            (fault === 'tree-read-failed' && holderTreeRead('TAB', 1)(message, calls))
          )
            return moveFrames({ sessionId: guard }, send);
          else if (fault === 'dispatched' && installs(message)) {
            send({
              id: message.id,
              sessionId: message.sessionId,
              error: { code: -32000, message: 'slicc: refused: fixture' },
            });
          } else return false;
          return true;
        },
      },
      'isolated'
    );
    calls = backend.calls;
    await held.event('document-ready', (e) => e.loaderId === 'L');
    const client = worldCalls(calls)[0].sessionId;
    guard = calls.find(
      (c) => c.method === 'Page.enable' && c.target === 'TAB' && c.sessionId !== client
    )?.sessionId;
    assert.ok(guard);
    const start = calls.length;
    backend.navigate(tab, 'https://example.test/next', 'NEXT');
    const terminal = faults.length === 4 || faults.includes('dispatched');
    if (terminal) {
      const last = faults.at(-1);
      await held.event('refused', (e) =>
        ['pre-dispatch', 'dispatched'].includes(last)
          ? e.reason === 'installation'
          : e.reason === 'unverified-context' && e.site === last
      );
      const count = calls.length;
      await until(
        () => calls.slice(count).filter((c) => c.method === 'Page.getFrameTree').length >= 6
      );
    } else await held.event('document-ready', (e) => e.loaderId === 'NEXT');
    assert.equal(attempts, terminal ? faults.length : faults.length + 1);
    assert.deepEqual(
      calls
        .slice(start)
        .filter(installs)
        .map((c) => c.params.uniqueContextId),
      terminal && !faults.includes('dispatched') ? [] : ['world:TAB:NEXT']
    );
    assert.equal(
      held.events().filter((e) => e.event === 'document-ready' && e.loaderId === 'NEXT').length,
      terminal ? 0 : 1
    );
    if (faults.length === 4) {
      backend.navigate(tab, 'https://example.test/later', 'LATER');
      await held.event('document-ready', (e) => e.loaderId === 'LATER');
      assert.equal(laterAttempts, 2);
    }
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
  });
}

for (const [runtime, start] of Object.entries(runtimes)) {
  for (const [name, row] of Object.entries(retryRows)) {
    test(`eval-attach fake isolated ${runtime}: ${name}`, async () => {
      const tab = { targetId: 'TAB', url: 'https://example.test/top', loaderId: 'L' };
      let backend;
      const options = row.options(tab, (...args) => backend.navigate(...args));
      const intercept = options.intercept;
      backend = await evalBackend({
        ...options,
        ...(intercept
          ? { intercept: (message, send, close) => intercept(message, send, close, backend.calls) }
          : {}),
      });
      backend.targets.push(tab);
      let held;
      try {
        held = await start(backend, ['--tab', 'TAB', '--world', 'isolated']);
        const refusals = async () =>
          (await held.events()).filter((event) => event.event === 'refused');
        if (row.installed.length) {
          await until(async () => (await held.events()).some((event) => event.event === 'message'));
        } else {
          const refused = await until(async () => (await refusals())[0]);
          assert.equal(refused.reason, 'unverified-context');
          assert.equal(refused.site, 'create-world-failed', trace(backend.calls, 'TAB'));
          assert.equal(refused.cause, row.cause, trace(backend.calls, 'TAB'));
          assert.equal(refused.frame, row.frame, trace(backend.calls, 'TAB'));
          assert.deepEqual(Object.keys(refused).sort(), diagnosedKeys);
        }
        await new Promise((resolve) => setTimeout(resolve, 800));
        await held.stop();
        assert.equal(worldCalls(backend.calls).length, row.worlds, trace(backend.calls, 'TAB'));
        assert.deepEqual(
          backend.calls.filter(installs).map((call) => call.params.uniqueContextId),
          row.installed
        );
        assert.equal((await refusals()).length, row.installed.length ? 0 : 1);
        const ready = (await held.events()).filter((event) => event.event === 'document-ready');
        assert.deepEqual(
          ready.map((event) => event.loaderId),
          row.installed.map((unique) => unique.split(':').at(-1))
        );
      } finally {
        await held?.close();
        await backend.close();
      }
    });
  }
}

for (const world of ['main', 'isolated']) {
  test(`eval-attach fake ${world}: the holder reinstalls after a blocked top-level protected navigation`, async (t) => {
    const tab = { targetId: 'TAB', url: 'http://example.test/', loaderId: 'INITIAL' };
    const failed = 'https://seven.sliccy.ai/private';
    let wire;
    const { backend, held } = await recoveryHolder(
      t,
      tab,
      {
        intercept(_message, send) {
          wire = send;
          return false;
        },
      },
      world,
      ['--match', '*://*/*']
    );
    await held.event('message', (e) => e.loaderId === 'INITIAL');
    const client = backend.calls.find(installs).sessionId;
    const guard = backend.calls.find(
      (c) => c.method === 'Fetch.enable' && c.target === 'TAB'
    ).sessionId;
    const sessions = [client, guard];
    const broadcast = (method, params) => {
      for (const sessionId of sessions) wire({ method, params, sessionId });
    };
    const announce = () =>
      wire({
        method: 'Target.targetInfoChanged',
        params: {
          targetInfo: { type: 'page', targetId: tab.targetId, url: tab.url, attached: true },
        },
      });
    const start = (url, loaderId) =>
      broadcast('Page.frameStartedNavigating', {
        frameId: 'TAB',
        url,
        loaderId,
        navigationType: 'differentDocument',
      });
    start(failed, 'BLOCKED');
    const request = { url: failed, method: 'GET', headers: {} };
    broadcast('Network.requestWillBeSent', {
      frameId: 'TAB',
      loaderId: 'BLOCKED',
      requestId: 'BLOCKED',
      type: 'Document',
      documentURL: failed,
      request,
      initiator: { type: 'other' },
      timestamp: 1,
      wallTime: 1,
    });
    wire({
      method: 'Fetch.requestPaused',
      sessionId: guard,
      params: {
        requestId: 'PAUSE',
        networkId: 'BLOCKED',
        resourceType: 'Document',
        frameId: 'TAB',
        request,
      },
    });
    const decision = await until(() =>
      backend.calls.find((c) => c.sessionId === guard && c.params?.requestId === 'PAUSE')
    );
    assert.equal(decision.method, 'Fetch.failRequest');
    assert.equal(decision.params.errorReason, 'BlockedByClient');
    broadcast('Network.loadingFailed', {
      requestId: 'BLOCKED',
      type: 'Document',
      timestamp: 1,
      errorText: 'net::ERR_BLOCKED_BY_CLIENT',
    });
    const sealed = backend.calls.length;
    backend.navigate(tab, 'chrome-error://chromewebdata/', 'SEALED', { unreachableUrl: failed });
    announce();
    const { attachmentId } = await held.event('ready');
    assert.deepEqual(await held.event('refused', (e) => e.reason === 'guard'), {
      event: 'refused',
      attachmentId,
      tab: 'TAB',
      frameId: 'TAB',
      reason: 'guard',
    });
    await until(() =>
      backend.calls
        .slice(sealed)
        .some((c) => c.method === 'Page.getFrameTree' && c.sessionId === client)
    );
    assert.equal(worldCalls(backend.calls.slice(sealed)).length, 0);
    for (const loader of ['x', 'y', 'z']) {
      const url = `http://example.test/?${loader}`;
      start(url, loader);
      backend.navigate(tab, url, loader, { sessions });
      announce();
      const ready = await held.event('document-ready', (e) => e.loaderId === loader);
      assert.equal(ready.url, tab.url);
      assert.equal(
        (await held.event('message', (e) => e.loaderId === loader)).payload,
        'installed'
      );
    }
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
    assert.deepEqual(
      backend.calls.filter(installs).map((c) => c.params.uniqueContextId),
      ['INITIAL', 'x', 'y', 'z'].map(
        (loader) => `${world === 'main' ? 'default' : 'world'}:TAB:${loader}`
      )
    );
    assert.ok(!backend.calls.some((c) => c.params?.uniqueContextId?.endsWith(':SEALED')));
    assert.ok(!held.events().some((e) => e.loaderId === 'SEALED' || e.reason === 'installation'));
  });
}

const documentRows = {
  'first document of a new tab': { frameId: 'TAB', target: 'TAB', loader: 'L', before: 0 },
  'same-process child frame': { frameId: 'SAME', target: 'TAB', loader: 'SAME-L', before: 1 },
  'out-of-process child frame': { frameId: 'CHILD', target: 'CHILD', loader: 'CHILD-L', before: 1 },
};
const childDocument = (id) => ({
  id,
  parentId: 'TAB',
  loaderId: `${id}-L`,
  securityOrigin: 'https://example.test',
  url: `https://example.test/${id.toLowerCase()}`,
});
const documentTargets = (frameId) => {
  const tab = { targetId: 'TAB', url: 'https://example.test/top', loaderId: 'L' };
  if (frameId === 'SAME') tab.childFrames = [{ frame: childDocument('SAME') }];
  if (frameId !== 'CHILD') return [tab];
  const frame = childDocument('CHILD');
  const child = { targetId: 'CHILD', type: 'iframe', parentFrameId: 'TAB', url: frame.url };
  return [tab, { ...child, loaderId: frame.loaderId, frame }];
};
const ownInstalls = (calls, row) =>
  calls
    .filter((c) => installs(c) && c.params.uniqueContextId?.includes(`:${row.frameId}:`))
    .map((c) => c.params.uniqueContextId);
const attemptOf = (calls, row, world) =>
  world === 'isolated'
    ? worldCalls(calls).filter((c) => c.params.frameId === row.frameId).length
    : calls.filter((c) => c.method === 'Slicc.action' && c.params.phase === 'start').length -
      row.before;
const sealedFrame = (frame, state) =>
  state === 'protected'
    ? {
        ...frame,
        loaderId: 'VAULT',
        url: 'https://vault.sliccy.ai/vault',
        securityOrigin: 'https://vault.sliccy.ai',
      }
    : {
        ...frame,
        loaderId: 'SEALED',
        url: 'chrome-error://chromewebdata/',
        securityOrigin: '://',
        unreachableUrl: 'https://vault.sliccy.ai/vault',
      };
const reseat = (row, targets, state, calls, send) => {
  const [tab, child] = targets;
  const owner = row.frameId === 'CHILD' ? child : tab;
  const top = { id: 'TAB', loaderId: 'L', url: tab.url, securityOrigin: 'https://example.test' };
  const current = row.frameId === 'SAME' ? tab.childFrames[0].frame : (owner.frame ?? top);
  const frame = sealedFrame(current, state);
  if (row.frameId === 'SAME') tab.childFrames[0].frame = frame;
  else {
    owner.frame = frame;
    owner.url = 'https://vault.sliccy.ai/vault';
    owner.loaderId = frame.loaderId;
  }
  const sessions = new Set(
    calls.filter((c) => c.target === row.target && c.sessionId).map((c) => c.sessionId)
  );
  for (const sessionId of sessions)
    send({ method: 'Page.frameNavigated', params: { frame }, sessionId });
  if (row.frameId === 'CHILD')
    send({
      method: 'Target.targetInfoChanged',
      params: {
        targetInfo: { type: 'iframe', targetId: 'CHILD', parentFrameId: 'TAB', url: owner.url },
      },
    });
};
function documentFault(row, world, plan, onFault) {
  let admitting = false;
  return (message, send, calls) => {
    if (message.method === 'Slicc.action') {
      admitting = message.params.phase === 'start';
      return false;
    }
    const attempt = attemptOf(calls, row, world);
    const fault = attempt >= 1 ? plan[Math.min(attempt, plan.length) - 1] : undefined;
    const own =
      message.method === 'Page.createIsolatedWorld' && message.params.frameId === row.frameId;
    if (fault === 'world' && own) {
      onFault?.(send, calls);
      return moveFrames(message, send, row.target);
    }
    if (fault === 'tree read' && holderTreeRead(row.frameId, 1)(message, calls)) {
      onFault?.(send, calls);
      const guard = calls.find(
        (c) =>
          c.method === 'Page.enable' && c.target === row.target && c.sessionId !== message.sessionId
      )?.sessionId;
      return moveFrames({ sessionId: guard }, send, row.target);
    }
    if (fault === 'admission' && admitting && message.method === 'Target.getTargets') {
      onFault?.(send, calls);
      send({ id: message.id, sessionId: message.sessionId, result: { targetInfos: [] } });
      return true;
    }
    if (fault === 'dispatch' && ownInstalls([message], row).length) {
      send({
        id: message.id,
        sessionId: message.sessionId,
        error: { code: -32000, message: 'slicc: refused: fixture' },
      });
      return true;
    }
    return false;
  };
}
async function documentHolder(
  t,
  row,
  world,
  plan,
  state,
  before,
  scope = ['--host', 'example.test']
) {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-document-'));
  t.after(() => rm(home, { recursive: true, force: true }));
  const targets = documentTargets(row.frameId);
  let reseated = false;
  const intercept = documentFault(row, world, plan, (send, calls) => {
    if (!state || reseated) return;
    reseated = true;
    reseat(row, targets, state, calls, send);
  });
  let backend;
  backend = await evalBackend({
    intercept: (message, send) =>
      before?.(message, send, backend.calls) || intercept(message, send, backend.calls),
  });
  t.after(() => backend.close());
  await writeFile(path.join(home, 'shim.js'), 'send("installed");');
  const frames = row.frameId === 'TAB' ? [] : ['--frames', 'same-origin'];
  const held = holder(
    backend.url,
    ['eval-attach', 'shim.js', ...scope, '--world', world, ...frames],
    home
  );
  t.after(() => held.child.kill('SIGKILL'));
  await held.event('ready');
  backend.targets.push(...targets);
  const own = (name) => held.events().filter((e) => e.event === name && e.frameId === row.frameId);
  const settle = async () => {
    const count = backend.calls.length;
    const ticks = ['Page.getFrameTree', 'Target.getTargets'];
    await until(
      () => backend.calls.slice(count).filter((c) => ticks.includes(c.method)).length >= 6
    );
    const stopped = backend.calls.length;
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
    return stopped;
  };
  const report = () => ({
    attempts: attemptOf(backend.calls, row, world),
    installed: ownInstalls(backend.calls, row),
    ready: own('document-ready').length,
    messages: own('message').length,
    refused: own('refused').map((e) => e.site ?? e.reason),
  });
  return { backend, held, settle, report, reseated: () => reseated };
}
const uniqueFor = (row, world) =>
  `${world === 'main' ? 'default' : 'world'}:${row.frameId}:${row.loader}`;
const refusalFor = {
  world: 'create-world-failed',
  'tree read': 'tree-read-failed',
  admission: 'installation',
};
const planRows = (world) =>
  world === 'main'
    ? { admission: ['admission'] }
    : {
        admission: ['admission'],
        'tree read': ['tree read'],
        'world creation, tree read and admission': ['world', 'tree read', 'admission'],
      };

for (const [name, row] of Object.entries(documentRows)) {
  for (const world of ['main', 'isolated']) {
    for (const [faults, plan] of Object.entries(planRows(world))) {
      test(`eval-attach retry ${world}: a refused ${faults} on the ${name} is retried and installs once`, async (t) => {
        const { held, settle, report } = await documentHolder(t, row, world, [...plan, undefined]);
        await held.event('document-ready', (e) => e.frameId === row.frameId);
        await settle();
        assert.deepEqual(report(), {
          attempts: plan.length + 1,
          installed: [uniqueFor(row, world)],
          ready: 1,
          messages: 1,
          refused: [],
        });
      });

      const persistent = [...plan, ...plan, ...plan, ...plan].slice(0, 4);
      test(`eval-attach retry ${world}: a refused ${faults} on the ${name} stops after four attempts`, async (t) => {
        const { held, settle, report } = await documentHolder(t, row, world, persistent);
        const refused = await held.event('refused', (e) => e.frameId === row.frameId);
        const diagnosed = persistent[3] !== 'admission';
        assert.equal(refused.cause, diagnosed ? 'guard-refused' : undefined);
        await settle();
        assert.deepEqual(report(), {
          attempts: 4,
          installed: [],
          ready: 0,
          messages: 0,
          refused: [refusalFor[persistent[3]]],
        });
      });
    }

    test(`eval-attach retry ${world}: a dispatched installation on the ${name} is never re-run`, async (t) => {
      const { held, settle, report } = await documentHolder(t, row, world, ['dispatch', undefined]);
      await held.event('refused', (e) => e.frameId === row.frameId);
      await settle();
      assert.deepEqual(report(), {
        attempts: 1,
        installed: [uniqueFor(row, world)],
        ready: 0,
        messages: 0,
        refused: ['installation'],
      });
    });

    for (const state of ['protected', 'sealed']) {
      const fault = world === 'main' ? 'admission' : 'tree read';
      test(`eval-attach retry ${world}: the ${name} turning ${state} during a refused ${fault} stays refused`, async (t) => {
        const { held, settle, report, reseated } = await documentHolder(
          t,
          row,
          world,
          [fault, undefined],
          state
        );
        await held.event('refused');
        await settle();
        assert.equal(reseated(), true);
        const { installed, ready, messages } = report();
        assert.deepEqual({ installed, ready, messages }, { installed: [], ready: 0, messages: 0 });
      });
    }
  }
}

const clientSession = (calls, target) =>
  calls.find(
    (c) =>
      c.method === 'Runtime.enable' &&
      c.target === target &&
      !calls.some((f) => f.method === 'Fetch.enable' && f.sessionId === c.sessionId)
  )?.sessionId;
const tickListing = (message, calls, target) => {
  if (message.method !== 'Target.getTargets') return false;
  const client = clientSession(calls, target);
  const [before, read] = calls.slice(-3, -1);
  const own = (call) => call?.method === 'Page.getFrameTree' && call.sessionId === client;
  return Boolean(client) && own(read) && !own(before);
};

test('eval-attach retry isolated: a same-process child keeps its four attempts while a root navigation defers the top document', async (t) => {
  const row = documentRows['same-process child frame'];
  let deferred = false;
  const defer = (message, send, calls) => {
    if (deferred || worldCalls(calls).length || !tickListing(message, calls, 'TAB')) return false;
    deferred = true;
    send({
      method: 'Page.navigatedWithinDocument',
      sessionId: clientSession(calls, 'TAB'),
      params: { frameId: 'TAB', url: 'https://example.test/top' },
    });
    return false;
  };
  const { backend, held, settle, report } = await documentHolder(
    t,
    row,
    'isolated',
    ['tree read'],
    undefined,
    defer
  );
  const refused = await held.event('refused', (e) => e.frameId === row.frameId);
  assert.equal(refused.cause, 'guard-refused');
  await settle();
  assert.deepEqual(
    worldCalls(backend.calls).map((c) => c.params.frameId),
    ['SAME', 'TAB', 'SAME', 'SAME', 'SAME']
  );
  assert.deepEqual(report(), {
    attempts: 4,
    installed: [],
    ready: 0,
    messages: 0,
    refused: ['tree-read-failed'],
  });
  assert.deepEqual(
    backend.calls.filter(installs).map((c) => c.params.uniqueContextId),
    ['world:TAB:L']
  );
});

for (const [world, fault] of [
  ['main', 'admission'],
  ['isolated', 'admission'],
  ['isolated', 'tree read'],
]) {
  test(`eval-attach early ${world}: a refused ${fault} in the first paused document is reported once and resumes the page`, async (t) => {
    const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-early-first-'));
    t.after(() => rm(home, { recursive: true, force: true }));
    const tab = { targetId: 'TAB', url: 'https://example.test/top', loaderId: 'L' };
    let backend;
    let admitting = false;
    let navigated = false;
    backend = await evalBackend({
      intercept(message, send) {
        const { calls } = backend;
        if (message.method === 'Slicc.action') admitting = message.params.phase === 'start';
        const armed = calls.some(
          (c) =>
            c.method === 'Debugger.setInstrumentationBreakpoint' &&
            c.sessionId === message.sessionId
        );
        if (!navigated && armed && message.method === 'Network.enable') {
          navigated = true;
          send({ id: message.id, sessionId: message.sessionId, result: {} });
          backend.navigate(tab, 'https://example.test/next', 'NEXT');
          return true;
        }
        const starts = calls.filter(
          (c) => c.method === 'Slicc.action' && c.params.phase === 'start'
        );
        const first = fault === 'admission' ? starts.length === 1 : worldCalls(calls).length === 1;
        if (!first) return false;
        if (fault === 'admission' && admitting && message.method === 'Target.getTargets') {
          send({ id: message.id, sessionId: message.sessionId, result: { targetInfos: [] } });
          return true;
        }
        if (fault === 'tree read' && holderTreeRead('TAB', 1)(message, calls)) {
          const guard = calls.find((c) => c.method === 'Fetch.enable' && c.target === 'TAB');
          return moveFrames({ sessionId: guard?.sessionId }, send);
        }
        return false;
      },
    });
    t.after(() => backend.close());
    backend.targets.push(tab);
    await writeFile(path.join(home, 'shim.js'), 'send("installed");');
    const held = holder(
      backend.url,
      ['eval-attach', 'shim.js', '--tab', 'TAB', '--world', world, '--early'],
      home
    );
    t.after(() => held.child.kill('SIGKILL'));
    const settled = await until(() =>
      held.events().find((e) => e.tab === 'TAB' && ['refused', 'document-ready'].includes(e.event))
    );
    assert.deepEqual(
      [settled.event, settled.site ?? settled.reason],
      ['refused', refusalFor[fault]]
    );
    const { calls } = backend;
    const client = calls.find(
      (c) => c.method === 'Debugger.setInstrumentationBreakpoint'
    ).sessionId;
    await until(() => calls.some((c) => c.method === 'Debugger.resume' && c.sessionId === client));
    const count = calls.length;
    await until(
      () =>
        calls.slice(count).filter((c) => c.method === 'Page.getFrameTree' && c.sessionId === client)
          .length >= 6
    );
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
    assert.ok(calls.some((c) => c.method === 'Debugger.pause' && c.sessionId === client));
    assert.deepEqual(
      {
        starts: calls.filter((c) => c.method === 'Slicc.action' && c.params.phase === 'start')
          .length,
        worlds: worldCalls(calls).length,
        installed: calls.filter(installs).length,
        ready: held.events().filter((e) => e.event === 'document-ready').length,
        refused: held
          .events()
          .filter((e) => e.event === 'refused')
          .map((e) => e.site ?? e.reason),
      },
      {
        starts: fault === 'admission' ? 1 : 0,
        worlds: world === 'isolated' ? 1 : 0,
        installed: 0,
        ready: 0,
        refused: [refusalFor[fault]],
      }
    );
  });
}

for (const [world, shape, reply] of [
  ['main', 'failed', { error: { code: -32000, message: 'listing unavailable' } }],
  ['isolated', 'failed', { error: { code: -32000, message: 'listing unavailable' } }],
  ['main', 'malformed', { result: {} }],
  ['isolated', 'malformed', { result: {} }],
  ['main', 'null-entry', { result: { targetInfos: [null] } }],
  ['isolated', 'null-entry', { result: { targetInfos: [null] } }],
]) {
  test(`eval-attach ${world}: a ${shape} target listing keeps the installed out-of-process child and never runs it again`, async (t) => {
    const row = documentRows['out-of-process child frame'];
    let armed = false;
    let failed = 0;
    const failListing = (message, send, calls) => {
      if (!armed || failed >= 2 || !tickListing(message, calls, 'TAB')) return false;
      failed += 1;
      send({ id: message.id, ...reply });
      return true;
    };
    const { backend, held, settle, report } = await documentHolder(
      t,
      row,
      world,
      [undefined],
      undefined,
      failListing
    );
    await held.event('message', (e) => e.frameId === row.frameId);
    const { calls } = backend;
    const child = calls.find((c) => installs(c) && c.target === 'CHILD').sessionId;
    const attaches = calls.filter(
      (c) => c.method === 'Target.attachToTarget' && c.params.targetId === 'CHILD'
    ).length;
    armed = true;
    await until(() => failed === 2);
    const stopped = await settle();
    assert.deepEqual(report(), {
      attempts: 1,
      installed: [uniqueFor(row, world)],
      ready: 1,
      messages: 1,
      refused: [],
    });
    assert.equal(
      calls
        .slice(0, stopped)
        .filter((c) => c.method === 'Target.detachFromTarget' && c.params.sessionId === child)
        .length,
      0
    );
    assert.equal(
      calls.filter((c) => c.method === 'Target.attachToTarget' && c.params.targetId === 'CHILD')
        .length,
      attaches
    );
    assert.deepEqual(
      held.events().filter((e) => e.event === 'refused'),
      []
    );
  });
}

const pageListing = (message) =>
  message.method === 'Target.getTargets' && !message.sessionId && !message.params?.filter;
const untypedTab = { targetId: 'TAB', url: 'https://example.test/top' };
for (const [scope, world, shape, reply] of [
  ['host', 'main', 'failed', { error: { code: -32000, message: 'listing unavailable' } }],
  ['host', 'isolated', 'failed', { error: { code: -32000, message: 'listing unavailable' } }],
  ['host', 'main', 'malformed', { result: {} }],
  ['host', 'isolated', 'malformed', { result: {} }],
  ['match', 'main', 'non-object', { result: [] }],
  ['match', 'isolated', 'non-object', { result: [] }],
  ['host', 'main', 'null-entry', { result: { targetInfos: [null] } }],
  ['match', 'isolated', 'null-entry', { result: { targetInfos: [null] } }],
  ['host', 'isolated', 'untyped-entry', { result: { targetInfos: [untypedTab] } }],
  ['match', 'main', 'untyped-entry', { result: { targetInfos: [untypedTab] } }],
]) {
  test(`eval-attach ${world} --${scope}: a ${shape} periodic tab listing keeps the installed tab and never runs it again`, async (t) => {
    const row = documentRows['first document of a new tab'];
    let armed = false;
    let failed = 0;
    const failListing = (message, send) => {
      if (!armed || failed >= 2 || !pageListing(message)) return false;
      failed += 1;
      send({ id: message.id, ...reply });
      return true;
    };
    const { backend, held, settle, report } = await documentHolder(
      t,
      row,
      world,
      [undefined],
      undefined,
      failListing,
      scope === 'host' ? ['--host', 'example.test'] : ['--match', 'https://example.test/*']
    );
    await held.event('message', (e) => e.frameId === row.frameId);
    const { calls } = backend;
    const session = clientSession(calls, 'TAB');
    const attaches = () =>
      calls.filter((c) => c.method === 'Target.attachToTarget' && c.params.targetId === 'TAB')
        .length;
    const attached = attaches();
    armed = true;
    await until(() => failed === 2 || held.events().some((e) => e.event === 'stopped'));
    assert.deepEqual(
      held.events().filter((e) => e.event === 'stopped'),
      []
    );
    const stopped = await settle();
    assert.deepEqual(report(), {
      attempts: 1,
      installed: [uniqueFor(row, world)],
      ready: 1,
      messages: 1,
      refused: [],
    });
    assert.equal(
      calls
        .slice(0, stopped)
        .filter((c) => c.method === 'Target.detachFromTarget' && c.params.sessionId === session)
        .length,
      0
    );
    assert.equal(attaches(), attached);
    assert.deepEqual(
      held.events().filter((e) => e.event === 'refused'),
      []
    );
  });
}

for (const scope of ['host', 'match']) {
  for (const world of ['main', 'isolated']) {
    test(`eval-attach ${world} --${scope}: an ordinary tab retitled Omnibox Popup stays listed and never runs again`, async (t) => {
      const row = documentRows['first document of a new tab'];
      let armed = false;
      let retitled = 0;
      const retitle = (message, send) => {
        if (!armed || retitled >= 2 || !pageListing(message)) return false;
        retitled += 1;
        const infos = [
          {
            targetId: 'TAB',
            type: 'page',
            url: 'https://example.test/top',
            title: 'Omnibox Popup',
            attached: true,
            canAccessOpener: false,
            browserContextId: 'CTX',
          },
        ];
        send({ id: message.id, result: { targetInfos: infos } });
        return true;
      };
      const { backend, held, settle, report } = await documentHolder(
        t,
        row,
        world,
        [undefined],
        undefined,
        retitle,
        scope === 'host' ? ['--host', 'example.test'] : ['--match', 'https://example.test/*']
      );
      await held.event('message', (e) => e.frameId === row.frameId);
      const { calls } = backend;
      const session = clientSession(calls, 'TAB');
      const attaches = () =>
        calls.filter((c) => c.method === 'Target.attachToTarget' && c.params.targetId === 'TAB')
          .length;
      const attached = attaches();
      armed = true;
      await until(() => retitled === 2 || held.events().some((e) => e.event === 'stopped'));
      const stopped = await settle();
      assert.deepEqual(report(), {
        attempts: 1,
        installed: [uniqueFor(row, world)],
        ready: 1,
        messages: 1,
        refused: [],
      });
      assert.equal(
        calls
          .slice(0, stopped)
          .filter((c) => c.method === 'Target.detachFromTarget' && c.params.sessionId === session)
          .length,
        0
      );
      assert.equal(attaches(), attached);
    });
  }
}

for (const [world, listing] of [
  ['main', 'periodic tab'],
  ['isolated', 'periodic tab'],
  ['main', 'child target'],
  ['isolated', 'child target'],
]) {
  test(`eval-attach ${world}: a binary frame answering the ${listing} listing stops the holder with an error`, async (t) => {
    const child = listing === 'child target';
    const row = documentRows[child ? 'out-of-process child frame' : 'first document of a new tab'];
    let armed = false;
    let answered;
    const binary = (message, send, calls) => {
      if (!armed || answered !== undefined) return false;
      if (!(child ? tickListing(message, calls, 'TAB') : pageListing(message))) return false;
      answered = calls.length;
      send(Buffer.from([0]));
      return true;
    };
    const { backend, held, report } = await documentHolder(
      t,
      row,
      world,
      [undefined],
      undefined,
      binary
    );
    await held.event('message', (e) => e.frameId === row.frameId);
    const { calls } = backend;
    armed = true;
    const later = () =>
      answered === undefined ? 0 : calls.slice(answered).filter(pageListing).length;
    await until(() => held.events().some((e) => e.event === 'stopped') || later() >= 3);
    assert.deepEqual(
      held
        .events()
        .filter((e) => e.event === 'stopped')
        .map((e) => e.reason),
      ['error']
    );
    assert.equal((await held.ended).code, 1);
    assert.equal(later(), 0);
    assert.deepEqual(report(), {
      attempts: 1,
      installed: [uniqueFor(row, world)],
      ready: 1,
      messages: 1,
      refused: [],
    });
  });
}
