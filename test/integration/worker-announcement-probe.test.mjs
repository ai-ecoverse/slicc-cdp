import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { installBrowser } from '../../src/browser.js';
import { launchBrowser } from './browser.mjs';
import { chromeTest as test } from './chrome-policy.mjs';
import './watchdog.mjs';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const PAGE = '<!doctype html><title>probe</title>';
const SCRIPTS = {
  '/worker.js': 'setInterval(() => {}, 1000)',
  '/slow-worker.js': 'setInterval(() => {}, 1000)',
  '/shared.js': 'onconnect = () => {}',
  '/slow-shared.js': 'onconnect = () => {}',
  '/sw.js': 'self.addEventListener("install", () => self.skipWaiting())',
};

const STARTS = {
  dedicated: "window.w = new Worker('/worker.js')",
  'dedicated-slow': "window.w = new Worker('/slow-worker.js')",
  'dedicated-module': "window.w = new Worker('/worker.js', { type: 'module' })",
  'dedicated-blob':
    "window.w = new Worker(URL.createObjectURL(new Blob(['setInterval(() => {}, 1000)'], { type: 'text/javascript' })))",
  'dedicated-data': "window.w = new Worker('data:text/javascript,setInterval(()=>{},1000)')",
  shared: "window.w = new SharedWorker('/shared.js')",
  'shared-slow': "window.w = new SharedWorker('/slow-shared.js')",
  service: "navigator.serviceWorker.register('/sw.js').then(() => 1)",
};

function serve() {
  const server = createServer((request, response) => {
    const path = new URL(request.url, 'http://host').pathname;
    const script = SCRIPTS[path];
    const send = () => {
      response.writeHead(200, {
        'content-type': script ? 'text/javascript' : 'text/html',
        'cache-control': 'no-store',
      });
      response.end(script ?? PAGE);
    };
    if (path.startsWith('/slow-')) setTimeout(send, 2000);
    else send();
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      resolve({
        url: `http://127.0.0.1:${server.address().port}`,
        close: () => {
          server.closeAllConnections();
          server.close();
        },
      });
    });
  });
}

async function connect(url) {
  const socket = new WebSocket(url);
  await new Promise((resolve, reject) => {
    socket.addEventListener('open', resolve, { once: true });
    socket.addEventListener('error', reject, { once: true });
  });
  const pending = new Map();
  const events = [];
  let next = 0;
  socket.addEventListener('message', ({ data }) => {
    const message = JSON.parse(data);
    if (message.id) pending.get(message.id)?.(message);
    else events.push(message);
  });
  const send = (method, params = {}, sessionId) =>
    new Promise((resolve) => {
      const id = ++next;
      const timer = setTimeout(() => resolve({ error: { message: 'timeout' } }), 15000);
      pending.set(id, (message) => {
        clearTimeout(timer);
        pending.delete(id);
        resolve(message);
      });
      socket.send(JSON.stringify({ id, method, params, sessionId }));
    });
  return { events, send, close: () => socket.close() };
}

const short = (url, base) => String(url).replaceAll(base, 'ORIGIN').slice(0, 80);

async function observe(raw, site, label, kind) {
  const created = await raw.send('Target.createTarget', { url: `${site.url}/` });
  const targetId = created.result.targetId;
  await sleep(1500);
  const attached = await raw.send('Target.attachToTarget', { targetId, flatten: true });
  const sessionId = attached.result.sessionId;
  const auto = await raw.send(
    'Target.setAutoAttach',
    { autoAttach: true, waitForDebuggerOnStart: false, flatten: true, filter: [{}] },
    sessionId
  );
  const from = raw.events.length;
  await raw.send('Runtime.evaluate', { expression: STARTS[kind] }, sessionId);
  await sleep(5000);
  const seen = raw.events
    .slice(from)
    .filter((event) => /worker/.test(event.params?.targetInfo?.type ?? ''))
    .map(
      (event) =>
        `${event.method.replace('Target.', '')}[${event.sessionId ? 'page' : 'browser'}] type=${event.params.targetInfo.type} url=${JSON.stringify(short(event.params.targetInfo.url, site.url))}`
    );
  console.log(
    `${label} kind=${kind} autoAttach=${auto.error?.message ?? 'ok'} ${seen.join(' | ') || 'no worker events'}`
  );
  await raw.send('Target.closeTarget', { targetId });
  await sleep(1500);
}

for (const version of ['159.0.8154.59', '160.0.8195.19']) {
  test(`how Chrome ${version} announces workers`, { timeout: 300000 }, async () => {
    const { executable } = await installBrowser({ version });
    const previous = process.env.CHROMIUM_EXECUTABLE;
    process.env.CHROMIUM_EXECUTABLE = executable;
    let browser;
    let raw;
    let site;
    try {
      site = await serve();
      browser = await launchBrowser([]);
      raw = await connect(browser.wsUrl);
      const discover = await raw.send('Target.setDiscoverTargets', {
        discover: true,
        filter: [{}],
      });
      assert.equal(discover.error, undefined);
      for (const kind of Object.keys(STARTS)) {
        await observe(raw, site, `WORKERURL chrome=${version}`, kind);
      }
    } finally {
      raw?.close();
      await browser?.close();
      site?.close();
      if (previous === undefined) delete process.env.CHROMIUM_EXECUTABLE;
      else process.env.CHROMIUM_EXECUTABLE = previous;
    }
  });
}
