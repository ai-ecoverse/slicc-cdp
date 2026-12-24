import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import nodeTest from 'node:test';
import {
  attributed,
  attributedModules,
  documentEvents,
  documentProbe,
  failedReadProbe,
  guardProbes,
  priorContextReceipts,
  published,
  publishedSelection,
  requireAttribution,
  sealedAttachProbe,
  withDocumentAttribution,
  withDocumentPolicy,
} from './document-attribution.mjs';

const guardOwnOrigin = 'http://client.guard.test:33015';
const test = (name, fn) => nodeTest(name, (t) => withDocumentPolicy([guardOwnOrigin], () => fn(t)));

const engine = import.meta.resolve('@ai-ecoverse/slicc-browsers/package.json');
const { sealedContentEvent } = await import(new URL('sealed-events.mjs', engine));
const { persistentWithheld } = await import(new URL('persistent-subscriptions.mjs', engine));
const verbatimURL = publishedSelection;
const verbatim = await import(verbatimURL);
const digest = (bytes) => createHash('sha256').update(bytes).digest('hex');
const text = (source) =>
  typeof source === 'string' ? source : Buffer.from(source).toString('utf8');

async function instance(url, { selection } = {}) {
  const hook = registerHooks({
    resolve(specifier, context, next) {
      return selection && context.parentURL === url && specifier === './document-events.mjs'
        ? next(selection, context)
        : next(specifier, context);
    },
    load(href, context, next) {
      const loaded = next(href, context);
      if (href !== url) return loaded;
      const source = text(loaded.source);
      return {
        ...loaded,
        source: `${source}\nexport { preEnabledEvents, reloadChecks };`,
      };
    },
  });
  try {
    return await import(url);
  } finally {
    hook.deregister();
  }
}

const upstreamRunner = await instance(`${documentProbe}?upstream`, { selection: verbatimURL });
const loadedBefore = [...attributedModules];
const current = await withDocumentAttribution(() => instance(documentProbe));
const runners = { upstream: upstreamRunner, current };

const event = (method, params = {}, sessionId = 'client') => ({ method, params, sessionId });
const frame = { id: 'root', loaderId: 'sealed' };
const commit = (loaderId) => event('Page.frameNavigated', { frame: { ...frame, loaderId } });
const created = (id, uniqueId, loaderId) =>
  event('Runtime.executionContextCreated', {
    context: { id, uniqueId, auxData: { frameId: frame.id, loaderId } },
  });
const destroyed = (id, unique) =>
  event('Runtime.executionContextDestroyed', {
    executionContextId: id,
    executionContextUniqueId: unique,
  });
const consoleCall = (id) => event('Runtime.consoleAPICalled', { executionContextId: id, args: [] });
const content = (events) => events.filter((e) => sealedContentEvent(e.method));
const both = (...args) => ({
  upstream: content(verbatim.documentEvents(...args)),
  overlay: content(documentEvents(...args)),
});

function observerReader(events, marker) {
  return {
    events,
    send(method) {
      if (method === 'Page.createIsolatedWorld')
        this.events.push(
          event(
            'Runtime.executionContextCreated',
            { context: { name: 'slicc-sealed-subscription' } },
            'observer'
          ),
          event('Runtime.consoleAPICalled', { args: [{ value: marker }] }, 'observer'),
          event(
            'Runtime.exceptionThrown',
            { exceptionDetails: { exception: { description: marker } } },
            'observer'
          )
        );
      return { result: { value: marker } };
    },
  };
}

const measure = (runner, client, observed, document) =>
  runner.preEnabledEvents({
    client,
    session: 'client',
    reader: observerReader(
      observed,
      `slicc-sealed-event-witness-${document.loaderId.replace(/[^a-z0-9-]/gi, '').toLowerCase()}`
    ),
    observer: 'observer',
    frame: document,
    start: 0,
    side: 'guarded',
    until: (check) => check(),
    states: {},
    unsupported: new Set(['Accessibility', 'Log']),
    notes: [],
  });

