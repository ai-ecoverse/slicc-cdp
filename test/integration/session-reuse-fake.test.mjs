import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fakeCdp } from './fake-cdp.mjs';
import { guarded } from './guard-client.mjs';
import './watchdog.mjs';

const ERROR = 'chrome-error://chromewebdata/';
const VAULT = 'https://vault.sliccy.ai/private';
const AFTER = 'https://example.test/after';
const touching = new Set([
  'Runtime.evaluate',
  'Runtime.callFunctionOn',
  'Page.createIsolatedWorld',
]);

function errorTab(reported, previous = 'about:blank') {
  const unreachableUrl = reported === ERROR ? VAULT : reported;
  return {
    targetId: '1790572252',
    url: reported,
    frame: { id: 'FRAME', loaderId: 'ERROR', url: ERROR, securityOrigin: '://', unreachableUrl },
    history: {
      currentIndex: 1,
      entries: [
        { id: 17, url: previous, userTypedURL: previous, transitionType: 'link' },
        { id: 22, url: unreachableUrl, userTypedURL: '', transitionType: 'link' },
      ],
    },
  };
}

async function fixture(t, tabs, options = {}) {
  let emit;
  const fake = await fakeCdp({
    tabSessions: true,
    ...options,
    intercept: (message, send) => {
      emit = send;
      return options.intercept?.(message, send) ?? false;
    },
  });
  fake.targets.push(...tabs);
  t.after(() => fake.close());
  const client = await guarded(fake.url, 'https://seven.sliccy.ai', {
    variant: 'prompt',
    detachDelay: 0,
    transport: 'native',
  });
  t.after(() => client.close());
  return { fake, client, emit: (event) => emit(event) };
}

for (const reported of [ERROR, VAULT, new URL(VAULT).origin]) {
  test(`reused probe session recovers ${reported} only by ordinary navigation`, async (t) => {
    const tab = errorTab(reported);
    const { fake, client } = await fixture(t, [tab]);
    await client.send('Target.getTargets');
    const { sessionId } = await client.send('Target.attachToTarget', {
      targetId: tab.targetId,
      flatten: true,
    });
    assert.equal(sessionId, tab.targetId);
    await assert.rejects(
      client.send('Runtime.evaluate', { expression: 'document.title' }, sessionId),
      /slicc: refused/
    );
    assert.equal(fake.calls.filter((call) => touching.has(call.method)).length, 0);
    await assert.rejects(client.send('Page.navigate', { url: VAULT }, sessionId), /slicc: refused/);
    await client.send('Page.navigate', { url: AFTER }, sessionId);
    await client.send(
      'Runtime.evaluate',
      { expression: 'document.title', returnByValue: true },
      sessionId
    );
    assert.ok(fake.calls.some((call) => call.method === 'Runtime.evaluate'));
    assert.deepEqual(
      fake.calls.filter((call) => call.method === 'Page.navigate').map((call) => call.params.url),
      [AFTER]
    );
    const probes = fake.calls.filter((call) => call.method === 'Target.detachFromTarget');
    assert.ok(probes.length >= 1);
    assert.ok(probes.every((call) => call.params.sessionId === tab.targetId));
  });
}

for (const attachEvents of [false, true]) {
  test(`reused blocked session cannot clear target protection, attach events ${attachEvents}`, async (t) => {
    const tab = { targetId: 'TAB', url: AFTER };
    const { fake, client, emit } = await fixture(t, [tab], { attachEvents });
    const attach = () => client.send('Target.attachToTarget', { targetId: 'TAB', flatten: true });
    const { sessionId } = await attach();
    tab.url = VAULT;
    emit({
      method: 'Page.frameNavigated',
      sessionId,
      params: {
        frame: { id: 'TAB', loaderId: 'P', url: VAULT, securityOrigin: new URL(VAULT).origin },
      },
    });
    await assert.rejects(
      client.send('Runtime.evaluate', { expression: 'document.title' }, sessionId),
      /slicc: refused/
    );
    await client.send('Target.detachFromTarget', { sessionId });
    await assert.rejects(attach(), /slicc: refused/);
    assert.equal(fake.calls.filter((call) => touching.has(call.method)).length, 0);
    tab.url = AFTER;
    tab.frame = { id: 'TAB', loaderId: 'A', url: AFTER, securityOrigin: new URL(AFTER).origin };
    emit({
      method: 'Page.frameNavigated',
      sessionId: 'TAB.1',
      params: { frame: tab.frame },
    });
    const fresh = await attach();
    assert.equal(fresh.sessionId, sessionId);
    await client.send('Runtime.evaluate', { expression: 'document.title' }, fresh.sessionId);
  });
}

