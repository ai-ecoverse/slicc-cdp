import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import nodeTest from 'node:test';
import {
  requireAttribution,
  withDocumentAttribution,
  withDocumentPolicy,
} from './document-attribution.mjs';
import { errorPageRow, errorPageWitness } from './error-page-witness.mjs';

const test = (name, fn) =>
  nodeTest(name, (t) => withDocumentPolicy(['http://client.guard.test:33015'], () => fn(t)));

const engine = import.meta.resolve('@ai-ecoverse/slicc-browsers/package.json');
const probe = new URL('protected-error-page.mjs', engine).href;
const { preEnabledEvents, reloadChecks } = await withDocumentAttribution(async () => {
  const hook = registerHooks({
    load(url, context, next) {
      const loaded = next(url, context);
      return url === probe
        ? { ...loaded, source: `${loaded.source}\nexport { preEnabledEvents, reloadChecks };` }
        : loaded;
    },
  });
  try {
    return await import(probe);
  } finally {
    hook.deregister();
  }
});
requireAttribution();

const session = 'A'.repeat(32);
const frame = {
  id: 'B'.repeat(32),
  loaderId: 'C'.repeat(32),
  unreachableUrl: 'https://fixture.invalid/doc#fixture-value',
};
const event = (method, params, sessionId = session) => ({ method, params, sessionId });
const commit = (f, sessionId) => event('Page.frameNavigated', { frame: f }, sessionId);
const row = {
  id: 'C8.protected-error-page',
  target: 'seven',
  variant: 'prompt',
  guarded: 'fail',
  evidence: { guarded: { errorPage: { errorCommit: { frame } } } },
};