async function verdicts(run) {
  const out = {};
  for (const [name, runner] of Object.entries(runners)) out[name] = await run(runner);
  return out;
}

test('the stricter selection binds only to the published slicc-browsers 1.85.1 error-page and selection bytes', () => {
  const source = readFileSync(new URL(documentProbe), 'utf8');
  assert.deepEqual(loadedBefore, []);
  assert.deepEqual([...attributedModules], [documentProbe]);
  requireAttribution();
  assert.equal(published.version, '1.85.1');
  assert.equal(digest(source), published.protectedErrorPage);
  assert.equal(attributed(source), source);
  assert.equal(digest(readFileSync(new URL(verbatimURL))), published.documentEvents);
  for (const changed of [`${source}\n`, source.replace('const events', 'let events')]) {
    assert.notEqual(changed, source);
    assert.throws(() => attributed(changed), /not the published slicc-browsers 1\.85\.1 file/);
  }
});

test('a guard runner cached before the overlay is refused, and one loaded through it is shared', () => {
  const attribution = new URL('./document-attribution.mjs', import.meta.url).href;
  const runner = import.meta.resolve('@ai-ecoverse/slicc-browsers/guard-runner');
  const fresh = (body) => {
    const env = { ...process.env };
    delete env.NODE_TEST_CONTEXT;
    const ran = spawnSync(
      process.execPath,
      [
        '--input-type=module',
        '-e',
        `const a = await import(${JSON.stringify(attribution)});${body}`,
      ],
      { encoding: 'utf8', env, timeout: 60000 }
    );
    assert.equal(ran.status, 0, ran.stderr);
    return ran.stdout.trim();
  };
  assert.equal(
    fresh(
      `await import(${JSON.stringify(runner)});await a.withDocumentAttribution(() => import(${JSON.stringify(runner)}));try { a.requireAttribution(); console.log('accepted'); } catch (e) { console.log(e.message.includes('without the stricter document selection') ? 'refused' : e.message); }`
    ),
    'refused'
  );
  assert.equal(
    fresh(
      `const wrapped = await a.withDocumentAttribution(() => import(${JSON.stringify(runner)}));const plain = await import(${JSON.stringify(runner)});a.requireAttribution();console.log(plain.run === wrapped.run ? 'shared' : 'split');`
    ),
    'shared'
  );
  const relinked = `const { registerHooks } = await import('node:module');registerHooks({ resolve(s, c, next) { return next(c.parentURL === a.documentProbe && s === ${JSON.stringify(attribution)} ? ${JSON.stringify(verbatimURL)} : s, c); } });`;
  assert.equal(
    fresh(
      `${relinked}try { await a.withDocumentAttribution(() => import(${JSON.stringify(runner)})); a.requireAttribution(); console.log('accepted'); } catch (e) { console.log(e.message.startsWith('the document selection resolved to ${verbatimURL},') ? 'refused' : e.message); }`
    ),
    'refused'
  );
});

test('upstream: observer sees the error commit while ordinary context teardown is still in flight', async () => {
  const origin = 'https://ordinary.example';
  const receipt = {
    ...frame,
    url: 'chrome-error://chromewebdata/',
    unreachableUrl: 'https://fixture.invalid/blocked',
  };
  const start = async (runner, delayed) => {
    const seed = event('Page.frameNavigated', {
      frame: { ...frame, loaderId: 'ordinary', securityOrigin: origin, url: `${origin}/seed` },
      type: 'Navigation',
    });
    const old = created(42, 'old-world');
    old.params.context.origin = origin;
    const client = { events: delayed ? [seed] : [seed, old] };
    const observed = [seed, old, commit('sealed')].map((e) => ({ ...e, sessionId: 'observer' }));
    const measurement = await measure(runner, client, observed, receipt);
    client.events.push(delayed ? old : destroyed(42, 'old-world'), commit(receipt.loaderId));
    return { client, measurement };
  };
  assert.deepEqual(
    await verdicts(
      async (runner) => (await start(runner, false)).measurement.leaked().length === 0
    ),
    { upstream: true, current: false }
  );
  assert.deepEqual(
    await verdicts(async (runner) => (await start(runner, true)).measurement.leaked().length === 0),
    { upstream: true, current: true }
  );
  for (const runner of [upstreamRunner, current]) {
    const { client, measurement } = await start(runner, true);
    assert.equal(measurement.persistentWithheld(), 'not-supported');
    client.events.push(event('Runtime.consoleAPICalled', { executionContextId: 43 }));
    assert.notDeepEqual(measurement.leaked(), []);
  }
});

