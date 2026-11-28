import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import net from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { launchBrowser, rawSocket } from './browser.mjs';
import { chromeTest as test } from './chrome-policy.mjs';
import { harBinary, harCommand } from './har-support.mjs';
import { HARNESS_PORTS } from './ports.mjs';
import './watchdog.mjs';

const GIF = Buffer.from('R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7', 'base64');
const BIG = Buffer.alloc(256 * 1024, 0x78);

const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function page(title, body) {
  return `<!doctype html><html><head><title>${title}</title></head><body>${body}</body></html>`;
}

function j1() {
  const tags = [];
  for (let i = 0; i < 20; i += 1) tags.push(`<script src="/asset/s${i}.js"></script>`);
  for (let i = 0; i < 15; i += 1) tags.push(`<link rel="stylesheet" href="/asset/c${i}.css">`);
  for (let i = 0; i < 15; i += 1) tags.push(`<img src="/asset/i${i}.gif" alt="">`);
  return page(
    'J1',
    `${tags.join('')}<script>window.addEventListener('load',()=>{window.finished=true})</script>`
  );
}

function j2() {
  return page(
    'J2',
    "<script>Promise.all(Array.from({length:500},(_,i)=>fetch('/api/j2-'+i).then(r=>r.json()))).then(()=>{window.finished=true})</script>"
  );
}

function j3() {
  const frames = [];
  for (let i = 0; i < 20; i += 1) frames.push(`<iframe src="/frame/${i}"></iframe>`);
  return page(
    'J3',
    `${frames.join('')}<script>window.addEventListener('load',()=>{window.finished=true})</script>`
  );
}

function frame(index) {
  return page(
    `F${index}`,
    `<link rel="stylesheet" href="/asset/f${index}.css"><script src="/asset/f${index}.js"></script><img src="/asset/f${index}.gif" alt="">`
  );
}

function j4() {
  return page(
    'J4',
    "<script>const worker=new Worker('/worker.js');const fromWorker=new Promise((resolve)=>{worker.onmessage=()=>resolve()});const fromPage=Promise.all(Array.from({length:100},(_,i)=>fetch('/api/j4-page-'+i).then(r=>r.json())));Promise.all([fromWorker,fromPage]).then(()=>{window.finished=true})</script>"
  );
}

const WORKER =
  "Promise.all(Array.from({length:100},(_,i)=>fetch('/api/j4-worker-'+i).then(r=>r.json()))).then(()=>postMessage('done'))";

function j5Middle() {
  return page('J5 middle', "<script>location.replace('/hop/b/15')</script>");
}

function j5Final() {
  return page(
    'J5',
    "<p>final</p><script>window.addEventListener('load',()=>{window.finished=true})</script>"
  );
}

function j6() {
  return page(
    'J6',
    "<script>Promise.all(Array.from({length:100},(_,i)=>fetch('/big/'+i).then(r=>r.arrayBuffer()))).then(()=>{window.finished=true})</script>"
  );
}

function j7() {
  return page(
    'J7',
    "<div id=\"out\"></div><script>let n=0;const start=performance.now();const out=document.getElementById('out');function tick(){for(let k=0;k<20&&n<2000;k+=1){console.log('message',n);n+=1}const item=document.createElement('span');item.textContent=String(n);out.replaceChildren(item);out.setAttribute('data-n',String(n));if(performance.now()-start<3000){setTimeout(tick,30);return}while(n<2000){console.log('message',n);n+=1}window.finished=true}tick()</script>"
  );
}

function j8() {
  return page(
    'J8',
    "<script>let i=0;const start=Date.now();const timer=setInterval(()=>{fetch('/api/j8-'+i).then(r=>r.text()).catch(()=>null);i+=1;if(Date.now()-start>=60000){clearInterval(timer);setTimeout(()=>{window.finished=true},1000)}},20)</script>"
  );
}

