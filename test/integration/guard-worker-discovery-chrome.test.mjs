import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createServer } from 'node:http';
import { before } from 'node:test';
import { launchBrowser } from './browser.mjs';
import { chromeSkipReason, chromeTest } from './chrome-policy.mjs';
import { guarded, observer } from './guard-client.mjs';

before(() => {
  if (!chromeSkipReason())
    execFileSync('cargo', [
      'build',
      '--locked',
      '-p',
      'slicc-cdp-client',
      '--example',
      'guard_bridge',
    ]);
});

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const PAGE = `<!doctype html><title>worker host</title><script>
const query = new URLSearchParams(location.search);
const spawn = () => {
  const kind = query.get('spawn');
  const source = kind === 'same' ? '/worker.js'
    : kind === 'data' ? 'data:text/javascript,setInterval(()=>{},1000)'
    : URL.createObjectURL(new Blob(['setInterval(()=>{},1000)'], { type: 'text/javascript' }));
  self.held = new Worker(source);
};
const frame = query.get('frame');
if (frame) {
  const element = document.createElement('iframe');
  element.src = frame;
  document.documentElement.append(element);
}
addEventListener('message', (event) => { if (event.data === 'start') spawn(); });
self.start = () => { if (frame) frames[0].postMessage('start', '*'); else spawn(); return true; };
</script>`;

function serve() {
  const server = createServer((request, response) => {
    const path = new URL(request.url, 'http://host').pathname;
    const script = path === '/worker.js';
    response.writeHead(200, {
      'cache-control': 'no-store',
      'content-type': script ? 'text/javascript' : 'text/html',
    });
    response.end(script ? 'setInterval(() => {}, 1000)' : PAGE);
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      resolve({
        port: server.address().port,
        close: () => {
          server.closeAllConnections();
          server.close();
        },
      });
    });
  });
}

const CASES = [
  { creator: 'ordinary', script: 'same', watch: 'announced', auto: 'announced' },
  { creator: 'ordinary', script: 'data', watch: 'announced', auto: 'announced' },
  { creator: 'ordinary', script: 'blob', watch: 'announced', auto: 'announced' },
  { creator: 'protected', script: 'same', watch: 'hidden', auto: 'hidden' },
  { creator: 'protected', script: 'blob', watch: 'hidden', auto: 'hidden' },
  { creator: 'protected', script: 'data', watch: 'unannounced', auto: 'announced' },
  { creator: 'framed-cross', script: 'same', watch: 'hidden', auto: 'hidden' },
  { creator: 'framed-same', script: 'same', watch: 'hidden', auto: 'hidden' },
  { creator: 'framed-ordinary', script: 'same', watch: 'announced', auto: 'announced' },
  { creator: 'framed-same-ordinary', script: 'same', watch: 'unannounced', auto: 'announced' },
  { creator: 'framed-same-ordinary', script: 'data', watch: 'unannounced', auto: 'announced' },
];

function hostUrl(origins, { creator, script }) {
  const spawn = `spawn=${script}`;
  if (creator === 'ordinary') return `${origins.plain}/page?${spawn}`;
  if (creator === 'protected') return `${origins.kept}/page?${spawn}`;
  const inner = ['framed-ordinary', 'framed-same-ordinary'].includes(creator)
    ? origins.plain
    : origins.kept;
  const outer = ['framed-same', 'framed-same-ordinary'].includes(creator)
    ? origins.plain
    : origins.other;
  return `${outer}/page?frame=${encodeURIComponent(`${inner}/page?${spawn}`)}`;
}

const mentions = (event, id) =>
  event.params?.targetInfo?.targetId === id || event.params?.targetId === id;
const workerEvent = (event) =>
  event.method?.startsWith('Target.') && event.params?.targetInfo?.type === 'worker';
const shape = (event) =>
  `${event.method.replace('Target.', '')}(${event.params?.targetInfo ? JSON.stringify(event.params.targetInfo.url ?? null) : ''})`;

async function attachAll(raw, session) {
  await raw.send(
    'Target.setAutoAttach',
    { autoAttach: true, waitForDebuggerOnStart: false, flatten: true },
    session
  );
}