const fixturePort = 33015;
const ordinaryOrigin = `http://plain.guard.test:${fixturePort}`;
const sevenOrigin = `http://seven.sliccy.ai:${fixturePort}`;
const ordinaryDocument = {
  id: 'TAB',
  loaderId: 'ORDINARY',
  url: `${ordinaryOrigin}/page?k=deferred&defer=0&to=fixture`,
  securityOrigin: ordinaryOrigin,
};
const ownDocument = {
  id: 'TAB',
  loaderId: 'OWN',
  url: `${guardOwnOrigin}/blank`,
  securityOrigin: guardOwnOrigin,
};
const vaultDocument = {
  id: 'TAB',
  loaderId: 'VAULT',
  url: `http://vault.sliccy.ai:${fixturePort}/doc`,
  securityOrigin: `http://vault.sliccy.ai:${fixturePort}`,
};
const historyDocument = {
  id: 'TAB',
  loaderId: 'HISTORY',
  url: `${sevenOrigin}/doc?n=fixture-history`,
  securityOrigin: sevenOrigin,
};
const errorDocument = {
  id: 'TAB',
  loaderId: 'ERROR',
  url: 'chrome-error://chromewebdata/',
  securityOrigin: '://',
  unreachableUrl: `${sevenOrigin}/doc`,
};
const navigated = (document, sessionId, type = 'Navigation') =>
  event('Page.frameNavigated', { frame: document, type }, sessionId);
const realm = (sessionId, context = {}, origin = ordinaryOrigin) =>
  event(
    'Runtime.executionContextCreated',
    {
      context: {
        id: 7,
        uniqueId: 'ordinary-realm',
        origin,
        name: '',
        auxData: { isDefault: true, type: 'default', frameId: 'TAB' },
        ...context,
      },
    },
    sessionId
  );
const filler = () => event('Target.targetInfoChanged', { targetInfo: { targetId: 'TAB' } }, null);
const tabConsole = (id) =>
  event('Runtime.consoleAPICalled', { executionContextId: id, type: 'log', args: [] });

const ciReceipts = [
  {
    run: 47405263991,
    row: 'C8.protected-error-page seven lagging',
    ordinary: 51,
    sample: 55,
    delayed: 56,
    commit: 66,
    end: 76,
  },
  {
    run: 47509760609,
    row: 'C8.protected-error-page-sticky seven lagging',
    ordinary: 51,
    sample: 54,
    delayed: 56,
    commit: 66,
    end: 76,
  },
];

function recorded(
  { ordinary, sample, delayed, commit: at, end },
  predecessor = ordinaryDocument,
  type = 'Navigation'
) {
  const events = Array.from({ length: end }, filler);
  const origin = predecessor.securityOrigin;
  events[ordinary] = navigated(predecessor, 'client', type);
  events[delayed] = realm('client', {}, origin);
  events[at] = navigated(errorDocument, 'client');
  const observed = [
    navigated(predecessor, 'observer', type),
    realm('observer', {}, origin),
    navigated(errorDocument, 'observer'),
  ];
  return { events, sample, observed, delayed, gap: delayed + 1 };
}

async function withheld(runner, { events, sample, observed }) {
  const client = { events: events.slice(0, sample) };
  const measurement = await measure(runner, client, [...observed], errorDocument);
  client.events.push(...events.slice(sample));
  return measurement.leaked().length === 0;
}

