import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { before } from 'node:test';
import { launchBrowser } from './browser.mjs';
import { chromeSkipReason, chromeTest as test } from './chrome-policy.mjs';
import { guarded, observer } from './guard-client.mjs';

before(() => {
  if (chromeSkipReason()) return;
  execFileSync(
    'cargo',
    ['build', '--locked', '-p', 'slicc-cdp-client', '--example', 'guard_bridge'],
    { stdio: 'inherit' }
  );
});

const COMPARED = new Set(['page', 'tab', 'browser']);
const settle = () => new Promise((resolve) => setTimeout(resolve, 1500));

function created(client, from) {
  return new Set(
    client.events
      .slice(from)
      .filter(
        (event) =>
          event.method === 'Target.targetCreated' &&
          !event.sessionId &&
          COMPARED.has(event.params?.targetInfo?.type)
      )
      .map((event) => `${event.params.targetInfo.type}:${event.params.targetInfo.targetId}`)
  );
}

async function both(clients, params) {
  const marks = clients.map((client) => client.events.length);
  const results = [];
  for (const client of clients)
    results.push(
      await client.send('Target.setDiscoverTargets', params).then(
        () => ({ ok: true }),
        (error) => ({ ok: false, message: error.message })
      )
    );
  await settle();
  return { marks, results };
}

async function opened(raw) {
  const { targetId } = await raw.send('Target.createTarget', { url: 'about:blank' });
  await settle();
  return targetId;
}

function same(clients, marks, label) {
  const [guardedSet, referenceSet] = clients.map((client, index) => created(client, marks[index]));
  assert.deepEqual([...guardedSet].sort(), [...referenceSet].sort(), label);
  return guardedSet;
}

test('Chrome: per-client target discovery settings match a direct browser connection', {
  timeout: 180000,
}, async (t) => {
  let browser;
  let client;
  t.after(async () => {
    await client?.close();
    await browser?.close();
  });
  browser = await launchBrowser([]);
  const raw = await observer(browser.wsUrl);
  const reference = await observer(browser.wsUrl);
  client = await guarded(browser.wsUrl, 'https://fixture-protected.invalid', {
    variant: 'prompt',
    detachDelay: 0,
  });
  const clients = [client, reference];
  await opened(raw);

  let step = await both(clients, { discover: true, filter: [{ type: 'page' }] });
  assert.deepEqual(step.results, [{ ok: true }, { ok: true }]);
  const replayed = same(clients, step.marks, 'turning discovery on reports the existing pages');
  assert.ok(replayed.size > 0, 'at least one page is reported');
  assert.ok(
    [...replayed].every((entry) => entry.startsWith('page:')),
    'a page filter reports pages only'
  );

  let marks = clients.map((item) => item.events.length);
  const second = await opened(raw);
  assert.ok(same(clients, marks, 'a new page is reported').has(`page:${second}`));

  step = await both(clients, { discover: false });
  assert.deepEqual(step.results, [{ ok: true }, { ok: true }]);
  marks = clients.map((item) => item.events.length);
  const third = await opened(raw);
  assert.equal(same(clients, marks, 'discovery off reports nothing').size, 0);

  step = await both(clients, { discover: true });
  assert.ok(
    same(clients, step.marks, 'turning discovery on again reports what was missed').has(
      `page:${third}`
    )
  );

  step = await both(clients, { discover: false, filter: [{ type: 'page' }] });
  assert.equal(step.results[0].ok, false);
  assert.equal(step.results[1].ok, false);
  assert.match(step.results[0].message, /Filter should not be present with `discover` is off/);
  assert.match(step.results[1].message, /Filter should not be present with `discover` is off/);

  step = await both(clients, { discover: true, filter: [{}] });
  assert.deepEqual(step.results, [{ ok: true }, { ok: true }]);
  const widened = same(clients, step.marks, 'an unfiltered request reports the remaining types');
  assert.ok(
    [...widened].some((entry) => entry.startsWith('tab:')),
    'an unfiltered request reports tab targets'
  );
});