function answer(req, res) {
  const url = new URL(req.url, 'http://127.0.0.1');
  const name = url.pathname;
  const send = (status, type, body, extra = {}) => {
    res.writeHead(status, { 'content-type': type, ...extra });
    res.end(body);
  };
  const html = (body) => send(200, 'text/html; charset=utf-8', body);
  if (name === '/start') return html(page('start', '<p>start</p>'));
  if (name === '/j1') return html(j1());
  if (name === '/j2') return html(j2());
  if (name === '/j3') return html(j3());
  if (name === '/j4') return html(j4());
  if (name === '/j5-middle') return html(j5Middle());
  if (name === '/j5-final') return html(j5Final());
  if (name === '/j6') return html(j6());
  if (name === '/j7') return html(j7());
  if (name === '/j8') return html(j8());
  if (name === '/worker.js') return send(200, 'text/javascript', WORKER);
  const frameMatch = name.match(/^\/frame\/(\d+)$/);
  if (frameMatch) return html(frame(Number(frameMatch[1])));
  const hop = name.match(/^\/hop\/([ab])\/(\d+)$/);
  if (hop) {
    const left = Number(hop[2]);
    const next =
      left > 1 ? `/hop/${hop[1]}/${left - 1}` : hop[1] === 'a' ? '/j5-middle' : '/j5-final';
    return send(302, 'text/plain', 'moved', { location: next });
  }
  if (name.startsWith('/api/')) return send(200, 'application/json', `{"path":"${name}"}`);
  if (name.startsWith('/big/')) return send(200, 'application/octet-stream', BIG);
  if (name.endsWith('.js')) return send(200, 'text/javascript', 'window.loaded=1;');
  if (name.endsWith('.css')) return send(200, 'text/css', 'body{margin:0}');
  if (name.endsWith('.gif')) return send(200, 'image/gif', GIF);
  return send(404, 'text/plain', 'missing');
}

function side(inspect) {
  return {
    inspect,
    frames: 0,
    bytes: 0,
    messages: 0,
    replies: 0,
    events: 0,
    eventsWithIds: 0,
    pairs: new Set(),
    sessions: new Set(),
    methods: new Map(),
    largest: 0,
    first: 0,
    last: 0,
    opcode: 0,
    parts: [],
    size: 0,
  };
}

function account(stats, fin, opcode, payload) {
  stats.frames += 1;
  stats.bytes += payload.length;
  if (opcode >= 8) return;
  if (opcode !== 0) stats.opcode = opcode;
  if (stats.inspect) stats.parts.push(payload);
  stats.size += payload.length;
  if (!fin) return;
  const size = stats.size;
  const parts = stats.parts;
  stats.parts = [];
  stats.size = 0;
  if (stats.opcode !== 1) return;
  stats.messages += 1;
  if (size > stats.largest) stats.largest = size;
  const now = Date.now();
  if (!stats.first) stats.first = now;
  stats.last = now;
  if (!stats.inspect) return;
  let message;
  try {
    message = JSON.parse((parts.length === 1 ? parts[0] : Buffer.concat(parts)).toString('utf8'));
  } catch {
    return;
  }
  if (!message || typeof message !== 'object') return;
  if (typeof message.sessionId === 'string') stats.sessions.add(message.sessionId);
  if (message.id !== undefined) {
    stats.replies += 1;
    return;
  }
  if (typeof message.method !== 'string') return;
  stats.events += 1;
  stats.methods.set(message.method, (stats.methods.get(message.method) ?? 0) + 1);
  const params = message.params ?? {};
  const id =
    typeof params.networkId === 'string' && params.networkId
      ? params.networkId
      : typeof params.requestId === 'string' && params.requestId
        ? params.requestId
        : null;
  if (params.networkId !== undefined || params.requestId !== undefined) stats.eventsWithIds += 1;
  if (id) stats.pairs.add(`${message.sessionId ?? ''}\u0000${id}`);
}