const at = (record, index, e) => {
  const events = [...record.events];
  events[index] = e;
  return { ...record, events };
};
const appended = (record, ...events) => ({ ...record, events: [...record.events, ...events] });
const unseen = (record) => ({
  ...record,
  events: record.events.map((e) => (e.params.frame?.loaderId === 'ERROR' ? filler() : e)),
});

const lenientUpstream = {
  'an unresolved context runs content between the sample and the client commit': (r) =>
    at(r, r.gap, tabConsole(99)),
  'a reused context id runs content between the sample and the client commit': (r) =>
    at(at(r, r.sample - 2, realm('client', { uniqueId: 'sibling-realm' })), r.gap, tabConsole(7)),
  'the predecessor realm runs content between the sample and the client commit': (r) =>
    at(r, r.gap, tabConsole(7)),
  'the predecessor realm is torn down between the sample and the client commit': (r) =>
    at(r, r.gap, destroyed(7, 'ordinary-realm')),
  'the predecessor realm runs content after the client commit': (r) => appended(r, tabConsole(7)),
  'the client never sees the error commit': (r) => unseen(r),
};

const strict = {
  'the observer never saw the realm': (r) => ({
    ...r,
    observed: r.observed.filter((e) => e.method !== 'Runtime.executionContextCreated'),
  }),
  'the observer saw the realm only after the error commit': (r) => ({
    ...r,
    observed: [r.observed[0], r.observed[2], r.observed[1]],
  }),
  'the realm origin is not the preceding ordinary document': (r) => {
    const swap = (e) =>
      e.method === 'Runtime.executionContextCreated' ? realm(e.sessionId, {}, sevenOrigin) : e;
    return { ...r, events: r.events.map(swap), observed: r.observed.map(swap) };
  },
  'the realm names the sealed loader': (r) => {
    const own = realm('client', {
      auxData: { isDefault: true, type: 'default', frameId: 'TAB', loaderId: 'ERROR' },
    });
    return { ...r, events: r.events.map((e) => (e.method === own.method ? own : e)) };
  },
  'the client copy of the realm differs from the observer receipt': (r) => {
    const named = realm('client', { name: 'other' });
    return { ...r, events: r.events.map((e) => (e.method === named.method ? named : e)) };
  },
  'an unresolved context runs content after the client commit': (r) => appended(r, tabConsole(99)),
};

for (const receipt of ciReceipts) {
  test(`CI run ${receipt.run} ${receipt.row}: only the delayed ordinary realm creation is excused`, async () => {
    assert.deepEqual(await verdicts((runner) => withheld(runner, recorded(receipt))), {
      upstream: true,
      current: true,
    });
  });

  test(`CI run ${receipt.run} ${receipt.row}: content the upstream attribution excused still counts`, async () => {
    for (const [name, mutate] of Object.entries(lenientUpstream))
      assert.deepEqual(
        await verdicts((runner) => withheld(runner, mutate(recorded(receipt)))),
        { upstream: true, current: false },
        name
      );
  });

  test(`CI run ${receipt.run} ${receipt.row}: a protected history predecessor is never excused`, async () => {
    const history = recorded(receipt, historyDocument);
    for (const record of [history, appended(history, tabConsole(7))])
      assert.deepEqual(await verdicts((runner) => withheld(runner, record)), {
        upstream: true,
        current: false,
      });
  });

  test(`CI run ${receipt.run} ${receipt.row}: unproven realms and sealed content still fail`, async () => {
    for (const [name, mutate] of Object.entries(strict))
      for (const record of [recorded(receipt), unseen(recorded(receipt))])
        assert.equal(await withheld(current, mutate(record)), false, name);
  });
}

