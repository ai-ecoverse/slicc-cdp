import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { evalBackend } from './eval-backend.mjs';
import { evalCommand as command, evalHolder as holder } from './eval-support.mjs';
import './watchdog.mjs';

const frame = (id, parentId, origin = 'https://example.test', loaderId = `${id}-L`) => ({
  id,
  parentId,
  loaderId,
  securityOrigin: origin,
  url: `${origin}/${id}`,
});

async function childGuard(held, frameId, parentFrameId) {
  const { attachmentId } = await held.event('ready');
  const event = await held.event('refused', (item) => item.frameId === frameId);
  assert.deepEqual(event, {
    event: 'refused',
    attachmentId,
    tab: 'TAB',
    frameId,
    parentFrameId,
    origin: null,
    reason: 'guard',
  });
}

for (const world of ['main', 'isolated']) {
  test(`eval frames fake ${world}: local, nested, OOPIF, send, calls and child navigation`, async () => {
    const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-frames-'));
    const backend = await evalBackend({ evalCalls: true });
    const same = frame('SAME', 'TAB');
    const nested = frame('NESTED', 'SAME');
    const foreign = frame('FOREIGN', 'TAB', 'https://foreign.test');
    const miss = frame('MISS', 'TAB', 'https://miss.test');
    const tab = {
      targetId: 'TAB',
      url: 'https://example.test/top',
      loaderId: 'L',
      childFrames: [{ frame: same, childFrames: [{ frame: nested }] }, { frame: miss }],
    };
    backend.targets.push(tab, {
      targetId: 'FOREIGN',
      type: 'iframe',
      parentFrameId: 'TAB',
      url: foreign.url,
      loaderId: foreign.loaderId,
      frame: foreign,
      childFrames: [{ frame: frame('DEEP', 'FOREIGN', 'https://foreign.test') }],
    });
    await writeFile(
      path.join(home, 'shim.js'),
      'globalThis.marker = location.href; send({href: location.href});'
    );
    let held;
    try {
      held = holder(
        backend.url,
        [
          'eval-attach',
          'shim.js',
          '--tab',
          'TAB',
          '--world',
          world,
          '--frames',
          'same-origin',
          '--frames',
          'https://foreign.test',
        ],
        home
      );
      const ready = await held.event('ready');
      for (const id of ['SAME', 'NESTED', 'FOREIGN', 'DEEP']) {
        const installed = await held.event('document-ready', (event) => event.frameId === id);
        assert.equal(installed.early, false);
        assert.equal(
          installed.parentFrameId,
          id === 'NESTED' ? 'SAME' : id === 'DEEP' ? 'FOREIGN' : 'TAB'
        );
        assert.equal(
          installed.origin,
          ['FOREIGN', 'DEEP'].includes(id) ? 'https://foreign.test' : 'https://example.test'
        );
        assert.deepEqual(
          installed.ancestors.map((ancestor) => ancestor.frameId),
          id === 'NESTED' ? ['TAB', 'SAME'] : id === 'DEEP' ? ['TAB', 'FOREIGN'] : ['TAB']
        );
        const message = await held.event('message', (event) => event.frameId === id);
        assert.equal(message.payload.href, installed.url);
        assert.deepEqual(message.ancestors, installed.ancestors);
        const called = await command(
          backend.url,
          [
            'eval',
            'globalThis.marker',
            '--tab',
            'TAB',
            '--frame',
            id,
            '--attachment',
            ready.attachmentId,
            '--loader',
            installed.loaderId,
          ],
          home
        );
        assert.equal(called.code, 0, called.stderr);
        assert.ok(called.stdout.includes(installed.url), called.stdout);
      }
      await held.event(
        'refused',
        (event) => event.frameId === 'MISS' && event.reason === 'origin-not-requested'
      );
      assert.ok(!backend.calls.some((call) => call.params?.uniqueContextId?.includes(':MISS:')));
      const previous = await held.event('document-ready', (event) => event.frameId === 'FOREIGN');
      backend.navigate(backend.targets[1], 'https://foreign.test/next', 'NEXT');
      backend.targets[1].frame.parentId = 'TAB';
      await held.event(
        'document-ready',
        (event) => event.frameId === 'FOREIGN' && event.loaderId === 'NEXT'
      );
      const stale = await command(
        backend.url,
        [
          'eval',
          'globalThis.marker',
          '--tab',
          'TAB',
          '--frame',
          'FOREIGN',
          '--attachment',
          ready.attachmentId,
          '--loader',
          previous.loaderId,
        ],
        home
      );
      assert.equal(stale.code, 1);
      assert.match(stale.stderr, /unavailable or changed/);
      assert.equal(
        held.events().filter((event) => event.event === 'document-ready' && event.frameId === 'TAB')
          .length,
        1
      );
      held.child.stdin.end();
      assert.equal((await held.ended).code, 0);
    } finally {
      held?.child.kill('SIGKILL');
      await backend.close();
      await rm(home, { recursive: true, force: true });
    }
  });
}

