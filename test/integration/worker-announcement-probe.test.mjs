import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { installBrowser } from '../../src/browser.js';
import { launchBrowser } from './browser.mjs';
import { chromeTest as test } from './chrome-policy.mjs';
import './watchdog.mjs';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const PAGE = '<!doctype html><title>probe</title>';
const body = (base) =>
  `const ping = () => fetch('${base}/ping', { headers: { authorization: 'probe-value' } }).catch(() => {}); console.log('worker-ran'); ping(); setInterval(ping, 200)`;

const quoted = (value) => JSON.stringify(value);

const STARTS = {
  dedicated: () => "window.w = new Worker('/worker.js')",
  'dedicated-slow': () => "window.w = new Worker('/slow-worker.js')",
  'dedicated-module': () => "window.w = new Worker('/worker.js', { type: 'module' })",
  'dedicated-blob': (base) =>
    `window.w = new Worker(URL.createObjectURL(new Blob([${quoted(body(base))}], { type: 'text/javascript' })))`,
  'dedicated-data': (base) =>
    `window.w = new Worker(${quoted(`data:text/javascript,${encodeURIComponent(body(base))}`)})`,
  shared: () => "window.w = new SharedWorker('/shared.js')",
  'shared-data': (base) =>
    `window.w = new SharedWorker(${quoted(`data:text/javascript,${encodeURIComponent(body(base))}`)})`,
};

function serve() {
  const seen = { rewritten: 0 };
  const server = createServer((request, response) => {
    const path = new URL(request.url, 'http://host').pathname;
    const cors = {
      'access-control-allow-origin': '*',
      'access-control-allow-headers': 'authorization, x-probe-rewritten',
      'cache-control': 'no-store',
    };
    if (request.headers['x-probe-rewritten']) seen.rewritten += 1;
    if (request.method === 'OPTIONS') {
      response.writeHead(204, cors);
      response.end();
      return;
    }
    const script = path.endsWith('.js') ? body(`http://${request.headers.host}`) : undefined;
    const send = () => {
      response.writeHead(200, {
        ...cors,
        'content-type': script ? 'text/javascript' : 'text/html',
      });
      response.end(script ?? (path === '/ping' ? 'ok' : PAGE));
    };
    if (path.startsWith('/slow-')) setTimeout(send, 2000);
    else send();
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      resolve({
        seen,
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
  const listeners = new Set();
  let next = 0;
  socket.addEventListener('message', ({ data }) => {
    const message = JSON.parse(data);
    if (message.id) pending.get(message.id)?.(message);
    else for (const listener of listeners) listener(message);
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
  return { listeners, send, close: () => socket.close() };
}

async function observe(raw, site, label, kind) {
  const created = await raw.send('Target.createTarget', { url: `${site.url}/` });
  const pageId = created.result.targetId;
  await sleep(700);
  const attached = await raw.send('Target.attachToTarget', { targetId: pageId, flatten: true });
  const page = attached.result.sessionId;
  const marks = new Map();
  let worker;
  let session;
  let zero;
  let authorization = false;
  const mark = (name) => {
    if (zero !== undefined && !marks.has(name))
      marks.set(name, Math.round(performance.now() - zero));
  };
  const reply = (name) => (message) =>
    mark(message.error ? `${name}=error(${message.error.message.slice(0, 50)})` : `${name}=ok`);
  const listener = (message) => {
    const info = message.params?.targetInfo;
    if (message.method === 'Target.targetCreated' && /worker/.test(info.type) && !worker) {
      worker = info.targetId;
      zero = performance.now();
      mark(info.url ? 'created(named)' : 'created(empty)');
      raw
        .send('Target.getTargetInfo', { targetId: worker })
        .then((m) => mark(m.result?.targetInfo?.url ? 'read(named)' : 'read(empty)'));
      raw.send('Target.attachToTarget', { targetId: worker, flatten: true }).then((m) => {
        reply('attach')(m);
        session = m.result?.sessionId;
        if (!session) return;
        raw.send('Runtime.enable', {}, session).then(reply('Runtime.enable'));
        raw.send('Network.enable', {}, session).then(reply('Network.enable'));
        raw
          .send('Fetch.enable', { patterns: [{ urlPattern: '*' }] }, session)
          .then(reply('Fetch.enable'));
      });
      return;
    }
    if (message.method === 'Target.targetInfoChanged' && info.targetId === worker && info.url) {
      mark('NAMED');
      return;
    }
    if (!session || message.sessionId !== session) return;
    if (message.method === 'Fetch.requestPaused') {
      mark('Fetch.requestPaused');
      const headers = Object.entries(message.params.request.headers).map(([name, value]) => ({
        name,
        value,
      }));
      headers.push({ name: 'x-probe-rewritten', value: '1' });
      raw
        .send('Fetch.continueRequest', { requestId: message.params.requestId, headers }, session)
        .then(reply('Fetch.continueRequest'));
      return;
    }
    if (/^(Network|Runtime|Log|Fetch)\./.test(message.method)) {
      mark(message.method);
      const headers = message.params?.request?.headers ?? message.params?.headers ?? {};
      if (Object.keys(headers).some((name) => name.toLowerCase() === 'authorization')) {
        authorization = true;
      }
    }
  };
  const before = site.seen.rewritten;
  raw.listeners.add(listener);
  await raw.send('Runtime.evaluate', { expression: STARTS[kind](site.url) }, page);
  await sleep(4000);
  raw.listeners.delete(listener);
  const timeline = [...marks].map(([name, at]) => `${name}@${at}`).join(' ');
  console.log(
    `${label} kind=${kind} authorization=${authorization} rewritten=${site.seen.rewritten > before} :: ${timeline || 'no worker target'}`
  );
  await raw.send('Target.closeTarget', { targetId: pageId });
  await sleep(500);
}

for (const version of ['159.0.8154.59', '160.0.8195.19']) {
  test(`event order for a new worker on Chrome ${version}`, { timeout: 300000 }, async () => {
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
      for (let run = 1; run <= 3; run += 1) {
        for (const kind of Object.keys(STARTS)) {
          await observe(raw, site, `WORKERORDER chrome=${version} run=${run}`, kind);
        }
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