function reader(stats) {
  const chunks = [];
  let size = 0;
  let need = 2;
  let head = null;
  return (chunk) => {
    if (head !== false) {
      head = head ? Buffer.concat([head, chunk]) : chunk;
      const end = head.indexOf('\r\n\r\n');
      if (end < 0) return;
      chunk = head.subarray(end + 4);
      head = false;
      if (!chunk.length) return;
    }
    chunks.push(chunk);
    size += chunk.length;
    if (size < need) return;
    const buffer = chunks.length === 1 ? chunks[0] : Buffer.concat(chunks, size);
    chunks.length = 0;
    let offset = 0;
    for (;;) {
      const available = buffer.length - offset;
      if (available < 2) {
        need = 2;
        break;
      }
      const second = buffer[offset + 1];
      let length = second & 0x7f;
      let header = 2;
      if (length === 126) {
        if (available < 4) {
          need = 4;
          break;
        }
        length = buffer.readUInt16BE(offset + 2);
        header = 4;
      } else if (length === 127) {
        if (available < 10) {
          need = 10;
          break;
        }
        length = Number(buffer.readBigUInt64BE(offset + 2));
        header = 10;
      }
      const mask = second & 0x80 ? 4 : 0;
      const total = header + mask + length;
      if (available < total) {
        need = total;
        break;
      }
      let payload = buffer.subarray(offset + header + mask, offset + total);
      if (mask && stats.inspect) {
        const key = buffer.subarray(offset + header, offset + header + 4);
        payload = Buffer.from(payload);
        for (let i = 0; i < payload.length; i += 1) payload[i] ^= key[i & 3];
      }
      account(stats, (buffer[offset] & 0x80) !== 0, buffer[offset] & 0x0f, payload);
      offset += total;
    }
    const rest = buffer.subarray(offset);
    size = rest.length;
    if (size) chunks.push(Buffer.from(rest));
  };
}