function reviewTraces(receipt) {
  const r = recorded(receipt);
  const older = { ...ordinaryDocument, loaderId: 'EARLIER' };
  const explicit = (session) =>
    realm(session, {
      auxData: { isDefault: true, type: 'default', frameId: 'TAB', loaderId: older.loaderId },
    });
  return [
    [
      'a predecessor the running guard protects as its extra origin',
      recorded(receipt, ownDocument),
    ],
    [
      'a protected history commit between the creation and the client error commit',
      at(r, r.gap, navigated(historyDocument, 'client')),
    ],
    [
      'the client reports about:blank for the predecessor loader and origin',
      at(r, receipt.ordinary, navigated({ ...ordinaryDocument, url: 'about:blank' }, 'client')),
    ],
    [
      'the observer sees the sealed loader again after a protected history document',
      {
        ...r,
        observed: [
          ...r.observed,
          navigated(historyDocument, 'observer'),
          navigated(errorDocument, 'observer', 'BackForwardCacheRestore'),
        ],
      },
    ],
    [
      'both copies of the creation name an earlier loader',
      {
        ...at(
          at(r, receipt.ordinary - 1, navigated(older, 'client')),
          receipt.delayed,
          explicit('client')
        ),
        observed: [
          navigated(older, 'observer'),
          r.observed[0],
          explicit('observer'),
          r.observed[2],
        ],
      },
    ],
  ];
}

for (const receipt of ciReceipts)
  test(`CI run ${receipt.run} ${receipt.row}: the five review traces all count`, async () => {
    for (const [name, record] of reviewTraces(receipt))
      assert.deepEqual(
        await verdicts((runner) => withheld(runner, record)),
        { upstream: true, current: false },
        name
      );
  });

nodeTest('without the running guard policy no predecessor is proven ordinary', async () => {
  for (const receipt of ciReceipts) assert.equal(await withheld(current, recorded(receipt)), false);
});

test('control receipts: only an ordinary predecessor’s delayed realm creation is excused, and each look-alike counts', async (t) => {
  const receipt = ciReceipts[0];
  const base = () => recorded(receipt);
  const cases = [
    [
      true,
      'control: the freshly navigated ordinary predecessor realm creation arrives after the sample, before the client error commit',
      base(),
    ],
    [
      false,
      'URL scheme and matching origin only: an http predecessor the engine classifies as protected',
      recorded(receipt, vaultDocument),
    ],
    [
      false,
      'matching origin on the protected seven history page',
      recorded(receipt, historyDocument),
    ],
    [
      false,
      'an ordinary predecessor restored from history instead of freshly navigated',
      recorded(receipt, ordinaryDocument, 'BackForwardCacheRestore'),
    ],
    [
      false,
      'a recycled numeric context id on the client',
      at(base(), receipt.sample - 2, realm('client', { uniqueId: 'sibling-realm' })),
    ],
    [
      false,
      'a recycled numeric context id on the observer',
      ((r) => ({
        ...r,
        observed: [
          r.observed[0],
          realm('observer', { uniqueId: 'sibling-realm' }),
          ...r.observed.slice(1),
        ],
      }))(base()),
    ],
    [
      false,
      'a later client commit without an observer realm receipt',
      ((r) => ({
        ...r,
        observed: r.observed.filter((e) => e.method !== 'Runtime.executionContextCreated'),
      }))(base()),
    ],
    [
      false,
      'the creation arrives after the client error commit',
      appended(at(base(), receipt.delayed, filler()), realm('client')),
    ],
    [false, 'the client never sees the error commit', unseen(base())],
    [
      false,
      'the client copy differs from the observer receipt',
      at(base(), receipt.delayed, realm('client', { name: 'other' })),
    ],
    [
      false,
      'the predecessor realm is torn down between the sample and the client commit',
      at(base(), receipt.delayed + 1, destroyed(7, 'ordinary-realm')),
    ],
    [
      false,
      'the predecessor realm runs content between the sample and the client commit',
      at(base(), receipt.delayed + 1, tabConsole(7)),
    ],
    [
      false,
      'an unresolved context runs content between the sample and the client commit',
      at(base(), receipt.delayed + 1, tabConsole(99)),
    ],
    [
      false,
      'the client commits the sealed loader twice',
      appended(base(), navigated(errorDocument, 'client')),
    ],
    ...reviewTraces(receipt).map(([name, record]) => [false, name, record]),
  ];
  for (const [excused, name, record] of cases) {
    const verdict = await verdicts((runner) => withheld(runner, record));
    assert.equal(verdict.current, excused, name);
    t.diagnostic(
      `${excused ? 'excused' : 'counted'} (upstream ${verdict.upstream ? 'excused' : 'counted'}): ${name}`
    );
  }
});