for (const reported of [VAULT, ERROR]) {
  test(`sealed ${reported} allows attach and navigation, not content or live vault attach`, async (t) => {
    const { fake, client } = await fixture(t, [
      errorTab(reported, VAULT),
      { targetId: 'LIVE', url: VAULT },
    ]);
    const { sessionId } = await client.send('Target.attachToTarget', {
      targetId: '1790572252',
      flatten: true,
    });
    await assert.rejects(
      client.send('Runtime.evaluate', { expression: '1' }, sessionId),
      /slicc: refused/
    );
    await assert.rejects(
      client.send('Target.attachToTarget', { targetId: 'LIVE', flatten: true }),
      /slicc: refused/
    );
    assert.equal(fake.calls.filter((call) => touching.has(call.method)).length, 0);
    await client.send('Page.navigate', { url: AFTER }, sessionId);
    assert.equal(fake.targets[0].url, AFTER);
  });
}

test('a fresh sealed subscription delivers the recovery request and ordinary event burst', async (t) => {
  const tab = errorTab(ERROR);
  const events = [
    [
      'Runtime.executionContextCreated',
      {
        context: {
          id: 8,
          uniqueId: 'ctx8',
          origin: new URL(AFTER).origin,
          name: '',
          auxData: { frameId: 'FRAME', isDefault: true },
        },
      },
    ],
    ['Log.entryAdded', { entry: { text: 'fixture-log' } }],
    ['DOM.documentUpdated', {}],
    [
      'CSS.styleSheetAdded',
      { header: { styleSheetId: 'sheet', frameId: 'FRAME', origin: 'regular', sourceURL: '' } },
    ],
    ['Audits.issueAdded', { issue: { code: 'ContentSecurityPolicyIssue' } }],
  ];
  const { client, emit } = await fixture(t, [tab], {
    intercept({ method, sessionId, params }, send) {
      if (method === 'Page.navigate')
        send({
          method: 'Network.requestWillBeSent',
          sessionId,
          params: {
            requestId: 'recovery',
            loaderId: 'NEXT',
            frameId: 'FRAME',
            type: 'Document',
            documentURL: params.url,
            request: {
              method: 'GET',
              url: params.url,
              headers: { 'X-Fixture': 'not-for-delivery' },
            },
            initiator: { type: 'other' },
          },
        });
      return false;
    },
  });
  const { sessionId } = await client.send('Target.attachToTarget', {
    targetId: tab.targetId,
    flatten: true,
  });
  for (const domain of ['Page', 'Runtime', 'Log', 'Network', 'DOM', 'CSS', 'Audits'])
    await client.send(domain + '.enable', {}, sessionId);
  const start = client.events.length;
  for (const [method, params] of events) emit({ method, params, sessionId });
  await assert.rejects(client.send('Page.getFrameTree', {}, sessionId), /slicc: refused/);
  assert.ok(
    !client.events
      .slice(start)
      .some((e) => e.sessionId === sessionId && events.some(([m]) => m === e.method))
  );
  const mark = client.events.length;
  await client.send('Page.navigate', { url: AFTER }, sessionId);
  for (const [method, params] of events) emit({ method, params, sessionId });
  await client.send('Page.getFrameTree', {}, sessionId);
  const delivered = client.events.slice(mark).filter((e) => e.sessionId === sessionId);
  for (const method of [
    ...events.map(([m]) => m).filter((m) => m !== 'CSS.styleSheetAdded'),
    'Page.frameNavigated',
    'Network.requestWillBeSent',
  ])
    assert.ok(
      delivered.some((e) => e.method === method),
      method
    );
  assert.ok(
    delivered.some(
      (e) => e.method === 'Network.requestWillBeSent' && e.params.requestId === 'recovery'
    )
  );
  assert.ok(!JSON.stringify(delivered).includes('not-for-delivery'));
  assert.ok(!delivered.some((e) => e.method === 'CSS.styleSheetAdded'));
  const constructed = {
    styleSheetId: 'constructed',
    frameId: 'FRAME',
    origin: 'regular',
    sourceURL: '',
    isInline: false,
  };
  const constructedStart = client.events.length;
  emit({ method: 'CSS.styleSheetAdded', sessionId, params: { header: constructed } });
  await client.send('Page.getFrameTree', {}, sessionId);
  assert.ok(
    client.events
      .slice(constructedStart)
      .some(
        (e) =>
          e.sessionId === sessionId &&
          e.method === 'CSS.styleSheetAdded' &&
          e.params.header.styleSheetId === 'constructed'
      )
  );
  const inline = {
    styleSheetId: 'inline-control',
    frameId: 'FRAME',
    origin: 'regular',
    isInline: true,
    sourceURL: '',
  };
  const inlineStart = client.events.length;
  emit({ method: 'CSS.styleSheetAdded', sessionId, params: { header: inline } });
  await client.send('Page.getFrameTree', {}, sessionId);
  const sheet = client.events
    .slice(inlineStart)
    .find((e) => e.sessionId === sessionId && e.method === 'CSS.styleSheetAdded');
  assert.deepEqual(sheet?.params.header, inline);
  for (const fields of [
    { origin: 'not-a-css-origin' },
    { isInline: false, sourceURL: VAULT },
    { sourceMapURL: VAULT },
    { nested: { origin: VAULT } },
  ]) {
    const from = client.events.length;
    emit({
      method: sheet.method,
      sessionId,
      params: { header: { ...sheet.params.header, ...fields } },
    });
    await client.send('Page.getFrameTree', {}, sessionId);
    assert.ok(
      !client.events.slice(from).some((e) => e.method === sheet.method && e.sessionId === sessionId)
    );
  }
});