async function relay(wsUrl) {
  const upstream = new URL(wsUrl);
  const toHolder = side(true);
  const toChrome = side(false);
  const sockets = new Set();
  let connections = 0;
  const forward = (from, to, count) => {
    from.on('data', (chunk) => {
      count(chunk);
      if (!to.destroyed && !to.write(chunk)) {
        from.pause();
        to.once('drain', () => from.resume());
      }
    });
  };
  const server = net.createServer((holder) => {
    connections += 1;
    const chrome = net.connect(Number(upstream.port), upstream.hostname);
    sockets.add(holder);
    sockets.add(chrome);
    forward(holder, chrome, reader(toChrome));
    forward(chrome, holder, reader(toHolder));
    const end = () => {
      holder.destroy();
      chrome.destroy();
    };
    for (const socket of [holder, chrome]) {
      socket.on('close', end);
      socket.on('error', end);
    }
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  return {
    url: `ws://127.0.0.1:${server.address().port}${upstream.pathname}`,
    toHolder,
    toChrome,
    connections: () => connections,
    close: async () => {
      for (const socket of sockets) socket.destroy();
      await new Promise((resolve) => server.close(resolve));
    },
  };
}

function holder(endpoint, args, cwd, limitMs) {
  const env = {
    ...process.env,
    HOME: cwd,
    USERPROFILE: cwd,
    XDG_CONFIG_HOME: cwd,
    XDG_STATE_HOME: cwd,
    APPDATA: cwd,
    SLICC_CDP_PORTS: HARNESS_PORTS,
  };
  delete env.SLICC_CDP_URL;
  const child = spawn(harBinary, ['--cdp', endpoint, ...args], {
    cwd,
    env,
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  let stdout = '';
  let stderr = '';
  const waiting = [];
  child.stdout.on('data', (chunk) => {
    stdout += chunk;
    for (const wake of waiting.splice(0)) wake();
  });
  child.stderr.on('data', (chunk) => {
    stderr += chunk;
  });
  const timer = setTimeout(() => child.kill('SIGKILL'), limitMs);
  let finished = false;
  const ended = new Promise((resolve) => {
    child.on('close', (code) => {
      finished = true;
      clearTimeout(timer);
      for (const wake of waiting.splice(0)) wake();
      resolve({ code, stdout, stderr });
    });
  });
  const events = () =>
    stdout
      .split('\n')
      .filter(Boolean)
      .map((line) => {
        try {
          return JSON.parse(line);
        } catch {
          return {};
        }
      });
  const event = async (name) => {
    for (;;) {
      const found = events().find((item) => item.event === name);
      if (found) return found;
      if (finished) throw new Error(`holder exited before ${name}`);
      await new Promise((resolve) => waiting.push(resolve));
    }
  };
  const output = () => ({ stdout: stdout.slice(-4000), stderr: stderr.slice(-4000) });
  return { child, ended, event, output };
}

function sampler(pid) {
  let peak = 0;
  let busy = false;
  const timer = setInterval(() => {
    if (busy) return;
    busy = true;
    execFile('ps', ['-o', 'rss=', '-p', String(pid)], { timeout: 5000 }, (error, stdout) => {
      busy = false;
      const value = Number.parseInt(String(stdout ?? '').trim(), 10);
      if (!error && Number.isFinite(value) && value > peak) peak = value;
    });
  }, 250);
  return {
    peak: () => peak,
    stop: () => clearInterval(timer),
  };
}

async function within(what, ms, work) {
  let timer;
  try {
    return await Promise.race([
      work,
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error(`${what} timed out after ${ms}ms`)), ms);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

async function finished(raw, sessionId, ms) {
  const deadlineAt = Date.now() + ms;
  for (;;) {
    const done = await raw
      .send(
        'Runtime.evaluate',
        { expression: 'window.finished === true', returnByValue: true },
        sessionId
      )
      .then(
        (reply) => reply.result?.value === true,
        () => false
      );
    if (done) return;
    if (Date.now() > deadlineAt) throw new Error(`page did not finish within ${ms}ms`);
    await delay(250);
  }
}

function report(journey, chrome, elapsedMs, rssPeak, wire) {
  const h = wire.toHolder;
  const c = wire.toChrome;
  console.log(
    [
      'HAR-WIRE',
      `journey=${journey}`,
      `chrome=${chrome}`,
      `elapsedMs=${elapsedMs}`,
      `holderRssPeakKiB=${rssPeak}`,
      'chromeToHolder',
      `frames=${h.frames}`,
      `bytes=${h.bytes}`,
      `messages=${h.messages}`,
      `replies=${h.replies}`,
      `events=${h.events}`,
      `eventsWithIds=${h.eventsWithIds}`,
      `pairs=${h.pairs.size}`,
      `sessions=${h.sessions.size}`,
      `largestMessageBytes=${h.largest}`,
      'holderToChrome',
      `frames=${c.frames}`,
      `bytes=${c.bytes}`,
      `messages=${c.messages}`,
    ].join(' ')
  );
  const top = [...h.methods.entries()]
    .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
    .slice(0, 10)
    .map(([method, count]) => `${method}=${count}`);
  console.log(['HAR-WIRE-METHODS', `journey=${journey}`, ...top].join(' '));
}

function spans(journey, entries, wire) {
  const h = wire.toHolder;
  console.log(
    [
      'HAR-WIRE-SPAN',
      `journey=${journey}`,
      `entries=${entries}`,
      `connections=${wire.connections()}`,
      `chromeToHolderFirstMs=${h.first}`,
      `chromeToHolderLastMs=${h.last}`,
      `spanMs=${h.last && h.first ? h.last - h.first : 0}`,
    ].join(' ')
  );
}

async function journey(name, pathname, minimum, pageMs) {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-har-wire-'));
  const server = createServer(answer);
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const origin = `http://127.0.0.1:${server.address().port}`;
  let browser;
  let raw;
  let wire;
  let held;
  let rss;
  let product = 'unknown';
  let started = 0;
  let reported = false;
  try {
    browser = await launchBrowser([
      '--no-proxy-server',
      '--disable-background-timer-throttling',
      '--disable-renderer-backgrounding',
      '--disable-backgrounding-occluded-windows',
    ]);
    raw = await rawSocket(browser.wsUrl);
    product = (await raw.send('Browser.getVersion')).product;
    const opened = await harCommand(browser.wsUrl, ['tab-new', 'about:blank'], home);
    assert.equal(opened.code, 0, opened.stderr);
    const target = opened.stdout.match(/targetId: ([^\]]+)\]/)?.[1];
    assert.ok(target, opened.stdout);
    const { sessionId } = await raw.send('Target.attachToTarget', {
      targetId: target,
      flatten: true,
    });
    await raw.send('Page.enable', {}, sessionId);
    await raw.send('Page.bringToFront', {}, sessionId);
    wire = await relay(browser.wsUrl);
    const file = path.join(home, `${name}.har`);
    started = Date.now();
    held = holder(wire.url, ['har-start', '--tab', target, file], home, pageMs + 60000);
    rss = sampler(held.child.pid);
    await within('holder ready', 30000, held.event('ready'));
    await within('holder paused', 30000, held.event('paused'));
    const startLoad = raw.event('Page.loadEventFired', sessionId);
    await raw.send('Page.navigate', { url: `${origin}/start` }, sessionId);
    await within('start load', 30000, startLoad.seen);
    await within('holder resumed', 30000, held.event('resumed'));
    const load = raw.event('Page.loadEventFired', sessionId);
    await raw.send('Page.navigate', { url: `${origin}${pathname}` }, sessionId);
    await within(`${name} load`, pageMs, load.seen);
    await finished(raw, sessionId, pageMs);
    await delay(1000);
    const stopped = await harCommand(browser.wsUrl, ['har-stop'], home);
    assert.equal(stopped.code, 0, stopped.stderr);
    const ended = await within('holder exit', 30000, held.ended);
    const elapsedMs = Date.now() - started;
    rss.stop();
    report(name, product, elapsedMs, rss.peak(), wire);
    reported = true;
    assert.equal(ended.code, 0, ended.stderr);
    const har = JSON.parse(await readFile(file, 'utf8'));
    spans(name, har.log.entries.length, wire);
    assert.equal(har.log.version, '1.2');
    assert.ok(Array.isArray(har.log.entries));
    assert.ok(
      har.log.entries.length >= minimum,
      `${name}: ${har.log.entries.length} entries, expected at least ${minimum}`
    );
    for (const stats of [wire.toHolder, wire.toChrome])
      for (const key of ['frames', 'bytes', 'messages', 'replies', 'events', 'eventsWithIds'])
        assert.ok(stats[key] >= 0, key);
    assert.ok(wire.toHolder.messages > 0);
    assert.ok(wire.toChrome.messages > 0);
  } catch (error) {
    if (wire && !reported) {
      rss?.stop();
      report(name, product, started ? Date.now() - started : 0, rss?.peak() ?? 0, wire);
      console.log(
        `HAR-WIRE-CUT journey=${name} reason=${JSON.stringify(error.message.slice(0, 200))}`
      );
    }
    const output = held?.output();
    const context = [
      error.message,
      `holder stdout:\n${output?.stdout ?? ''}`,
      `holder stderr:\n${output?.stderr ?? ''}`,
    ].join('\n');
    error.stack = `${error.stack}\n${context}`;
    error.message = context;
    throw error;
  } finally {
    rss?.stop();
    held?.child.kill('SIGKILL');
    await wire?.close();
    raw?.close();
    await browser?.close();
    await new Promise((resolve) => {
      server.closeAllConnections();
      server.close(resolve);
    });
    await rm(home, { recursive: true, force: true });
  }
}

for (const [name, pathname, minimum, pageMs, timeout] of [
  ['J1', '/j1', 51, 30000, 120000],
  ['J2', '/j2', 500, 45000, 120000],
  ['J3', '/j3', 61, 30000, 120000],
  ['J4', '/j4', 200, 30000, 120000],
  ['J5', '/hop/a/15', 1, 30000, 120000],
  ['J6', '/j6', 100, 45000, 120000],
  ['J7', '/j7', 1, 30000, 120000],
  ['J8', '/j8', 100, 90000, 170000],
])
  test(`HAR wire totals on local fixture page ${name}`, { timeout }, () =>
    journey(name, pathname, minimum, pageMs)
  );