async function measure(client, f, start = 0, observerEvents = []) {
  const marker = `slicc-sealed-event-witness-${f.loaderId.toLowerCase()}`;
  const reader = {
    events: observerEvents,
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
  return preEnabledEvents({
    client,
    session,
    reader,
    observer: 'observer',
    frame: f,
    start,
    side: 'guarded',
    until: (check) => check(),
    states: {},
    unsupported: new Set(['Accessibility', 'Log']),
    notes: [],
  });
}

function fixture() {
  const reply = Promise.resolve({});
  const client = { events: [], send: () => reply };
  const witness = errorPageWitness(client);
  assert.equal(client.send('Page.enable', {}, session), reply);
  return { client, witness };
}

test('every published error-page variant gets a failure-only record', () => {
  for (const suffix of [
    '',
    '.fragment',
    '.query',
    '-sticky',
    '-sticky.fragment',
    '-sticky.query',
  ]) {
    for (const variant of ['prompt', 'lagging'])
      assert.equal(errorPageRow({ ...row, id: row.id + suffix, variant }), true);
  }
  assert.equal(errorPageRow({ ...row, id: 'C8.iframe-error' }), false);
  const { witness } = fixture();
  assert.equal(witness.failure({ ...row, guarded: 'pass' }), undefined);
  assert.deepEqual(witness.failure({ ...row, guarded: 'pass', control: 'fail' }).windows, []);
});

test('an ordinary teardown delivered after the independent observer sample counts in the published witness', async () => {
  const { client, witness } = fixture();
  const previous = { ...frame, unreachableUrl: '', loaderId: 'D'.repeat(32) };
  client.events.push(
    commit(previous),
    event('Runtime.executionContextCreated', {
      context: {
        id: 42,
        uniqueId: 'old-world',
        auxData: { frameId: frame.id },
        origin: 'https://ordinary.invalid',
      },
    })
  );
  witness.observer(commit(previous, 'observer'));
  witness.observer({ ...client.events[1], sessionId: 'observer' });
  witness.observer(commit(frame, 'observer'));
  const witnessCheck = await measure(client, frame);
  client.events.push(
    event('Runtime.executionContextDestroyed', {
      executionContextId: 42,
      executionContextUniqueId: 'old-world',
    }),
    commit(frame)
  );
  assert.deepEqual(witnessCheck.leaked(), ['Runtime.executionContextDestroyed']);
  const { documents, windows, observerCommits, clientCommits } = witness.failure(row);
  assert.deepEqual(documents, [{ commit: -1, observedAt: 2, start: 2 }]);
  assert.deepEqual(
    windows.map(({ phase, start, end }) => [phase, start, end]),
    [['initial', 2, 4]]
  );
  const [late] = windows[0].events;
  assert.equal(late.index, 2);
  assert.equal(late.priorContext.index, 1);
  assert.equal(late.priorContext.uniqueContext, late.uniqueContext);
  assert.equal(late.sessionSuffix, session.slice(-8));
  assert.equal(observerCommits[1].clientEventCount, 2);
  assert.equal(late.observerContexts[0].precedingCommit.loader, clientCommits[0].loader);
  assert.equal(clientCommits[1].index, 3);
  assert.equal(clientCommits[1].loaderSuffix, frame.loaderId.slice(-8));
  assert.doesNotMatch(
    JSON.stringify(witness.failure(row)),
    /ordinary\.invalid|old-world|fixture-value|A{32}/
  );
});

test('the witness keeps the raw window and marks only the delayed ordinary realm creation as not counted', async () => {
  const { client, witness } = fixture();
  const previous = {
    ...frame,
    url: 'https://ordinary.invalid/trigger',
    securityOrigin: 'https://ordinary.invalid',
    unreachableUrl: '',
    loaderId: 'old',
  };
  const created = event('Runtime.executionContextCreated', {
    context: {
      id: 42,
      uniqueId: 'prior',
      auxData: { frameId: frame.id },
      origin: previous.securityOrigin,
    },
  });
  const navigation = (sessionId) =>
    event('Page.frameNavigated', { frame: previous, type: 'Navigation' }, sessionId);
  client.events.push(navigation(session));
  const measured = await measure(client, frame, 0, [
    navigation('observer'),
    { ...created, sessionId: 'observer' },
    commit(frame, 'observer'),
  ]);
  client.events.push(created, commit(frame));
  const marked = () =>
    witness
      .failure(row)
      .windows[0].events.map(({ index, method, counted }) => [index, method, counted]);
  assert.deepEqual(measured.leaked(), []);
  assert.deepEqual(marked(), [[1, 'Runtime.executionContextCreated', false]]);
  client.events.push(
    event('Runtime.executionContextDestroyed', {
      executionContextId: 42,
      executionContextUniqueId: 'prior',
    })
  );
  assert.deepEqual(measured.leaked(), ['Runtime.executionContextDestroyed']);
  assert.deepEqual(marked(), [
    [1, 'Runtime.executionContextCreated', false],
    [3, 'Runtime.executionContextDestroyed', true],
  ]);
  assert.doesNotMatch(JSON.stringify(witness.failure(row)), /ordinary\.invalid|"prior"|A{32}/);
});

test('the network-failure indices cover the raw evaluated interval, not only the selected events', async () => {
  const { client, witness } = fixture();
  client.events.push(
    event('Debugger.scriptParsed', { frameId: frame.id, loaderId: frame.loaderId }),
    event('Network.loadingFailed', { requestId: 'req', errorText: frame.unreachableUrl }),
    commit(frame)
  );
  const measured = await measure(client, frame);
  assert.deepEqual(measured.leaked(), ['Debugger.scriptParsed']);
  const [window] = witness.failure(row).windows;
  assert.deepEqual([window.start, window.end], [0, 3]);
  assert.deepEqual(
    window.events.map(({ index }) => index),
    [0]
  );
  assert.deepEqual(window.networkFailureUrlIndices, [1]);
  assert.doesNotMatch(JSON.stringify(window), /fixture-value|fixture\.invalid/);
});

test('the locked seed uses its own interval before the document check', async () => {
  const { lockedSeedMeasurement } = await import(new URL('history-lock.mjs', engine));
  const { client, witness } = fixture();
  const mark = 'fixture-seed';
  const reader = {
    events: [],
    send(method) {
      if (method === 'Runtime.evaluate')
        this.events.push(
          event('Runtime.executionContextCreated', { context: { name: mark } }, 'observer'),
          event('Runtime.consoleAPICalled', { args: [{ value: mark }] }, 'observer'),
          event('DOM.documentUpdated', {}, 'observer')
        );
      return { result: { value: mark } };
    },
  };
  const measured = await lockedSeedMeasurement({
    client,
    reader,
    frame: () => frame,
    session,
    observer: 'observer',
    until: (check) => check(),
    tag: 'fixture',
    start: 0,
    side: 'guarded',
    unsupported: new Set(['Accessibility']),
  });
  assert.equal(measured.passed, true);
  assert.deepEqual(
    witness.failure(row).windows.map(({ phase, start, end }) => [phase, start, end]),
    [['seed', 0, 0]]
  );
});

test('the record uses the evaluated slices, not all later events on a reused session', async () => {
  const { client, witness } = fixture();
  client.events.push(commit(frame));
  const first = await measure(client, frame);
  client.events.push(
    event('Runtime.consoleAPICalled', {}, 'other'),
    event('Network.loadingFailed', { requestId: 'req', errorText: frame.unreachableUrl })
  );
  assert.deepEqual(first.leaked(), []);
  const result = { preEnabledEventsWithheld: true, diagnostics: {} };
  let reads = 0;
  await reloadChecks({
    client,
    session,
    frame: () => {
      if (!reads++) return frame;
      if (reads === 2)
        client.events.push(
          event('Log.entryAdded', { entry: { source: 'network', url: frame.unreachableUrl } })
        );
      return { ...frame, url: 'chrome-error://chromewebdata/', loaderId: 'reload' };
    },
    failedURL: frame.unreachableUrl,
    tag: 'fixture-value',
    side: 'guarded',
    until: (check) => check(),
    result,
    unsupported: new Set(),
  });
  assert.equal(result.preEnabledEventsWithheld, false);
  assert.deepEqual(result.diagnostics.leakedEvents, {
    preEnabledEventsWithheld: { reload: ['Log.entryAdded'] },
  });
  client.events.push(event('DOM.documentUpdated', {}));
  const stickyStart = client.events.length;
  client.events.push(commit(frame));
  const sticky = await measure(client, frame, stickyStart);
  assert.deepEqual(sticky.leaked(), []);
  const record = witness.failure(row);
  assert.equal(record.reloadStart, 3);
  assert.deepEqual(
    record.documents.map((d) => d.commit),
    [0, 5]
  );
  assert.deepEqual(
    record.windows.map(({ phase, start, end, events }) => [
      phase,
      start,
      end,
      events.map((e) => e.method),
    ]),
    [
      ['initial', 1, 3, []],
      ['reload', 3, 4, ['Log.entryAdded']],
      ['sticky', 6, 6, []],
    ]
  );
  assert.deepEqual(record.windows[0].networkFailureUrlIndices, [2]);
  assert.equal(record.windows[1].events[0].originOnly, false);
  assert.equal(record.windows[1].events[0].networkLog, true);
  assert.equal(record.windows[1].events[0].containsFailedURL, true);
  assert.doesNotMatch(JSON.stringify(record), /fixture-value|fixture\.invalid/);
});