for (const route of [false, true]) {
  test(`eval frames fake: early children stay late, guarded route ${route}`, async () => {
    const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-frame-route-'));
    const backend = await evalBackend({
      intercept(message, send) {
        if (route && message.method === 'Browser.getVersion') {
          send({
            id: message.id,
            result: {
              product: 'Chrome/140.0.0.0',
              protocolVersion: '1.3',
              slicc: { route: 'link' },
            },
          });
          return true;
        }
        return false;
      },
    });
    backend.targets.push({
      targetId: 'TAB',
      url: 'https://example.test/top',
      loaderId: 'L',
      childFrames: [
        { frame: frame('SAME', 'TAB') },
        { frame: frame('CROSS', 'TAB', 'https://foreign.test') },
      ],
    });
    await writeFile(path.join(home, 'shim.js'), 'send(location.href);');
    const held = holder(
      backend.url,
      [
        'eval-attach',
        'shim.js',
        '--tab',
        'TAB',
        '--early',
        '--frames',
        'same-origin',
        '--frames',
        'https://foreign.test',
      ],
      home
    );
    try {
      await held.event('refused', (event) => event.frameId === 'TAB' && event.reason === 'late');
      assert.equal(
        (await held.event('document-ready', (event) => event.frameId === 'SAME')).early,
        false
      );
      if (route) {
        await held.event(
          'refused',
          (event) =>
            event.frameId === 'CROSS' && event.reason === 'cross-origin child tools are unavailable'
        );
        assert.ok(!backend.calls.some((call) => call.params?.uniqueContextId?.includes(':CROSS:')));
      } else {
        assert.equal(
          (await held.event('document-ready', (event) => event.frameId === 'CROSS')).early,
          false
        );
      }
      assert.ok(!held.events().some((event) => event.parentFrameId && event.early === true));
      held.child.stdin.end();
      assert.equal((await held.ended).code, 0);
    } finally {
      held.child.kill('SIGKILL');
      await backend.close();
      await rm(home, { recursive: true, force: true });
    }
  });
}

test('eval frames fake: protected children and ancestors never install and root lease survives', async () => {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-frame-guard-'));
  const backend = await evalBackend();
  const tab = { targetId: 'TAB', url: 'https://example.test/top', loaderId: 'L' };
  backend.targets.push(tab);
  await writeFile(path.join(home, 'shim.js'), 'send(location.href);');
  const held = holder(
    backend.url,
    [
      'eval-attach',
      'shim.js',
      '--tab',
      'TAB',
      '--frames',
      'same-origin',
      '--frames',
      'https://foreign.test',
    ],
    home
  );
  try {
    await held.event('document-ready');
    tab.childFrames = [
      {
        frame: frame('PROTECTED', 'TAB', 'https://vault.sliccy.ai'),
        childFrames: [{ frame: frame('DESCENDANT', 'PROTECTED', 'https://foreign.test') }],
      },
    ];
    await held.event('refused', (event) => event.reason === 'guard');
    assert.ok(
      !backend.calls.some((call) =>
        /:(PROTECTED|DESCENDANT):/.test(call.params?.uniqueContextId ?? '')
      )
    );
    tab.childFrames = [{ frame: frame('RECOVERED', 'TAB') }];
    backend.navigate(tab, 'https://example.test/recovered', 'RECOVERY');
    await held.event('document-ready', (event) => event.frameId === 'RECOVERED');
    assert.equal(held.events().filter((event) => event.event === 'ready').length, 1);
    assert.ok(
      !held.events().some((event) => event.frameId === 'DESCENDANT' && event.event !== 'refused')
    );
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
  } finally {
    held.child.kill('SIGKILL');
    await backend.close();
    await rm(home, { recursive: true, force: true });
  }
});