for (const detachEvent of [false, true]) {
  test(`detaching a different session preserves published event cursors, event ${detachEvent}`, async (t) => {
    const { client } = await fixture(t, [{ targetId: 'TAB', url: AFTER }], {
      onCommand: (message, event) => {
        if (detachEvent && message.method === 'Target.detachFromTarget')
          event('Target.detachedFromTarget', { sessionId: message.params.sessionId });
      },
    });
    const attach = () => client.send('Target.attachToTarget', { targetId: 'TAB', flatten: true });
    const first = await attach();
    const second = await attach();
    await client.send('Runtime.enable', {}, first.sessionId);
    await client.send('Runtime.enable', {}, second.sessionId);
    const prefix = structuredClone(client.events);
    assert.ok(prefix.some((event) => event.sessionId === second.sessionId));
    await client.send('Target.detachFromTarget', { sessionId: second.sessionId });
    assert.deepEqual(client.events.slice(0, prefix.length), prefix);
    if (detachEvent)
      assert.ok(
        client.events.some(
          (event) =>
            event.method === 'Target.detachedFromTarget' &&
            event.params.sessionId === second.sessionId
        )
      );
    await assert.rejects(
      client.send('Page.getNavigationHistory', {}, second.sessionId),
      /slicc: refused/
    );
    await client.send('Runtime.evaluate', { expression: 'document.title' }, first.sessionId);
    const fresh = await attach();
    assert.equal(fresh.sessionId, second.sessionId);
    await client.send('Runtime.evaluate', { expression: 'document.title' }, fresh.sessionId);
  });
}

test('ordinary physical detach evidence survives an acknowledgement before its event', async (t) => {
  const { fake, client } = await fixture(t, [{ targetId: 'TAB', url: AFTER }], {
    intercept: (message, send) => {
      if (message.method !== 'Target.detachFromTarget') return false;
      send({ id: message.id, result: {} });
      send({
        method: 'Target.detachedFromTarget',
        params: { sessionId: message.params.sessionId },
      });
      return true;
    },
  });
  const { sessionId } = await client.send('Target.attachToTarget', {
    targetId: 'TAB',
    flatten: true,
  });
  await client.send('Target.detachFromTarget', { sessionId });
  await client.send('Target.getTargets');
  assert.ok(
    client.events.some(
      (event) =>
        event.method === 'Target.detachedFromTarget' && event.params.sessionId === sessionId
    )
  );
  const from = fake.calls.length;
  await assert.rejects(client.send('Page.getNavigationHistory', {}, sessionId), /slicc: refused/);
  await assert.rejects(
    client.send('Runtime.evaluate', { expression: 'document.title' }, sessionId),
    /slicc: refused/
  );
  assert.equal(fake.calls.length, from);
});

