import assert from 'node:assert/strict';
import { mkdirSync, writeFileSync } from 'node:fs';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test, { after } from 'node:test';
import { CFT, executableIn, installBrowser, resolveRelease } from '../../src/browser.js';

const blocked = [];
const realFetch = globalThis.fetch;
globalThis.fetch = async (url) => {
  blocked.push(String(url));
  throw new Error(`blocked fetch ${url}`);
};

const VERSION = '148.0.7778.97';
const PLATFORM = 'linux64';
const STABLE = `${CFT}/last-known-good-versions-with-downloads.json`;
const EXACT = `${CFT}/known-good-versions-with-downloads.json`;
const ZIP = `https://storage.googleapis.com/chrome-for-testing-public/${VERSION}/${PLATFORM}/chrome-${PLATFORM}.zip`;
const PAYLOAD = 'zip';
const scratch = [];

after(async () => {
  globalThis.fetch = realFetch;
  for (const dir of scratch) await rm(dir, { recursive: true, force: true });
  assert.deepEqual(blocked, []);
});

function metadata(url = ZIP) {
  const entry = { version: VERSION, downloads: { chrome: [{ platform: PLATFORM, url }] } };
  return JSON.stringify({ channels: { Stable: entry }, versions: [entry] });
}

function reply(status, { headers = {}, body = 'denied', statusText } = {}) {
  return { status, headers, body, statusText };
}

const ok = (body, headers = {}) => reply(200, { body, headers, statusText: 'OK' });
const limited = (headers = {}) => reply(429, { headers, statusText: 'Too Many Requests' });
const unavailable = (headers = {}) => reply(503, { headers, statusText: 'Service Unavailable' });

function fakeFetch(routes) {
  const calls = [];
  const cancelled = [];
  const impl = async (...args) => {
    const url = String(args[0]);
    calls.push({ url, args });
    const queue = routes[url];
    if (!queue || queue.length === 0) throw new Error(`unexpected request ${url}`);
    const next = queue.shift();
    if (next instanceof Error) throw next;
    const body = new ReadableStream({
      start(controller) {
        if (next.body) controller.enqueue(new TextEncoder().encode(next.body));
        controller.close();
      },
      cancel() {
        cancelled.push(url);
      },
    });
    return new Response(body, {
      status: next.status,
      statusText: next.statusText,
      headers: next.headers,
    });
  };
  const count = (url) => calls.filter((call) => call.url === url).length;
  return { impl, calls, cancelled, count };
}

function recorder() {
  const waits = [];
  return { waits, sleep: async (ms) => void waits.push(ms) };
}

async function root() {
  const dir = await mkdtemp(path.join(tmpdir(), 'slicc-cdp-retry-'));
  scratch.push(dir);
  return dir;
}

async function run(file, args) {
  if (file === 'unzip') {
    const executable = executableIn(args[4], PLATFORM);
    mkdirSync(path.dirname(executable), { recursive: true });
    writeFileSync(executable, '');
    return { stdout: '' };
  }
  if (args[0] === '--version') return { stdout: `Google Chrome for Testing ${VERSION}\n` };
  throw new Error(`unexpected command ${file}`);
}

async function install(routes) {
  const fetch = fakeFetch(routes);
  const clock = recorder();
  const result = installBrowser({
    root: await root(),
    platform: PLATFORM,
    fetch: fetch.impl,
    sleep: clock.sleep,
    run,
  });
  return { fetch, clock, result };
}

const zipHeaders = { 'content-length': String(PAYLOAD.length) };

test('a 429 on the download then a 200 succeeds after the Retry-After seconds', async () => {
  const { fetch, clock, result } = await install({
    [STABLE]: [ok(metadata())],
    [ZIP]: [limited({ 'retry-after': '3' }), ok(PAYLOAD, zipHeaders)],
  });
  const installed = await result;
  assert.equal(installed.installed, true);
  assert.equal(installed.version, VERSION);
  assert.equal(fetch.count(ZIP), 2);
  assert.equal(fetch.count(STABLE), 1);
  assert.deepEqual(clock.waits, [3000]);
  assert.deepEqual(fetch.cancelled, [ZIP]);
});

test('every download attempt, including the retry, keeps redirect error', async () => {
  const { fetch, result } = await install({
    [STABLE]: [ok(metadata())],
    [ZIP]: [limited({ 'retry-after': '1' }), ok(PAYLOAD, zipHeaders)],
  });
  await result;
  const zips = fetch.calls.filter((call) => call.url === ZIP);
  assert.equal(zips.length, 2);
  for (const call of zips) assert.deepEqual(call.args[1], { redirect: 'error' });
});

test('a Retry-After above the cap waits the cap', async () => {
  const { clock, result } = await install({
    [STABLE]: [ok(metadata())],
    [ZIP]: [limited({ 'retry-after': '120' }), ok(PAYLOAD, zipHeaders)],
  });
  await result;
  assert.deepEqual(clock.waits, [10000]);
});