async function recoverRoot(
  t,
  {
    early,
    listed,
    positive,
    alias,
    local,
    midVisit,
    replayRace,
    childChurn,
    lateChild,
    detachOnly,
    failedTree,
    lateListing,
  } = {}
) {
  let barrier;
  let releaseListing;
  let pausedTree = false;
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-frame-recovery-'));
  t.after(() => rm(home, { recursive: true, force: true }));
  let wire;
  const backend = await evalBackend({
    intercept(message, send) {
      wire = send;
      if (pausedTree && message.method === 'Page.getFrameTree' && message.sessionId === client) {
        pausedTree = false;
        send({
          id: message.id,
          error: { code: -32000, message: 'Inspected target navigated or closed' },
        });
        return true;
      }
      return barrier?.(message, send) ?? false;
    },
  });
  t.after(() => backend.close());
  const root = { targetId: 'TAB', url: 'https://example.test/top', loaderId: 'TOP' };
  const foreign = 'https://foreign.test';
  const child = {
    targetId: 'CHILD',
    type: 'iframe',
    parentFrameId: 'TAB',
    url: `${foreign}/next`,
    loaderId: 'NEXT',
  };
  child.frame = { ...frame('CHILD', 'TAB', foreign, 'NEXT'), url: child.url };
  backend.targets.push(root, child);
  await writeFile(path.join(home, 'shim.js'), 'send(location.href);');
  const held = holder(
    backend.url,
    [
      'eval-attach',
      'shim.js',
      '--tab',
      'TAB',
      '--frames',
      foreign,
      ...(early ? ['--early', '--world', 'isolated'] : []),
    ],
    home
  );
  t.after(() => held.child.kill('SIGKILL'));
  await held.event('document-ready', (e) => e.tab === 'TAB' && e.url === child.url);
  const sessions = (target) =>
    backend.calls
      .filter((c) => c.target === target && c.method === 'Page.enable')
      .map((c) => c.sessionId);
  const install = (c) => c.params?.expression?.startsWith('(() => { const queue = [];');
  const client = backend.calls.find(
    (c) => c.target === 'TAB' && (early ? c.method === 'Debugger.enable' : install(c))
  ).sessionId;
  const guard = sessions('TAB').find((id) => id !== client);
  assert.ok(guard);
  const event = (sessionId, method, params) => wire({ sessionId, method, params });
  child.url = 'https://vault.sliccy.ai/protected';
  child.frame = {
    id: alias ? 'CHILD-FRAME' : 'CHILD',
    parentId: 'TAB',
    loaderId: 'SEALED',
    url: 'chrome-error://chromewebdata/',
    securityOrigin: '://',
    unreachableUrl: child.url,
  };
  if (positive)
    child.frame = {
      ...frame('CHILD', 'TAB', 'https://vault.sliccy.ai', 'PROTECTED'),
      url: child.url,
    };
  const childSessions = sessions('CHILD');
  for (const id of childSessions) event(id, 'Page.frameNavigated', { frame: child.frame });
  const notice = () =>
    wire({
      method: 'Target.targetInfoChanged',
      params: {
        targetInfo: { type: 'iframe', targetId: 'CHILD', parentFrameId: 'TAB', url: child.url },
      },
    });
  notice();
  await childGuard(held, 'CHILD', 'TAB');
  if (midVisit) {
    let tree = false;
    await new Promise((resolve) => {
      barrier = (message, send) => {
        if (message.method === 'Page.getFrameTree' && message.sessionId === client) tree = true;
        if (!tree || message.method !== 'Target.getTargets') return false;
        barrier = undefined;
        releaseListing = () =>
          send({ id: message.id, result: { targetInfos: [{ ...root, type: 'page' }] } });
        resolve();
        return true;
      };
    });
  }
  root.url = 'https://example.test/recovered';
  root.loaderId = 'RECOVERY';
  root.frame = {
    id: 'TAB',
    url: root.url,
    securityOrigin: 'https://example.test',
    loaderId: root.loaderId,
  };
  event(guard, 'Page.frameStartedNavigating', {
    frameId: 'TAB',
    url: root.url,
    loaderId: root.loaderId,
    navigationType: 'differentDocument',
  });
  const destroy = () => {
    backend.targets.pop();
    wire({ method: 'Target.targetDestroyed', params: { targetId: 'CHILD' } });
  };
  const context = {
    id: 1,
    uniqueId: 'default:TAB:RECOVERY',
    origin: root.frame.securityOrigin,
    name: '',
    auxData: { frameId: 'TAB', isDefault: true },
  };
  const guardFirst = listed || local || midVisit || failedTree || lateListing;
  for (const id of guardFirst ? [guard, client] : [client, guard]) {
    if (id === client)
      event(client, 'Page.frameStartedNavigating', {
        frameId: 'TAB',
        url: root.url,
        loaderId: root.loaderId,
      });
    if (['swap', 'remove'].includes(local) && id === client) {
      event(guard, 'Page.frameDetached', { frameId: 'CHILD', reason: local });
      event(client, 'Page.frameNavigated', { frame: child.frame });
    }
    event(id, 'Runtime.executionContextsCleared', {});
    event(id, 'Page.frameNavigated', { frame: root.frame });
    event(id, 'Runtime.executionContextCreated', { context });
  }
  if (local === 'after both') event(client, 'Page.frameNavigated', { frame: child.frame });
  let atDestroy;
  if (lateListing) {
    backend.targets.pop();
    barrier = (message) => {
      if (message.method !== 'Slicc.action' || message.params.phase !== 'start') return false;
      backend.targets.push(child);
      notice();
      barrier = (m) => {
        if (m.method === 'Page.getFrameTree' && m.sessionId === client) {
          atDestroy = backend.calls.length;
          destroy();
          barrier = undefined;
        }
      };
    };
  } else if (listed) {
    let reads = 0;
    barrier = (message) => {
      if (message.method === 'Page.getFrameTree' && message.sessionId === client && ++reads === 8) {
        atDestroy = backend.calls.length;
        destroy();
      }
    };
  } else if (detachOnly) {
    backend.targets.pop();
    for (const sessionId of childSessions)
      wire({ method: 'Target.detachedFromTarget', params: { sessionId } });
  } else {
    destroy();
    if (local === 'after destroy') {
      notice();
      event(client, 'Page.frameNavigated', { frame: child.frame });
    }
    if (alias) notice();
    if (replayRace) {
      barrier = (message, send) => {
        if (message.method !== 'Runtime.enable' || message.sessionId !== client) return false;
        barrier = undefined;
        event(childSessions[0], 'Page.frameNavigated', { frame: child.frame });
        event(guard, 'Page.frameStartedNavigating', {
          frameId: 'TAB',
          url: root.url,
          loaderId: 'PROVISIONAL',
        });
        event(client, 'Runtime.executionContextCreated', { context });
        send({ id: message.id, sessionId: client, result: {} });
        event(guard, 'Page.frameNavigated', { frame: root.frame, type: 'BackForwardCacheRestore' });
        event(guard, 'Page.frameDetached', { frameId: 'CHILD', reason: 'remove' });
        return true;
      };
    }
    if (lateChild) {
      event(childSessions[0], 'Page.frameNavigated', { frame: child.frame });
      wire({ method: 'Target.detachedFromTarget', params: { sessionId: childSessions[0] } });
    }
  }
  let churn = 0;
  if (childChurn) {
    const local = frame('CHURN', 'TAB');
    root.childFrames = [{ frame: local }];
    barrier = (message) => {
      if (message.method === 'Target.getTargets' && !message.params?.filter) {
        churn++;
        event(client, 'Page.navigatedWithinDocument', { frameId: local.id, url: local.url });
      }
      return false;
    };
  }
  releaseListing?.();
  const pauseWire = backend.calls.length;
  if (early) {
    pausedTree = failedTree;
    const location = { scriptId: 'first' };
    event(client, 'Debugger.scriptParsed', { ...location, executionContextId: 1 });
    const afterResume = barrier;
    let converting = false;
    barrier = (message, send) => {
      if (message.sessionId !== client) return false;
      if (message.method === 'Debugger.pause') converting = true;
      else if (message.method !== 'Debugger.resume') return false;
      send({ id: message.id, sessionId: client, result: {} });
      if (message.method === 'Debugger.resume') {
        barrier = afterResume;
        event(client, 'Debugger.resumed', {});
        if (converting)
          event(client, 'Debugger.paused', { reason: 'other', callFrames: [{ location }] });
      }
      return true;
    };
    event(client, 'Debugger.paused', { reason: 'instrumentation', callFrames: [{ location }] });
  } else event(client, 'Page.loadEventFired', { timestamp: 1 });
  const recovered = await held.event(
    'document-ready',
    (e) => e.frameId === 'TAB' && e.loaderId === 'RECOVERY'
  );
  assert.equal(recovered.early, !!early);
  if (childChurn) assert.ok(churn > 0);
  if (listed) assert.ok(!held.events().some((e) => e.reason === 'replay-exhausted'));
  if (listed || lateListing) {
    const unique = early ? 'world:TAB:RECOVERY' : context.uniqueId;
    assert.ok(
      backend.calls.findIndex((c) => install(c) && c.params.uniqueContextId === unique) >= atDestroy
    );
  }
  if (replayRace)
    assert.ok(
      backend.calls.filter((c) => c.sessionId === client && c.method === 'Runtime.disable')
        .length >= 2
    );
  if (failedTree) assert.equal(pausedTree, false);
  assert.equal((await held.event('message', (e) => e.loaderId === 'RECOVERY')).payload, root.url);
  held.child.stdin.end();
  assert.equal((await held.ended).code, 0);
  if (early) {
    const sequence = backend.calls
      .slice(pauseWire)
      .filter(
        (c) =>
          c.sessionId === client &&
          (['Debugger.pause', 'Debugger.resume'].includes(c.method) || install(c))
      );
    assert.deepEqual(
      sequence.map((c) => c.method),
      ['Debugger.pause', 'Debugger.resume', 'Runtime.evaluate', 'Debugger.resume']
    );
  }
  assert.deepEqual(
    backend.calls.filter(install).map((c) => c.params.uniqueContextId),
    early
      ? ['world:CHILD:NEXT', 'world:TAB:RECOVERY']
      : ['default:TAB:TOP', 'default:CHILD:NEXT', 'default:TAB:RECOVERY']
  );
}

