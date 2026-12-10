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

const STARTS = {
  dedicated: () => "window.w = new Worker('/worker.js')",
  'dedicated-data': (base) =>
    `window.w = new Worker(${JSON.stringify(`data:text/javascript,${encodeURIComponent(body(base))}`)})`,
};

const MODES = {
  watch: {},
  'watch-auto': { auto: true },
  early: { attach: 'created' },
  late: { attach: 'later' },
  'auto-session': { auto: true, attach: 'auto' },
  'auto-paused': { auto: true, attach: 'auto', wait: true },
};

function serve() {
  const seen = { pings: 0, rewritten: 0 };
  const server = createServer((request, response) => {
    const path = new URL(request.url, 'http://host').pathname;
    const cors = {
      'access-control-allow-origin': '*',
      'access-control-allow-headers': 'authorization, x-probe-rewritten',
      'cache-control': 'no-store',
    };
    if (request.method === 'OPTIONS') {
      response.writeHead(204, cors);
      response.end();
      return;
    }
    if (path === '/ping') seen.pings += 1;
    if (request.headers['x-probe-rewritten']) seen.rewritten += 1;
    const script = path.endsWith('.js') ? body(`http://${request.headers.host}`) : undefined;
    response.writeHead(200, {
      ...cors,
      'content-type': script ? 'text/javascript' : 'text/html',
    });
    response.end(script ?? (path === '/ping' ? 'ok' : PAGE));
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

async function observe(raw, site, label, kind, name) {
  const mode = MODES[name];
  const created = await raw.send('Target.createTarget', { url: `${site.url}/` });
  const pageId = created.result.targetId;
  await sleep(700);
  const attached = await raw.send('Target.attachToTarget', { targetId: pageId, flatten: true });
  const page = attached.result.sessionId;
  if (mode.auto) {
    await raw.send(
      'Target.setAutoAttach',
      { autoAttach: true, waitForDebuggerOnStart: !!mode.wait, flatten: true, filter: [{}] },
      page
    );
  }
  const marks = new Map();
  let worker;
  let session;
  let zero;
  let authorization = false;
  const mark = (event) => {
    if (zero !== undefined && !marks.has(event)) {
      marks.set(event, Math.round(performance.now() - zero));
    }
  };
  const reply = (event) => (message) =>
    mark(message.error ? `${event}=error(${message.error.message.slice(0, 50)})` : `${event}=ok`);
  const enable = () => {
    raw.send('Runtime.enable', {}, session).then(reply('Runtime.enable'));
    raw.send('Network.enable', {}, session).then(reply('Network.enable'));
    raw
      .send('Fetch.enable', { patterns: [{ urlPattern: '*' }] }, session)
      .then(reply('Fetch.enable'));
  };
  const direct = async () => {
    const result = await raw.send('Target.attachToTarget', { targetId: worker, flatten: true });
    reply('attach')(result);
    session = result.result?.sessionId;
    if (session) enable();
  };
  const start = () => direct().catch((error) => mark(`attach=threw(${error.message})`));
  const listener = (message) => {
    const info = message.params?.targetInfo;
    if (message.method === 'Target.targetCreated' && /worker/.test(info.type) && !worker) {
      worker = info.targetId;
      zero = performance.now();
      mark(info.url ? 'created(named)' : 'created(empty)');
      if (mode.attach === 'created') void start();
      return;
    }
    if (message.method === 'Target.targetInfoChanged' && info.targetId === worker && info.url) {
      mark('NAMED');
      return;
    }
    if (message.method === 'Target.attachedToTarget' && /worker/.test(info.type)) {
      mark(info.url ? 'autoAttached(named)' : 'autoAttached(empty)');
      if (mode.attach === 'auto') {
        session = message.params.sessionId;
        enable();
        if (mode.wait) {
          raw.send('Runtime.runIfWaitingForDebugger', {}, session).then(reply('run'));
        }
      }
      return;
    }
    if (!session || message.sessionId !== session) return;
    if (message.method === 'Fetch.requestPaused') {
      mark('Fetch.requestPaused');
      const headers = Object.entries(message.params.request.headers).map(([header, value]) => ({
        name: header,
        value,
      }));
      headers.push({ name: 'x-probe-rewritten', value: '1' });
      raw
        .send('Fetch.continueRequest', { requestId: message.params.requestId, headers }, session)
        .then(reply('Fetch.continueRequest'));
      return;
    }
    if (/^(Network|Runtime|Fetch)\./.test(message.method)) {
      mark(message.method);
      const headers = message.params?.request?.headers ?? message.params?.headers ?? {};
      if (Object.keys(headers).some((header) => header.toLowerCase() === 'authorization')) {
        authorization = true;
      }
    }
  };
  const listed = [];
  const list = async () => {
    const targets = await raw.send('Target.getTargets', { filter: [{}] });
    const found = targets.result?.targetInfos.find((info) => info.targetId === worker);
    if (!found) listed.push('absent');
    else listed.push(found.url ? 'named' : 'empty');
  };
  const before = { ...site.seen };
  raw.listeners.add(listener);
  await raw.send('Runtime.evaluate', { expression: STARTS[kind](site.url) }, page);
  await sleep(100);
  await list();
  await sleep(900);
  await list();
  if (mode.attach === 'later' && worker) {
    mark('attaching');
    void start();
  }
  await sleep(3000);
  await list();
  raw.listeners.delete(listener);
  const timeline = [...marks].map(([event, at]) => `${event}@${at}`).join(' ');
  console.log(
    `${label} kind=${kind} mode=${name} pings=${site.seen.pings - before.pings} rewritten=${site.seen.rewritten - before.rewritten} authorization=${authorization} listed=${listed.join('/')} :: ${timeline || 'no worker target'}`
  );
  await raw.send('Target.closeTarget', { targetId: pageId });
  await sleep(700);
}

for (const version of ['159.0.8154.59', '160.0.8195.19']) {
  test(`attach modes for a new worker on Chrome ${version}`, { timeout: 300000 }, async () => {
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
      for (const name of Object.keys(MODES)) {
        for (const kind of Object.keys(STARTS)) {
          await observe(raw, site, `WORKERMODE chrome=${version}`, kind, name);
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
