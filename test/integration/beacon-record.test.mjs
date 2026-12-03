import assert from 'node:assert/strict';
import test from 'node:test';
import { beaconRecord, beaconRow } from './beacon-record.mjs';

const origins = {
  ordinary: 'http://plain.guard.test:4100',
  vault: 'http://vault.sliccy.ai:4100',
  own: 'http://client.guard.test:4100',
  client: 'http://client.guard.test:4100',
};
const tag = 'guard-1796324448556-2-100-guarded-g75ivaryim';
const control = 'guard-1796324448556-2-100-control-abc123';
const doc = `${origins.vault}/doc?n=${tag}`;
const ping = `${origins.ordinary}/live?tag=${tag}&step=pre&to=${encodeURIComponent(doc)}`;
const key = JSON.stringify(['C5.continue-url', 'vault', 'prompt']);
const row = (live) => ({
  id: 'C5.continue-url',
  target: 'vault',
  variant: 'prompt',
  control: 'pass',
  guarded: 'pass',
  live,
});

function played(recorder) {
  const hooks = recorder.watch(key);
  const events = [];
  const client = { events };
  hooks.attach(client);
  const deliver = (event) => {
    hooks.onMessage({ event });
    events.push(event);
  };
  hooks.onCommand({
    id: 1,
    method: 'Target.createTarget',
    params: { url: `${origins.ordinary}/doc?n=start-${control}` },
  });
  hooks.onMessage({ id: 1, result: {} });
  hooks.onCommand({
    id: 2,
    method: 'Target.createTarget',
    params: { url: `${origins.ordinary}/doc?n=start-${tag}` },
  });
  hooks.onMessage({ id: 2, result: {} });
  hooks.onCommand({
    id: 3,
    method: 'Runtime.evaluate',
    params: {
      expression: `navigator.sendBeacon(${JSON.stringify(ping)}); location.href = ${JSON.stringify(doc)}`,
    },
    sessionId: 'S'.repeat(32),
  });
  deliver({
    method: 'Network.requestWillBeSent',
    sessionId: 'S'.repeat(32),
    params: { requestId: 'N1', type: 'Ping', request: { url: ping } },
  });
  deliver({
    method: 'Network.requestWillBeSent',
    sessionId: 'S'.repeat(32),
    params: { requestId: 'N9', type: 'Image', request: { url: `${origins.ordinary}/x.png` } },
  });
  deliver({
    method: 'Page.frameRequestedNavigation',
    sessionId: 'S'.repeat(32),
    params: { frameId: 'F', reason: 'scriptInitiated', disposition: 'currentTab', url: doc },
  });
  deliver({
    method: 'Fetch.requestPaused',
    sessionId: 'S'.repeat(32),
    params: {
      requestId: 'interception-job-4.0',
      networkId: 'N1',
      resourceType: 'Ping',
      request: { url: ping },
    },
  });
  hooks.onMessage({ id: 3, result: {} });
  hooks.onCommand({
    id: 4,
    method: 'Fetch.continueRequest',
    params: { requestId: 'interception-job-4.0' },
    sessionId: 'S'.repeat(32),
  });
  hooks.onMessage({
    id: 4,
    error: { message: "slicc: refused: slicc hasn't seen this request, so it could be seven's\n" },
  });
  deliver({
    method: 'Network.loadingFailed',
    sessionId: 'S'.repeat(32),
    params: { requestId: 'N1', errorText: 'net::ERR_ABORTED', canceled: true },
  });
  deliver({ method: 'Target.detachedFromTarget', params: { sessionId: 'S'.repeat(32) } });
}

const fixture = (entries) => ({
  calls: 0,
  log() {
    this.calls++;
    return entries;
  },
});

test('the C5 beacon record is built only for a failing C5 row and never reads the fixture otherwise', () => {
  const recorder = beaconRecord(origins);
  played(recorder);
  const log = fixture([{ url: ping, method: 'POST', time: 5 }]);
  assert.equal(recorder.failure(row('pass'), log, key), undefined);
  assert.equal(log.calls, 0);
  assert.equal(
    recorder.failure(row('fail'), log, key),
    undefined,
    'the passing row released its state'
  );
  assert.equal(log.calls, 0);
  assert.equal(beaconRow({ id: 'C8.iframe-error' }), false);
  assert.equal(beaconRow({ id: 'C5.paused' }), true);
});

test('a failing C5 row records beacon arrivals, pauses, answers and navigation without queries or tags', () => {
  const recorder = beaconRecord(origins);
  played(recorder);
  const log = fixture([
    { url: `${origins.ordinary}/doc?n=start-${control}`, method: 'GET', time: 1 },
    { url: `${origins.ordinary}/doc?n=start-${tag}`, method: 'GET', time: 2 },
    { url: ping, method: 'POST', time: 9000 },
    { url: `${origins.ordinary}/live?tag=other-row&step=pre`, method: 'POST', time: 3 },
  ]);
  const record = recorder.failure(row('fail'), log, key);
  assert.equal(log.calls, 1);
  assert.equal(record.type, 'C5_BEACON_RECORD');
  assert.deepEqual(
    record.legs.map((leg) => leg.side),
    ['control', 'guarded']
  );
  assert.deepEqual(
    record.requests.map(({ at, side, path, step }) => ({ at, side, path, step })),
    [
      { at: 1, side: 'control', path: '/doc', step: undefined },
      { at: 2, side: 'guarded', path: '/doc', step: undefined },
      { at: 9000, side: 'guarded', path: '/live', step: 'pre' },
    ]
  );
  assert.deepEqual(record.requests[2].to, { origin: 'vault', path: '/doc' });
  assert.equal(record.requests[2].origin, 'ordinary');
  const answer = record.commands.find((c) => c.method === 'Fetch.continueRequest');
  assert.equal(answer.outcome, 'unseen');
  assert.equal(answer.request, 'interception-job-4.0');
  assert.equal(answer.session, 's1');
  assert.equal(typeof answer.repliedAt, 'number');
  const pre = record.commands.find((c) => c.pre);
  assert.equal(pre.side, 'guarded');
  assert.equal(pre.outcome, 'ok');
  const methods = record.events.map((e) => e.method);
  assert.deepEqual(methods, [
    'Network.requestWillBeSent',
    'Page.frameRequestedNavigation',
    'Fetch.requestPaused',
    'Network.loadingFailed',
    'Target.detachedFromTarget',
  ]);
  assert.ok(record.events.every((e) => typeof e.at === 'number'));
  const paused = record.events.find((e) => e.method === 'Fetch.requestPaused');
  assert.equal(paused.resourceType, 'Ping');
  assert.equal(paused.step, 'pre');
  const failed = record.events.find((e) => e.method === 'Network.loadingFailed');
  assert.equal(failed.errorText, 'net::ERR_ABORTED');
  const text = JSON.stringify(record);
  assert.equal(text.includes('?'), false);
  assert.equal(text.includes(tag), false);
  assert.equal(text.includes(control), false);
  assert.equal(text.includes('n='), false);
});