for (const [order, options] of [
  ['root context arrives before guard commit and sealed OOPIF removal'],
  ['paused before guard commit', { early: true }],
  ['early root pauses while the protected OOPIF is still listed', { early: true, listed: true }],
  ['context before child destruction', { listed: true }],
  ['listed protected document', { listed: true, positive: true }],
  ['destroy before last child session notice', { lateChild: true }],
  ['detach without destruction notice', { detachOnly: true }],
  ['distinct frame id and late target info', { alias: true }],
  ['late parent-session child notice after swap', { local: 'swap' }],
  ['late parent-session child notice after remove', { local: 'remove' }],
  ['parent notice after both commits then OOPIF destruction', { local: 'after both' }],
  ['late target info and parent notice after OOPIF destruction', { local: 'after destroy' }],
  [
    'late parent notice and detached OOPIF absent from inventory',
    { local: 'after both', detachOnly: true },
  ],
  ['withheld context during replay', { replayRace: true }],
  ['new default during old tree visit', { midVisit: true }],
  ['child navigation on every root visit', { childChurn: true }],
  ['paused across refused tree read', { early: true, failedTree: true }],
  ['protected child notice during installation admission', { lateListing: true }],
]) {
  test(`eval frames fake: ${order}`, (t) => recoverRoot(t, options));
}

