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
const data = (base) => JSON.stringify(`data:text/javascript,${encodeURIComponent(body(base))}`);

const STARTS = {
  dedicated: () => "window.w = new Worker('/worker.js')",
  'dedicated-data': (base) => `window.w = new Worker(${data(base)})`,
  'shared-data': (base) => `window.w = new SharedWorker(${data(base)})`,
};

const EXTRA = { 'x-probe-rewritten': '1' };

const WAYS = {
  interception: [['Network.setRequestInterception', { patterns: [{ urlPattern: '*' }] }]],
  headers: [['Network.setExtraHTTPHeaders', { headers: EXTRA }]],
  blocked: [['Network.setBlockedURLs', { urls: ['*/ping'] }]],
  patterns: [
    ['Network.setBlockedURLs', { urlPatterns: [{ urlPattern: 'http://*:*/ping', block: true }] }],
  ],
};

const RUNS = [
  ...Object.keys(WAYS).map((way) => ({ kind: 'shared-data', mode: way, way })),
  ...Object.keys(WAYS).map((way) => ({ kind: 'dedicated-data', mode: way, way, auto: true })),
  { kind: 'dedicated', mode: 'early-then-auto', later: true },
  { kind: 'dedicated-data', mode: 'early-then-auto', later: true },
];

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
  socket.addEventListener('message', ({ data: text }) => {
    const message = JSON.parse(text);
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

async function observe(raw, site, label, run) {
  const created = await raw.send('Target.createTarget', { url: `${site.url}/` });
  const pageId = created.result.targetId;
  await sleep(700);
  const attached = await raw.send('Target.attachToTarget', { targetId: pageId, flatten: true });
  const page = attached.result.sessionId;
  const autoAttach = () =>
    raw.send(
      'Target.setAutoAttach',
      { autoAttach: true, waitForDebuggerOnStart: false, flatten: true, filter: [{}] },
      page
    );
  if (run.auto) await autoAttach();
  const marks = new Map();
  let worker;
  let session;
  let zero;
  let counted;
  const mark = (event) => {
    if (zero !== undefined && !marks.has(event)) {
      marks.set(event, Math.round(performance.now() - zero));
    }
  };
  const reply = (event) => (message) =>
    mark(message.error ? `${event}=error(${message.error.message.slice(0, 60)})` : `${event}=ok`);
  const enable = async () => {
    raw.send('Runtime.enable', {}, session).then(reply('Runtime.enable'));
    raw.send('Network.enable', {}, session).then(reply('Network.enable'));
    for (const [method, params] of WAYS[run.way] ?? []) {
      await raw.send(method, params, session).then(reply(method));
    }
    counted = { ...site.seen };
  };
  const direct = async () => {
    const result = await raw.send('Target.attachToTarget', { targetId: worker, flatten: true });
    reply('attach')(result);
    session = result.result?.sessionId;
    if (session) await enable();
  };
  const listener = (message) => {
    const info = message.params?.targetInfo;
    if (message.method === 'Target.targetCreated' && /worker/.test(info.type) && !worker) {
      worker = info.targetId;
      zero = performance.now();
      mark(info.url ? 'created(named)' : 'created(empty)');
      if (!run.auto) direct().catch((error) => mark(`attach=threw(${error.message})`));
      return;
    }
    if (message.method === 'Target.targetInfoChanged' && info.targetId === worker && info.url) {
      mark('NAMED');
      return;
    }
    if (message.method === 'Target.attachedToTarget' && /worker/.test(info.type)) {
      if (run.auto && !session) {
        session = message.params.sessionId;
        enable().catch((error) => mark(`enable=threw(${error.message})`));
      }
      return;
    }
    if (!session || message.sessionId !== session) return;
    if (message.method === 'Network.requestIntercepted') {
      mark('Network.requestIntercepted');
      raw
        .send(
          'Network.continueInterceptedRequest',
          {
            interceptionId: message.params.interceptionId,
            headers: { ...message.params.request.headers, ...EXTRA },
          },
          session
        )
        .then(reply('Network.continueInterceptedRequest'));
      return;
    }
    if (/^(Network|Runtime)\./.test(message.method)) mark(message.method);
  };
  raw.listeners.add(listener);
  await raw.send('Runtime.evaluate', { expression: STARTS[run.kind](site.url) }, page);
  await sleep(1000);
  if (run.later) {
    mark('autoAttach-requested');
    await autoAttach();
  }
  await sleep(3000);
  raw.listeners.delete(listener);
  const after = counted
    ? `pingsAfter=${site.seen.pings - counted.pings} rewrittenAfter=${site.seen.rewritten - counted.rewritten}`
    : 'setup-unfinished';
  const timeline = [...marks].map(([event, at]) => `${event}@${at}`).join(' ');
  console.log(
    `${label} kind=${run.kind} mode=${run.mode} ${after} :: ${timeline || 'no worker target'}`
  );
  await raw.send('Target.closeTarget', { targetId: pageId });
  await sleep(1200);
}

for (const version of ['159.0.8154.59', '160.0.8195.19']) {
  test(`network controls on a worker session on Chrome ${version}`, {
    timeout: 300000,
  }, async () => {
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
      for (const run of RUNS) {
        await observe(raw, site, `WORKERNET chrome=${version}`, run);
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