async function measure(raw, client, origins, spec, mode) {
  const url = hostUrl(origins, spec);
  const rawMark = raw.events.length;
  const clientMark = client.events.length;
  const { targetId } = await raw.send('Target.createTarget', { url });
  const { sessionId } = await raw.send('Target.attachToTarget', { targetId, flatten: true });
  const nested = new Set();
  if (mode === 'auto') await attachAll(raw, sessionId);
  await sleep(1500);
  if (mode === 'auto')
    for (const event of raw.events.slice(rawMark))
      if (
        event.method === 'Target.attachedToTarget' &&
        event.params.targetInfo.type === 'iframe' &&
        !nested.has(event.params.sessionId)
      ) {
        nested.add(event.params.sessionId);
        await attachAll(raw, event.params.sessionId);
      }
  const started = await raw.send(
    'Runtime.evaluate',
    { expression: 'start()', returnByValue: true },
    sessionId
  );
  assert.equal(started.result?.value, true, `${url}: ${JSON.stringify(started)}`);
  let worker;
  for (let i = 0; i < 50 && !worker; i++) {
    await sleep(100);
    worker = raw.events
      .slice(rawMark)
      .find((e) => e.method === 'Target.targetCreated' && e.params.targetInfo.type === 'worker')
      ?.params.targetInfo;
  }
  assert.ok(worker, `${url}: Chrome announced no worker`);
  await sleep(2500);
  const before = client.events.slice(clientMark);
  await raw.send('Target.closeTarget', { targetId });
  await sleep(1500);
  const known = new Map(
    raw.events
      .slice(rawMark)
      .filter((e) => e.params?.targetInfo?.targetId)
      .map((e) => [e.params.targetInfo.targetId, e.params.targetInfo.type])
  );
  const lineage = Object.fromEntries(
    ['parentId', 'parentFrameId', 'openerId', 'openerFrameId']
      .filter((key) => worker[key])
      .map((key) => [
        key,
        worker[key] === targetId ? 'page' : (known.get(worker[key]) ?? 'unknown'),
      ])
  );
  const rawWorker = raw.events.slice(rawMark).filter((e) => mentions(e, worker.targetId));
  const shown = client.events
    .slice(clientMark)
    .filter((e) => mentions(e, worker.targetId) || workerEvent(e));
  return {
    keys: Object.keys(worker).sort(),
    lineage,
    raw: rawWorker.map(shape),
    client: shown.map(shape),
    clientBeforeClose: before.filter((e) => mentions(e, worker.targetId)).map(shape),
  };
}

chromeTest(
  'Chrome: discovery announces a dedicated worker once it is classified ordinary and never a protected one',
  { timeout: 600000 },
  async (t) => {
    const site = await serve();
    t.after(site.close);
    const origins = {
      plain: `http://plain-site.test:${site.port}`,
      other: `http://other-site.test:${site.port}`,
      kept: `http://kept.plain-site.test:${site.port}`,
    };
    const browser = await launchBrowser(['--host-resolver-rules=MAP *.test 127.0.0.1']);
    t.after(() => browser.close());
    const raw = await observer(browser.wsUrl);
    t.after(() => raw.close());
    await raw.send('Target.setDiscoverTargets', { discover: true, filter: [{}] });
    const client = await guarded(browser.wsUrl, origins.kept, {
      variant: 'prompt',
      detachDelay: 0,
    });
    t.after(() => client.close());
    await client.send('Target.setDiscoverTargets', { discover: true });
    const { product } = await raw.send('Browser.getVersion');
    t.diagnostic(`worker discovery browser ${product}`);
    for (const mode of ['watch', 'auto'])
      for (const spec of CASES) {
        const label = `${spec.creator} ${spec.script} ${mode}`;
        await t.test(label, async (st) => {
          const seen = await measure(raw, client, origins, spec, mode);
          st.diagnostic(`WORKERCLASS ${label} ${JSON.stringify(seen)}`);
          if (spec[mode] !== 'announced') assert.deepEqual(seen.client, [], label);
          else {
            assert.equal(
              seen.client.filter((entry) => entry.startsWith('targetCreated(')).length,
              1,
              `${label}: ${JSON.stringify(seen)}`
            );
            assert.ok(
              seen.clientBeforeClose.some((entry) => entry.startsWith('targetCreated(')),
              `${label}: ${JSON.stringify(seen)}`
            );
            assert.ok(
              seen.client.some((entry) => entry.startsWith('targetDestroyed(')),
              `${label}: ${JSON.stringify(seen)}`
            );
          }
        });
      }
  }
);