for (const detachOwn of [false, true]) {
  test(`a pending call is affected only by its detached session, own ${detachOwn}`, async (t) => {
    let other;
    const { fake, client } = await fixture(t, [{ targetId: 'TAB', url: AFTER }], {
      intercept: (message, send) => {
        if (
          message.method === 'Runtime.evaluate' &&
          message.params.expression === 'pendingPromise'
        ) {
          send({
            id: message.id,
            result: { result: { type: 'object', subtype: 'promise', objectId: 'P' } },
          });
          return true;
        }
        if (message.method === 'Runtime.awaitPromise') {
          send({
            method: 'Target.detachedFromTarget',
            params: { sessionId: detachOwn ? message.sessionId : other },
          });
          send({ id: message.id, result: { result: { type: 'string', value: 'own reply' } } });
          return true;
        }
        return false;
      },
    });
    const first = await client.send('Target.attachToTarget', { targetId: 'TAB', flatten: true });
    const second = await client.send('Target.attachToTarget', { targetId: 'TAB', flatten: true });
    other = second.sessionId;
    await client.send('Runtime.enable', {}, first.sessionId);
    await client.send('Runtime.enable', {}, second.sessionId);
    const promise = await client.send(
      'Runtime.evaluate',
      { expression: 'pendingPromise' },
      first.sessionId
    );
    const pending = client.send(
      'Runtime.awaitPromise',
      { promiseObjectId: promise.result.objectId, returnByValue: true },
      first.sessionId
    );
    if (detachOwn) {
      await assert.rejects(pending, /slicc: refused/);
      const from = fake.calls.length;
      await assert.rejects(
        client.send('Page.getNavigationHistory', {}, first.sessionId),
        /slicc: refused/
      );
      assert.equal(fake.calls.length, from);
    } else {
      assert.equal((await pending).result.value, 'own reply');
      await client.send('Runtime.evaluate', { expression: 'document.title' }, first.sessionId);
    }
  });
}

function run(args, home) {
  return new Promise((resolve, reject) => {
    const env = {
      ...process.env,
      HOME: home,
      USERPROFILE: home,
      APPDATA: home,
      XDG_CONFIG_HOME: home,
      XDG_STATE_HOME: home,
    };
    delete env.SLICC_CDP_URL;
    delete env.PLAYWRIGHT_CLI_SESSION;
    const child = spawn(path.resolve('target/debug/playwright-cli'), args, { cwd: home, env });
    let stdout = '';
    let stderr = '';
    const timer = setTimeout(() => {
      child.kill('SIGKILL');
      reject(new Error('CLI timed out'));
    }, 30000);
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
    });
    child.on('error', reject);
    child.on('close', (code) => {
      clearTimeout(timer);
      resolve({ code, stdout, stderr });
    });
  });
}

test('CLI goes back from a sealed document without a runtime evaluation', async (t) => {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-sealed-history-'));
  const fake = await fakeCdp({ tabSessions: true });
  t.after(async () => {
    await fake.close();
    await rm(home, { recursive: true, force: true });
  });
  const tab = errorTab(ERROR, AFTER);
  fake.targets.push(tab);
  const route = await run(['--cdp', fake.url, 'route', AFTER, '--status=204'], home);
  assert.equal(route.code, 0, route.stderr);
  const from = fake.calls.length;
  const back = await run(['--cdp', fake.url, 'go-back', '--tab', tab.targetId], home);
  assert.equal(back.code, 0, back.stderr);
  const calls = fake.calls.slice(from);
  const navigation = calls.find((call) => call.method === 'Page.navigateToHistoryEntry');
  for (const method of ['Runtime.enable', 'Network.enable'])
    assert.ok(
      calls
        .slice(0, calls.indexOf(navigation))
        .some((c) => c.method === method && c.sessionId === navigation.sessionId),
      method
    );
  const armed = calls.findIndex(
    (call) =>
      call.method === 'Fetch.enable' && call.params.patterns?.some((p) => p.urlPattern === AFTER)
  );
  assert.ok(
    armed >= 0 && armed < calls.findIndex((call) => call.method === 'Page.navigateToHistoryEntry')
  );
  assert.ok(
    fake.calls.some(
      (call) => call.method === 'Page.navigateToHistoryEntry' && call.params.entryId === 17
    )
  );
  assert.ok(!fake.calls.some((call) => touching.has(call.method)));
});

test('CLI restores the offline setting on an ordinary history destination, not the sealed source', async (t) => {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-recovery-offline-'));
  const tab = errorTab(ERROR, AFTER);
  const watching = new Set();
  const fake = await fakeCdp({
    tabSessions: true,
    intercept({ method, sessionId, params }, send) {
      if (method === 'Page.enable') watching.add(sessionId);
      if (method === 'Target.detachFromTarget') watching.delete(params.sessionId);
      if (method === 'Page.navigateToHistoryEntry') {
        tab.url = AFTER;
        tab.frame = {
          id: 'FRAME',
          loaderId: 'ORDINARY',
          url: AFTER,
          securityOrigin: new URL(AFTER).origin,
        };
        for (const peer of watching)
          send({ method: 'Page.frameNavigated', sessionId: peer, params: { frame: tab.frame } });
        send({ method: 'Page.loadEventFired', sessionId, params: { timestamp: 1 } });
      }
      return false;
    },
  });
  t.after(async () => {
    await fake.close();
    await rm(home, { recursive: true, force: true });
  });
  fake.targets.push(tab);
  const pw = (...args) => run(['--cdp', fake.url, ...args], home);
  const setting = await pw('network-state-set', 'offline');
  assert.equal(setting.code, 0, setting.stderr);
  const back = await pw('go-back', '--tab', tab.targetId);
  assert.equal(back.code, 0, back.stderr);
  const navigate = fake.calls.findIndex((call) => call.method === 'Page.navigateToHistoryEntry');
  const apply = fake.calls.findIndex(
    (call) => call.method === 'Network.emulateNetworkConditions' && call.params.offline
  );
  assert.ok(navigate >= 0 && apply > navigate);
});