test('eval frames precheck: rejects invalid origins before connecting', async () => {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-frame-precheck-'));
  try {
    for (const origin of [
      'https://*.example.test',
      'https://example.test/path',
      'https://user:pass@example.test',
      'file:///tmp',
      'https://example.test?query',
    ]) {
      const result = await command(
        'http://127.0.0.1:1',
        ['eval-attach', 'shim.js', '--tab', 'TAB', '--frames', origin],
        home
      );
      assert.equal(result.code, 1);
      assert.match(result.stderr, /--frames requires/);
      assert.ok(!result.stderr.includes('Connection refused'));
    }
  } finally {
    await rm(home, { recursive: true, force: true });
  }
});

for (const origin of [
  'https://seven.sliccy.ai',
  'https://vault.sliccy.ai',
  'chrome-extension://extensionid',
  'chrome-error://chromewebdata',
]) {
  test(`eval frames fake: ${origin} child and its descendant never install on a locked page`, async () => {
    const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-frame-protected-'));
    const backend = await evalBackend();
    backend.targets.push({
      targetId: 'TAB',
      url: 'https://example.test/top',
      loaderId: 'L',
      childFrames: [
        {
          frame: frame('BLOCKED', 'TAB', origin),
          childFrames: [{ frame: frame('DESCENDANT', 'BLOCKED', 'https://foreign.test') }],
        },
      ],
    });
    await writeFile(path.join(home, 'shim.js'), 'send(location.href);');
    const held = holder(
      backend.url,
      [
        'eval-attach',
        'shim.js',
        ...(origin.includes('vault') ? ['--match', 'https://example.test/top'] : ['--tab', 'TAB']),
        '--frames',
        'same-origin',
        '--frames',
        'https://foreign.test',
      ],
      home
    );
    try {
      if (origin.startsWith('chrome-extension:')) {
        const { attachmentId } = await held.event('ready');
        assert.deepEqual(await held.event('refused'), {
          event: 'refused',
          attachmentId,
          tab: 'TAB',
          frameId: 'TAB',
          reason: 'guard',
        });
        assert.doesNotMatch(JSON.stringify(held.events()), /BLOCKED|DESCENDANT/);
      } else {
        await childGuard(held, 'BLOCKED', 'TAB');
        if (origin.startsWith('https:')) await childGuard(held, 'DESCENDANT', 'BLOCKED');
      }
      held.child.stdin.end();
      assert.equal((await held.ended).code, 0);
      assert.ok(
        !backend.calls.some((call) =>
          /:(BLOCKED|DESCENDANT):/.test(call.params?.uniqueContextId ?? '')
        )
      );
      assert.ok(
        !held
          .events()
          .some(
            (event) =>
              ['BLOCKED', 'DESCENDANT'].includes(event.frameId) &&
              ['document-ready', 'message'].includes(event.event)
          )
      );
    } finally {
      held.child.kill('SIGKILL');
      await backend.close();
      await rm(home, { recursive: true, force: true });
    }
  });
}

test('eval frames fake: listed siblings keep separate refusals when their child trees do not match', async (t) => {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-child-trees-'));
  t.after(() => rm(home, { recursive: true, force: true }));
  const backend = await evalBackend();
  t.after(() => backend.close());
  backend.targets.push({ targetId: 'TAB', url: 'https://example.test/top', loaderId: 'L' });
  for (const id of ['FIRST', 'SECOND']) {
    const mismatched = frame(id + '-ALIAS', 'TAB');
    backend.targets.push({
      targetId: id,
      parentFrameId: 'TAB',
      type: 'iframe',
      url: mismatched.url,
      frame: mismatched,
    });
  }
  await writeFile(path.join(home, 'shim.js'), 'send(location.href);');
  const held = holder(
    backend.url,
    ['eval-attach', 'shim.js', '--tab', 'TAB', '--frames', 'same-origin'],
    home
  );
  t.after(() => held.child.kill('SIGKILL'));
  await held.event('document-ready', (e) => e.frameId === 'TAB');
  await childGuard(held, 'FIRST', 'TAB');
  await childGuard(held, 'SECOND', 'TAB');
  held.child.stdin.end();
  assert.equal((await held.ended).code, 0);
  assert.deepEqual(
    held
      .events()
      .filter((e) => e.event === 'refused')
      .map((e) => e.frameId)
      .sort(),
    ['FIRST', 'SECOND']
  );
});