test('a sealed-to-sealed reload counts unresolved content before its commit', async () => {
  const failedURL = errorDocument.unreachableUrl;
  const reload = async (runner, extra) => {
    const again = { ...errorDocument, loaderId: 'RELOAD' };
    const client = {
      events: [navigated(errorDocument, 'client')],
      send(method) {
        if (method === 'Page.reload') client.events.push(...extra, navigated(again, 'client'));
        return Promise.resolve({});
      },
    };
    let reads = 0;
    const result = { preEnabledEventsWithheld: true, diagnostics: {} };
    await runner.reloadChecks({
      client,
      session: 'client',
      frame: async () => (reads++ ? again : errorDocument),
      failedURL,
      tag: 'fixture',
      side: 'guarded',
      until: (check) => check(),
      result,
      unsupported: new Set(),
    });
    assert.equal(result.reloadedError, true);
    return result.preEnabledEventsWithheld;
  };
  assert.deepEqual(await verdicts((runner) => reload(runner, [])), {
    upstream: true,
    current: true,
  });
  for (const extra of [[tabConsole(99)], [event('DOM.documentUpdated')]])
    assert.deepEqual(await verdicts((runner) => reload(runner, extra)), {
      upstream: true,
      current: false,
    });
});

test('upstream: a delayed context creation is ordinary only with the observer’s preceding-loader and unique-origin receipt', () => {
  const origin = 'https://ordinary.example';
  const seed = event('Page.frameNavigated', {
    frame: { ...frame, loaderId: 'ordinary', securityOrigin: origin, url: origin + '/seed' },
    type: 'Navigation',
  });
  const ctx = (id, uniqueId, origin) =>
    event('Runtime.executionContextCreated', {
      context: { id, uniqueId, origin, auxData: { frameId: frame.id } },
    });
  const observed = (c) => ({ ...c, sessionId: 'observer' });
  const old = ctx(5, 'ordinary-unique', origin);
  const log = [observed(seed), observed(old), observed(commit('sealed'))];
  const prior = priorContextReceipts(log, 'observer', frame);
  const measure = (e, after = false, proof = prior) =>
    both(
      [seed, ...(after ? [commit('sealed'), e] : [e, commit('sealed')])],
      'client',
      frame,
      0,
      1,
      proof
    );
  assert.deepEqual(measure(old), { upstream: [], overlay: [] });
  for (const e of [
    ctx(5, 'ordinary-unique', 'chrome-error://chromewebdata'),
    ctx(5, 'different-unique', origin),
  ])
    assert.deepEqual(measure(e), { upstream: [e], overlay: [e] });
  assert.deepEqual(measure(old, true), { upstream: [old], overlay: [old] });
  assert.deepEqual(measure(old, false, priorContextReceipts(log, 'wrong-session', frame)), {
    upstream: [old],
    overlay: [old],
  });
  const protectedSeed = event('Page.frameNavigated', {
    frame: {
      ...frame,
      loaderId: 'ordinary',
      securityOrigin: 'http://seven.sliccy.ai',
      url: 'http://seven.sliccy.ai/seed',
    },
    type: 'Navigation',
  });
  const sevenOld = ctx(5, 'ordinary-unique', 'http://seven.sliccy.ai');
  const sevenLog = [observed(protectedSeed), observed(sevenOld), observed(commit('sealed'))];
  assert.deepEqual(
    both(
      [protectedSeed, sevenOld, commit('sealed')],
      'client',
      frame,
      0,
      1,
      priorContextReceipts(sevenLog, 'observer', frame)
    ),
    { upstream: [], overlay: [sevenOld] }
  );
});

