import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { installBrowser } from '../../src/browser.js';
import { launchBrowser } from './browser.mjs';
import { chromeTest as test } from './chrome-policy.mjs';
import './watchdog.mjs';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const PAGE = '<!doctype html><title>probe</title>';
const body = (base) =>
  `const ping = () => fetch('${base}/ping').catch(() => {}); console.log('worker-ran'); ping(); setInterval(ping, 200)`;

const STARTS = {
  dedicated: () => "window.w = new Worker('/worker.js')",
  'dedicated-data': (base) =>
    `window.w = new Worker(${JSON.stringify(`data:text/javascript,${encodeURIComponent(body(base))}`)})`,
};

const MODES = {
  'auto-later': { direct: true, later: 'auto' },
  'related-later': { direct: true, later: 'related' },
  'auto-later-only': { later: 'auto' },
};

const FILTER = { waitForDebuggerOnStart: false, filter: [{}] };

function serve() {
  const server = createServer((request, response) => {
    const path = new URL(request.url, 'http://host').pathname;
    const script = path.endsWith('.js') ? body(`http://${request.headers.host}`) : undefined;
    response.writeHead(200, {
      'access-control-allow-origin': '*',
      'cache-control': 'no-store',
      'content-type': script ? 'text/javascript' : 'text/html',
    });
    response.end(script ?? (path === '/ping' ? 'ok' : PAGE));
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
  const marks = new Map();
  let worker;
  let session;
  let zero;
  const named = (url) => (url ? 'named' : 'empty');
  const mark = (event) => {
    if (zero !== undefined && !marks.has(event)) {
      marks.set(event, Math.round(performance.now() - zero));
    }
  };
  const reply = (event) => (message) =>
    mark(message.error ? `${event}=error(${message.error.message.slice(0, 60)})` : `${event}=ok`);
  const direct = async () => {
    const result = await raw.send('Target.attachToTarget', { targetId: worker, flatten: true });
    session = result.result?.sessionId;
    reply('attach')(result);
    if (!session) return;
    raw.send('Runtime.enable', {}, session).then(reply('Runtime.enable'));
    raw.send('Network.enable', {}, session).then(reply('Network.enable'));
  };
  const listener = (message) => {
    const info = message.params?.targetInfo;
    if (message.method === 'Target.targetCreated' && /worker/.test(info.type) && !worker) {
      worker = info.targetId;
      zero = performance.now();
      mark(`created(${named(info.url)})`);
      if (mode.direct) direct().catch((error) => mark(`attach=threw(${error.message})`));
      return;
    }
    if (message.method === 'Target.targetInfoChanged' && info.targetId === worker) {
      mark(`changed(${named(info.url)})`);
      return;
    }
    if (message.method === 'Target.attachedToTarget' && info.targetId === worker) {
      const where = message.sessionId === page ? 'page' : 'root';
      mark(`attached-${where}(${named(info.url)})`);
      return;
    }
    if (!message.sessionId || message.sessionId === page) return;
    const on = message.sessionId === session ? 'direct' : 'other';
    if (message.method === 'Runtime.executionContextCreated') {
      const origin = String(message.params.context.origin).replaceAll(site.url, 'ORIGIN');
      mark(`${on}:context[${origin}]`);
      return;
    }
    if (/^(Network|Runtime)\./.test(message.method)) mark(`${on}:${message.method}`);
  };
  raw.listeners.add(listener);
  await raw.send('Runtime.evaluate', { expression: STARTS[kind](site.url) }, page);
  await sleep(1000);
  mark('later');
  const later =
    mode.later === 'related'
      ? await raw.send('Target.autoAttachRelated', { targetId: pageId, ...FILTER })
      : await raw.send(
          'Target.setAutoAttach',
          { autoAttach: true, flatten: true, ...FILTER },
          page
        );
  reply('later-reply')(later);
  await sleep(2500);
  const targets = await raw.send('Target.getTargets', { filter: [{}] });
  const found = targets.result?.targetInfos.find((info) => info.targetId === worker);
  const one = await raw.send('Target.getTargetInfo', { targetId: worker });
  raw.listeners.delete(listener);
  const timeline = [...marks].map(([event, at]) => `${event}@${at}`).join(' ');
  console.log(
    `${label} kind=${kind} mode=${name} listed=${found ? named(found.url) : 'absent'} info=${one.result ? named(one.result.targetInfo.url) : 'error'} :: ${timeline || 'no worker target'}`
  );
  await raw.send('Target.closeTarget', { targetId: pageId });
  await sleep(1200);
}

for (const version of ['159.0.8154.59', '160.0.8195.19']) {
  test(`late automatic attaching to a worker on Chrome ${version}`, {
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
      for (const name of Object.keys(MODES)) {
        for (const kind of Object.keys(STARTS)) {
          await observe(raw, site, `WORKERLATE chrome=${version}`, kind, name);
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