test('a missing or unparsable Retry-After waits the default', async () => {
  const { fetch, clock, result } = await install({
    [STABLE]: [ok(metadata())],
    [ZIP]: [limited(), limited({ 'retry-after': 'soon' }), ok(PAYLOAD, zipHeaders)],
  });
  await result;
  assert.equal(fetch.count(ZIP), 3);
  assert.deepEqual(clock.waits, [2000, 2000]);
});

test('an HTTP-date Retry-After waits until that date', async () => {
  const when = new Date(Date.now() + 5000).toUTCString();
  const { clock, result } = await install({
    [STABLE]: [ok(metadata())],
    [ZIP]: [limited({ 'retry-after': when }), ok(PAYLOAD, zipHeaders)],
  });
  await result;
  assert.equal(clock.waits.length, 1);
  assert.ok(clock.waits[0] > 2000 && clock.waits[0] <= 5000, String(clock.waits[0]));
});

test('a 503 then a 200 succeeds', async () => {
  const { fetch, clock, result } = await install({
    [STABLE]: [ok(metadata())],
    [ZIP]: [unavailable({ 'retry-after': '4' }), ok(PAYLOAD, zipHeaders)],
  });
  assert.equal((await result).installed, true);
  assert.equal(fetch.count(ZIP), 2);
  assert.deepEqual(clock.waits, [4000]);
});

test('three 429s fail with the old message after exactly three requests', async () => {
  const { fetch, clock, result } = await install({
    [STABLE]: [ok(metadata())],
    [ZIP]: [limited(), limited(), limited()],
  });
  await assert.rejects(result, { message: `GET ${ZIP}: 429 Too Many Requests` });
  assert.equal(fetch.count(ZIP), 3);
  assert.deepEqual(clock.waits, [2000, 2000]);
  assert.deepEqual(fetch.cancelled, [ZIP, ZIP, ZIP]);
});

for (const [status, statusText] of [
  [404, 'Not Found'],
  [500, 'Internal Server Error'],
]) {
  test(`a ${status} on the download makes one request and fails as before`, async () => {
    const { fetch, clock, result } = await install({
      [STABLE]: [ok(metadata())],
      [ZIP]: [reply(status, { statusText })],
    });
    await assert.rejects(result, { message: `GET ${ZIP}: ${status} ${statusText}` });
    assert.equal(fetch.count(ZIP), 1);
    assert.deepEqual(clock.waits, []);
    assert.deepEqual(fetch.cancelled, [ZIP]);
  });
}

test('a network error on the download makes one request and fails as before', async () => {
  const { fetch, clock, result } = await install({
    [STABLE]: [ok(metadata())],
    [ZIP]: [new TypeError('fetch failed')],
  });
  await assert.rejects(result, { name: 'TypeError', message: 'fetch failed' });
  assert.equal(fetch.count(ZIP), 1);
  assert.deepEqual(clock.waits, []);
});

test('a size mismatch makes one request and fails as before', async () => {
  const { fetch, clock, result } = await install({
    [STABLE]: [ok(metadata())],
    [ZIP]: [ok(PAYLOAD, { 'content-length': '999' })],
  });
  await assert.rejects(result, { message: `GET ${ZIP}: got 3 bytes, expected 999` });
  assert.equal(fetch.count(ZIP), 1);
  assert.deepEqual(clock.waits, []);
});

test('an untrusted download host makes no request', async () => {
  const evil = 'https://evil.example/chrome.zip';
  const { fetch, clock, result } = await install({ [STABLE]: [ok(metadata(evil))] });
  await assert.rejects(result, /^Error: refusing to download https:\/\/evil\.example\/chrome\.zip/);
  assert.equal(fetch.count(evil), 0);
  assert.deepEqual(clock.waits, []);
});

test('the version metadata retries a 429 the same way', async () => {
  const fetch = fakeFetch({ [STABLE]: [limited({ 'retry-after': '3' }), ok(metadata())] });
  const clock = recorder();
  const release = await resolveRelease({ fetch: fetch.impl, sleep: clock.sleep });
  assert.equal(release.version, VERSION);
  assert.equal(fetch.count(STABLE), 2);
  assert.deepEqual(clock.waits, [3000]);
  for (const call of fetch.calls) assert.equal(call.args.length, 1);
});

test('the version metadata fails with the old message after three 503s', async () => {
  const fetch = fakeFetch({ [EXACT]: [unavailable(), unavailable(), unavailable()] });
  const clock = recorder();
  await assert.rejects(
    resolveRelease({ version: VERSION, fetch: fetch.impl, sleep: clock.sleep }),
    { message: `GET ${EXACT}: 503 Service Unavailable` }
  );
  assert.equal(fetch.count(EXACT), 3);
  assert.deepEqual(clock.waits, [2000, 2000]);
});

test('the version metadata makes one request on a 404 or a network error', async () => {
  for (const failure of [reply(404, { statusText: 'Not Found' }), new TypeError('fetch failed')]) {
    const fetch = fakeFetch({ [STABLE]: [failure] });
    const clock = recorder();
    await assert.rejects(resolveRelease({ fetch: fetch.impl, sleep: clock.sleep }));
    assert.equal(fetch.count(STABLE), 1);
    assert.deepEqual(clock.waits, []);
  }
});