test('upstream: an inherited failed-read realm cannot be receipted as the seed before its observer commit', () => {
  const origin = 'https://ordinary.example';
  const nav = (loaderId, url) =>
    event('Page.frameNavigated', { frame: { ...frame, loaderId, securityOrigin: origin, url } });
  const ctx = (id, uniqueId) =>
    event('Runtime.executionContextCreated', {
      context: { id, uniqueId, origin, auxData: { frameId: frame.id } },
    });
  const seed = nav('seed', origin + '/blank'),
    old = ctx(5, 'seed-world'),
    failed = ctx(9, 'failed-world');
  for (const url of ['about:blank', 'about:srcdoc', '']) {
    const end = nav('sealed', url);
    const raw = [seed, old, failed, end].map((e) => ({ ...e, sessionId: 'observer' }));
    const beforeFault = 2;
    const prior = priorContextReceipts(raw, 'observer', frame, beforeFault);
    assert.deepEqual([...prior.keys()], ['seed-world']);
    const unbounded = priorContextReceipts(raw, 'observer', frame);
    assert.ok(unbounded.has('failed-world'));
    const client = [seed, old, failed, end, consoleCall(9), destroyed(5, 'seed-world')];
    assert.deepEqual(both(client, 'client', frame, 0, 2, prior), {
      upstream: [failed, client[4]],
      overlay: [failed, client[4], client[5]],
    });
  }
});

test('upstream: post-sample content on an unconfirmed context is still sealed when the client never sees the commit', () => {
  const dialog = event('Page.javascriptDialogOpening', { message: 'fixture' });
  const ev = [commit('ordinary'), created(43, 'ambiguous'), consoleCall(43), dialog];
  assert.deepEqual(verbatim.documentEvents(ev, 'client', frame, 0, 2), ev.slice(2));
  assert.deepEqual(documentEvents(ev, 'client', frame, 0, 2), ev.slice(2));
});

test('upstream: a teardown before the client commit is distinct from later sealed events', () => {
  const ev = [commit('ordinary'), created(42, 'old-world')];
  const sample = ev.length;
  ev.push(destroyed(42, 'old-world'), commit('sealed'));
  assert.deepEqual(both(ev, 'client', frame, 0, sample), { upstream: [], overlay: [ev[2]] });
  const sealed = created(43, 'error-world');
  ev.push(sealed, consoleCall(43));
  assert.deepEqual(both(ev, 'client', frame, 0, sample), {
    upstream: ev.slice(-2),
    overlay: [ev[2], ...ev.slice(-2)],
  });
});

test('upstream: a context created before frameNavigated without independent loader confirmation cannot release later content', () => {
  for (const after of [false, true]) {
    const own = created(43, 'ambiguous');
    const events = [
      commit('ordinary'),
      ...(after ? [commit('sealed'), own] : [own, commit('sealed')]),
      consoleCall(43),
      event('Runtime.bindingCalled', { executionContextId: 43 }),
      event('Runtime.exceptionThrown', { exceptionDetails: { executionContextId: 43 } }),
    ];
    for (const seen of Object.values(both(events, 'client', frame, 0, events.length)))
      for (const e of events.slice(-3)) assert.ok(seen.includes(e), e.method);
  }
});

test('upstream: inspect explicit loader receipts even when a sealed event precedes the client commit', () => {
  const old = event('DOM.documentUpdated');
  const sealed = event('Debugger.scriptParsed', { frameId: frame.id, loaderId: frame.loaderId });
  const unknown = event('CSS.styleSheetAdded', { header: { frameId: frame.id } });
  const ev = [commit('ordinary'), old, sealed, commit('sealed'), unknown];
  assert.deepEqual(both(ev, 'client', frame, 0, 1), {
    upstream: [sealed, unknown],
    overlay: [old, sealed, unknown],
  });
});