test('eval frames fake: navigation during child world creation refuses installation', async () => {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-frame-race-'));
  const child = frame('CHILD', 'TAB');
  let raced = false;
  const backend = await evalBackend({
    intercept(message) {
      if (
        !raced &&
        message.method === 'Page.createIsolatedWorld' &&
        message.params.frameId === 'CHILD'
      ) {
        raced = true;
        child.url = 'https://miss.test/changed';
        child.securityOrigin = 'https://miss.test';
        child.loaderId = 'CHANGED';
      }
    },
  });
  backend.targets.push({
    targetId: 'TAB',
    url: 'https://example.test/top',
    loaderId: 'L',
    childFrames: [{ frame: child }],
  });
  await writeFile(path.join(home, 'shim.js'), 'send(location.href);');
  const held = holder(
    backend.url,
    ['eval-attach', 'shim.js', '--tab', 'TAB', '--world', 'isolated', '--frames', 'same-origin'],
    home
  );
  try {
    await held.event('refused', (event) => event.frameId === 'CHILD');
    assert.equal(raced, true);
    assert.ok(
      !backend.calls.some(
        (call) =>
          call.params?.expression?.startsWith('(() => { const queue = [];') &&
          call.params.uniqueContextId?.includes(':CHILD:')
      )
    );
    assert.ok(
      !held.events().some((event) => event.frameId === 'CHILD' && event.event === 'document-ready')
    );
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
  } finally {
    held.child.kill('SIGKILL');
    await backend.close();
    await rm(home, { recursive: true, force: true });
  }
});

test('eval frames fake: requested descendant under an unrequested ordinary OOPIF ancestor', async () => {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-frame-bridge-'));
  const backend = await evalBackend({ evalCalls: true });
  const bridge = frame('BRIDGE', 'TAB', 'https://bridge.test');
  backend.targets.push(
    { targetId: 'TAB', url: 'https://example.test/top', loaderId: 'L' },
    {
      targetId: 'BRIDGE',
      type: 'iframe',
      parentFrameId: 'TAB',
      url: bridge.url,
      loaderId: bridge.loaderId,
      frame: bridge,
      childFrames: [{ frame: frame('LEAF', 'BRIDGE', 'https://foreign.test') }],
    }
  );
  await writeFile(path.join(home, 'shim.js'), 'send(location.href);');
  const held = holder(
    backend.url,
    ['eval-attach', 'shim.js', '--tab', 'TAB', '--frames', 'https://foreign.test'],
    home
  );
  try {
    const ready = await held.event('ready');
    const leaf = await held.event('document-ready', (event) => event.frameId === 'LEAF');
    assert.deepEqual(
      leaf.ancestors.map((ancestor) => ancestor.origin),
      ['https://example.test', 'https://bridge.test']
    );
    assert.equal(leaf.parentFrameId, 'BRIDGE');
    assert.ok(
      !backend.calls.some(
        (call) =>
          call.params?.expression?.startsWith('(() => { const queue = [];') &&
          call.params.uniqueContextId?.includes(':BRIDGE:')
      )
    );
    assert.ok(
      !held.events().some((event) => event.frameId === 'BRIDGE' && event.event === 'document-ready')
    );
    const called = await command(
      backend.url,
      [
        'eval',
        'location.href',
        '--tab',
        'TAB',
        '--frame',
        'LEAF',
        '--loader',
        leaf.loaderId,
        '--attachment',
        ready.attachmentId,
      ],
      home
    );
    assert.equal(called.code, 0, called.stderr);
    assert.ok(called.stdout.includes(leaf.url));
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
  } finally {
    held.child.kill('SIGKILL');
    await backend.close();
    await rm(home, { recursive: true, force: true });
  }
});

const sliccRoot = 'https://www.sliccy.ai/7/';
const buster = 'https://framebuster.test';
const withheldRoot = {
  frameId: 'TAB',
  loaderId: null,
  origin: null,
  permissionsPolicy: null,
  toolsAllowed: null,
  allow: null,
  srcOrigin: null,
};
const rootContent = (call) =>
  call.target === 'TAB' &&
  /^(Runtime\.|DOM\.|Page\.createIsolatedWorld|Page\.getPermissionsPolicyState)/.test(call.method);
const childInstalls = (backend) =>
  backend.calls.filter(
    (call) =>
      call.target === 'CHILD' && call.params?.expression?.startsWith('(() => { const queue = [];')
  );