for (const source of ['about:blank', 'about:srcdoc', ''])
  test(`CLI goto from failed-read ${source || 'empty'} arms routes but continues sealed pauses and defers offline`, async (t) => {
    const home = await mkdtemp(path.join(tmpdir(), 'slicc-failed-read-goto-'));
    const tab = { targetId: 'TAB', url: source };
    const pattern = 'https://example.test/*';
    const routed = new Set();
    const offline = [];
    let failedReads = 0;
    const fake = await fakeCdp({
      tabSessions: true,
      pauseNavigation: true,
      intercept({ id, method, params, sessionId }, send) {
        if (method === 'Page.getFrameTree' && tab.url === source) {
          failedReads += 1;
          send({ id, sessionId, error: { code: -32000, message: 'fixture origin read failed' } });
          return true;
        }
        if (method === 'Fetch.enable' && params.patterns?.some((p) => p.urlPattern === pattern))
          routed.add(sessionId);
        const pause = (requestId, url, networkId) =>
          send({
            method: 'Fetch.requestPaused',
            sessionId,
            params: {
              requestId,
              networkId,
              frameId: tab.targetId,
              resourceType: 'Fetch',
              request: { method: 'GET', url, headers: {} },
            },
          });
        if (method === 'Page.navigate' && routed.has(sessionId))
          pause('SOURCE', 'https://example.test/source');
        if (method === 'Network.emulateNetworkConditions' && params.offline) {
          offline.push(tab.url);
          if (routed.has(sessionId)) {
            pause('LATE-NAV', AFTER, `NET-${sessionId}`);
            pause('LOADED', 'https://example.test/loaded', 'NEW-NET');
          }
        }
        return false;
      },
    });
    t.after(async () => {
      await fake.close();
      await rm(home, { recursive: true, force: true });
    });
    fake.targets.push(tab);
    const pw = (...args) => run(['--cdp', fake.url, ...args], home);
    const route = await pw('route', pattern, '--status=200');
    assert.equal(route.code, 0, route.stderr);
    const setting = await pw('network-state-set', 'offline');
    assert.equal(setting.code, 0, setting.stderr);
    const goto = await pw('goto', AFTER, '--tab', tab.targetId);
    assert.equal(goto.code, 0, goto.stderr);
    assert.ok(failedReads > 0);
    assert.equal(tab.url, AFTER);
    assert.deepEqual(offline, [AFTER]);
    const navigation = fake.calls.find((c) => c.method === 'Page.navigate');
    assert.ok(routed.has(navigation.sessionId));
    const action = (id) =>
      fake.calls.filter((c) => c.params?.requestId === id).map((c) => c.method);
    assert.deepEqual(action('SOURCE'), ['Fetch.continueRequest']);
    assert.deepEqual(action(`NAV-${navigation.sessionId}`), ['Fetch.continueRequest']);
    assert.deepEqual(action('LATE-NAV'), ['Fetch.continueRequest']);
    assert.deepEqual(action('LOADED'), ['Fetch.fulfillRequest']);
  });

for (const reported of [ERROR, new URL(VAULT).origin]) {
  test(`CLI fresh connection recovers blocked-hop shape ${reported}`, async (t) => {
    const home = await mkdtemp(path.join(tmpdir(), 'slicc-session-reuse-'));
    const fake = await fakeCdp({ tabSessions: true });
    t.after(async () => {
      await fake.close();
      await rm(home, { recursive: true, force: true });
    });
    const pw = (...args) => run(['--cdp', fake.url, ...args], home);
    assert.equal((await pw('open', 'about:blank')).code, 0);
    Object.assign(fake.targets[0], errorTab(reported), { targetId: fake.targets[0].targetId });
    const after = await pw('goto', AFTER);
    assert.equal(after.code, 0, after.stderr);
    assert.equal((await pw('eval', 'document.title')).code, 0);
    assert.notEqual((await pw('goto', VAULT)).code, 0);
  });
}