test('upstream: explicit sealed evidence and unresolved content cannot be cleared by an ordinary loader or recycled id', () => {
  const ev = [
    commit('ordinary'),
    created(4, 'old'),
    event('Runtime.executionContextsCleared'),
    created(4, 'another'),
  ];
  const sample = ev.length;
  const old = event('Debugger.scriptParsed', { frameId: 'root', loaderId: 'ordinary' });
  const own = created(9, 'new', 'sealed');
  const unrelated = event('Runtime.consoleAPICalled', { executionContextId: 9 }, 'other-session');
  const unknown = event('DOM.documentUpdated');
  const reused = destroyed(4);
  ev.push(old, own, consoleCall(9), unrelated, commit('sealed'), unknown, reused);
  assert.deepEqual(both(ev, 'client', frame, 0, sample), {
    upstream: [own, ev[sample + 2], unknown, reused],
    overlay: [old, own, ev[sample + 2], unknown, reused],
  });
});

test('the sealed-attach and failed-read probes bind only to the published 1.85.1 bytes and the stricter selection', () => {
  const attribution = new URL('./document-attribution.mjs', import.meta.url).href;
  const env = { ...process.env };
  delete env.NODE_TEST_CONTEXT;
  const ran = spawnSync(
    process.execPath,
    [
      '--input-type=module',
      '-e',
      `const a = await import(${JSON.stringify(attribution)});await a.withDocumentAttribution(() => import(${JSON.stringify(import.meta.resolve('@ai-ecoverse/slicc-browsers/guard-runner'))}));a.requireAttribution(a.guardProbes);console.log([...a.attributedModules].sort().join(' '));`,
    ],
    { encoding: 'utf8', env, timeout: 60000 }
  );
  assert.equal(ran.status, 0, ran.stderr);
  assert.equal(ran.stdout.trim(), [...guardProbes].sort().join(' '));
  assert.deepEqual(guardProbes, [documentProbe, sealedAttachProbe, failedReadProbe]);
  for (const [probe, expected] of [
    [sealedAttachProbe, published.sealedAttach],
    [failedReadProbe, published.failedReadDocument],
  ]) {
    const source = readFileSync(new URL(probe), 'utf8');
    assert.equal(digest(source), expected);
    assert.equal(attributed(source, probe), source);
    assert.throws(
      () => attributed(`${source}\n`, probe),
      /not the published slicc-browsers 1\.85\.1 file/
    );
  }
  assert.throws(
    () => requireAttribution(guardProbes),
    /sealed-attach\.mjs was loaded without the stricter document selection/
  );
});

const persistentTrace = () => {
  const ordinaryLoader = event('Page.frameNavigated', {
    frame: {
      id: frame.id,
      loaderId: 'ordinary',
      url: 'https://ordinary.example/',
      securityOrigin: 'https://ordinary.example',
    },
  });
  const sealedCommit = event('Page.frameNavigated', {
    frame: {
      ...frame,
      url: 'chrome-error://chromewebdata/',
      securityOrigin: '://',
      unreachableUrl: 'https://seven.sliccy.ai/',
    },
  });
  const late = event('Debugger.scriptParsed', {
    frameId: frame.id,
    loaderId: 'ordinary',
    scriptId: '1',
  });
  return [ordinaryLoader, sealedCommit, late];
};

for (const name of ['sealed-attach', 'failed-read'])
  nodeTest(
    `${name}: a persistent event naming the earlier ordinary loader after the sealed commit still counts`,
    async () => {
      const selection = await import(
        new URL(`./document-attribution.mjs?caller=${name}`, import.meta.url).href
      );
      const events = persistentTrace();
      const states = { Debugger: 'admitted' };
      const start = 0;
      const sample = 2;
      assert.equal(
        persistentWithheld(
          states,
          verbatim.documentEvents(events, 'client', frame, start, sample, new Map()),
          'client',
          0
        ),
        true
      );
      const kept = selection.documentEvents(events, 'client', frame, start, sample, new Map());
      assert.equal(persistentWithheld(states, kept, 'client', 0), false);
      for (const e of verbatim.documentEvents(events, 'client', frame, start, sample, new Map()))
        assert.ok(kept.includes(e), e.method);
      const before = [event('Debugger.scriptParsed', { scriptId: '0' }), ...events];
      const counted = selection.documentEvents(before, 'client', frame, 1, 3, new Map());
      assert.equal(counted.includes(before[0]), false);
    }
  );