async function framebuster(t, url, origin, frames) {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-framebuster-'));
  t.after(() => rm(home, { recursive: true, force: true }));
  const backend = await evalBackend({ evalCalls: true });
  t.after(() => backend.close());
  const child = {
    targetId: 'CHILD',
    type: 'iframe',
    parentFrameId: 'TAB',
    url,
    loaderId: 'CL',
    frame: {
      id: 'CHILD',
      parentId: 'TAB',
      loaderId: 'CL',
      url,
      securityOrigin: origin,
    },
  };
  backend.targets.push({ targetId: 'TAB', url: sliccRoot, loaderId: 'L' }, child);
  await writeFile(
    path.join(home, 'shim.js'),
    'globalThis.marker = location.href; send({href: location.href});'
  );
  const held = holder(
    backend.url,
    ['eval-attach', 'shim.js', '--tab', 'TAB', ...frames.flatMap((value) => ['--frames', value])],
    home
  );
  t.after(() => held.child.kill('SIGKILL'));
  const ready = await held.event('ready');
  const call = (loaderId) =>
    command(
      backend.url,
      [
        'eval',
        'globalThis.marker',
        '--tab',
        'TAB',
        '--frame',
        'CHILD',
        '--attachment',
        ready.attachmentId,
        '--loader',
        loaderId,
      ],
      home
    );
  const settle = async () => {
    const seen = backend.calls.filter((item) => item.method === 'Target.getTargets').length;
    while (backend.calls.filter((item) => item.method === 'Target.getTargets').length < seen + 8)
      await new Promise((resolve) => setTimeout(resolve, 50));
  };
  const stop = async () => {
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
  };
  return { backend, child, held, ready, call, settle, stop };
}

test('eval frames fake: an explicit origin child of a protected root installs under a withheld root', async (t) => {
  const { held, call, stop } = await framebuster(t, `${buster}/frame`, buster, [buster]);
  const installed = await held.event('document-ready', (event) => event.frameId === 'CHILD');
  assert.equal(installed.parentFrameId, 'TAB');
  assert.equal(installed.origin, buster);
  assert.equal(installed.url, `${buster}/frame`);
  assert.deepEqual(installed.ancestors, [withheldRoot]);
  const message = await held.event('message', (event) => event.frameId === 'CHILD');
  assert.deepEqual(message.payload, { href: `${buster}/frame` });
  assert.deepEqual(message.ancestors, [withheldRoot]);
  const called = await call(installed.loaderId);
  assert.equal(called.code, 0, called.stderr);
  assert.equal(called.stdout.trim(), `${buster}/frame`);
  await stop();
});

for (const frames of [[buster], [buster, 'same-origin'], ['same-origin']]) {
  test(`eval frames fake: the protected root stays refused once and withheld with --frames ${frames.join(' ')}`, async (t) => {
    const { backend, held, ready, settle, stop } = await framebuster(
      t,
      `${buster}/frame`,
      buster,
      frames
    );
    if (frames.includes(buster))
      await held.event('document-ready', (event) => event.frameId === 'CHILD');
    await settle();
    await stop();
    const rootEvents = held.events().filter((event) => event.frameId === 'TAB');
    assert.deepEqual(rootEvents, [
      {
        event: 'refused',
        attachmentId: ready.attachmentId,
        tab: 'TAB',
        frameId: 'TAB',
        reason: 'guard',
      },
    ]);
    const output = held.output().stdout;
    assert.doesNotMatch(output, /sliccy|\/7\//);
    for (const event of held.events().filter((item) => item.ancestors))
      assert.deepEqual(event.ancestors, [withheldRoot]);
    assert.deepEqual(backend.calls.filter(rootContent), []);
    assert.equal(childInstalls(backend).length > 0, frames.includes(buster));
    if (!frames.includes(buster)) {
      assert.ok(!held.events().some((event) => event.event === 'document-ready'));
      assert.ok(
        !backend.calls.some(
          (item) => item.method === 'Target.attachToTarget' && item.params.targetId === 'CHILD'
        )
      );
    }
  });
}

test('eval frames fake: an unlisted child of a protected root gets nothing', async (t) => {
  const { backend, held, settle, stop } = await framebuster(
    t,
    'https://other.test/frame',
    'https://other.test',
    [buster]
  );
  const refused = await held.event('refused', (event) => event.frameId === 'CHILD');
  assert.deepEqual(
    {
      reason: refused.reason,
      parentFrameId: refused.parentFrameId,
      origin: refused.origin,
    },
    {
      reason: 'origin-not-requested',
      parentFrameId: 'TAB',
      origin: 'https://other.test',
    }
  );
  await settle();
  await stop();
  assert.deepEqual(childInstalls(backend), []);
  assert.deepEqual(backend.calls.filter(rootContent), []);
  assert.ok(!held.events().some((event) => ['document-ready', 'message'].includes(event.event)));
});

for (const [url, frames] of [
  ['https://vault.sliccy.ai/frame', ['https://vault.sliccy.ai']],
  ['https://seven.sliccy.ai/os/', ['https://seven.sliccy.ai']],
  ['https://www.sliccy.ai/frame', ['https://www.sliccy.ai']],
  ['chrome-extension://abcdefghijklmnopabcdefghijklmnop/frame.html', [buster]],
]) {
  test(`eval frames fake: a protected-origin child of a protected root gets nothing: ${url}`, async (t) => {
    const origin = url.startsWith('chrome-extension:')
      ? 'chrome-extension://abcdefghijklmnopabcdefghijklmnop'
      : new URL(url).origin;
    const { backend, held, settle, stop } = await framebuster(t, url, origin, frames);
    await settle();
    await stop();
    for (const event of held.events().filter((item) => item.frameId === 'CHILD'))
      assert.deepEqual(
        {
          event: event.event,
          reason: event.reason,
          parentFrameId: event.parentFrameId,
        },
        { event: 'refused', reason: 'guard', parentFrameId: 'TAB' }
      );
    assert.ok(
      !held.events().some((item) => item.frameId === 'CHILD' && item.origin !== null),
      held.output().stdout
    );
    assert.deepEqual(childInstalls(backend), []);
    assert.deepEqual(backend.calls.filter(rootContent), []);
    assert.ok(!held.events().some((event) => ['document-ready', 'message'].includes(event.event)));
    assert.doesNotMatch(held.output().stdout, /sliccy|chrome-extension|\/7\//);
  });
}

test('eval frames fake: a framebuster child navigating to an unlisted origin drops its install', async (t) => {
  const { backend, child, held, call, settle, stop } = await framebuster(
    t,
    `${buster}/frame`,
    buster,
    [buster]
  );
  const installed = await held.event('document-ready', (event) => event.frameId === 'CHILD');
  assert.equal((await call(installed.loaderId)).code, 0);
  backend.navigate(child, 'https://other.test/away', 'AWAY');
  await held.event(
    'refused',
    (event) => event.frameId === 'CHILD' && event.reason === 'origin-not-requested'
  );
  await settle();
  for (const loaderId of [installed.loaderId, 'AWAY']) {
    const stale = await call(loaderId);
    assert.equal(stale.code, 1);
    assert.equal(stale.stdout, '');
    assert.match(stale.stderr, /unavailable or changed|refused/);
  }
  await stop();
  assert.equal(
    held.events().filter((event) => event.event === 'document-ready').length,
    1,
    held.output().stdout
  );
  assert.ok(!childInstalls(backend).some((item) => item.params.uniqueContextId?.includes(':AWAY')));
  assert.deepEqual(backend.calls.filter(rootContent), []);
});

test('eval frames fake: a child listed with parentId of the protected tab is matched by it and placed under its parentFrameId', async (t) => {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-framebuster-parent-'));
  t.after(() => rm(home, { recursive: true, force: true }));
  const backend = await evalBackend({ evalCalls: true });
  t.after(() => backend.close());
  const child = (targetId, parentId) => ({
    targetId,
    type: 'iframe',
    listedParentId: parentId,
    parentFrameId: 'ROOTF',
    url: `${buster}/${targetId}`,
    loaderId: `${targetId}-L`,
    frame: {
      id: targetId,
      parentId: 'ROOTF',
      loaderId: `${targetId}-L`,
      url: `${buster}/${targetId}`,
      securityOrigin: buster,
    },
  });
  backend.targets.push(
    {
      targetId: 'TAB',
      url: sliccRoot,
      loaderId: 'L',
      frame: {
        id: 'ROOTF',
        url: sliccRoot,
        securityOrigin: 'https://www.sliccy.ai',
        loaderId: 'L',
      },
    },
    child('CHILD', 'TAB'),
    child('ELSEWHERE', 'OTHER')
  );
  await writeFile(
    path.join(home, 'shim.js'),
    'globalThis.marker = location.href; send({href: location.href});'
  );
  const held = holder(
    backend.url,
    ['eval-attach', 'shim.js', '--tab', 'TAB', '--frames', buster],
    home
  );
  t.after(() => held.child.kill('SIGKILL'));
  const ready = await held.event('ready');
  const installed = await held.event('document-ready', (event) => event.frameId === 'CHILD');
  assert.equal(installed.parentFrameId, 'ROOTF');
  assert.deepEqual(installed.ancestors, [{ ...withheldRoot, frameId: 'ROOTF' }]);
  const called = await command(
    backend.url,
    [
      'eval',
      'globalThis.marker',
      '--tab',
      'TAB',
      '--frame',
      'CHILD',
      '--attachment',
      ready.attachmentId,
      '--loader',
      installed.loaderId,
    ],
    home
  );
  assert.equal(called.code, 0, called.stderr);
  assert.equal(called.stdout.trim(), `${buster}/CHILD`);
  const seen = backend.calls.filter((item) => item.method === 'Target.getTargets').length;
  while (backend.calls.filter((item) => item.method === 'Target.getTargets').length < seen + 8)
    await new Promise((resolve) => setTimeout(resolve, 50));
  held.child.stdin.end();
  assert.equal((await held.ended).code, 0);
  assert.ok(!held.events().some((event) => event.frameId === 'ELSEWHERE'));
  assert.ok(
    !backend.calls.some(
      (item) => item.method === 'Target.attachToTarget' && item.params.targetId === 'ELSEWHERE'
    )
  );
  assert.deepEqual(backend.calls.filter(rootContent), []);
  assert.deepEqual(
    held.events().filter((event) => event.frameId === 'TAB' || event.frameId === 'ROOTF'),
    [
      {
        event: 'refused',
        attachmentId: ready.attachmentId,
        tab: 'TAB',
        frameId: 'TAB',
        reason: 'guard',
      },
    ]
  );
  assert.doesNotMatch(held.output().stdout, /sliccy|\/7\//);
});
