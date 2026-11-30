import './ports.mjs';
import { fork } from 'node:child_process';
import { createHash } from 'node:crypto';
import { channel } from 'node:diagnostics_channel';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createSecureServer } from 'node:http2';
import { createInterface } from 'node:readline';
import { Readable, Transform } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import { setTimeout as sleep } from 'node:timers/promises';
import { brotliCompressSync, createGzip, gzipSync } from 'node:zlib';
import { launchBrowser, rawSocket } from './browser.mjs';
import { chromeTest } from './chrome-policy.mjs';

const MiB = 1024 * 1024;
const block = 64 * 1024;
const sizes = [256, 64, 12, 8, 1];
const early = 'requestWillBeSent';
const headers = 'responseReceived';
const hash = () => createHash('sha256');
const sha = (bytes) => hash().update(bytes).digest('hex');
const now = () => performance.now();
const ms = (start) => Math.round((now() - start) * 100) / 100;
const reason = (e) =>
  String(e?.message ?? e)
    .replaceAll(/[\r\n]/g, ' ')
    .replaceAll(/wss?:\/\/[^\s"']+/g, '[websocket]')
    .replaceAll(/(?:\/Users|\/home|\/var|\/private|\/tmp)\/[^\s"']+/g, '[path]')
    .slice(0, 400);
const fact = (probe, fields) =>
  console.log(`HAR-STREAM-PROBE ${JSON.stringify({ probe, ...fields })}`);
const errorLine = (probe, e) =>
  console.log(`HAR-STREAM-PROBE probe=${JSON.stringify(probe)} error=${JSON.stringify(reason(e))}`);
const PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGOYWR4KAAMSAWacpCwHAAAAAElFTkSuQmCC',
  'base64'
);

async function bounded(parent, timeout, action) {
  parent?.throwIfAborted();
  const ctl = new AbortController();
  const signal = parent ? AbortSignal.any([parent, ctl.signal]) : ctl.signal;
  const timer = setTimeout(
    () => ctl.abort(new Error(`unresolved: deadline ${timeout}ms`)),
    timeout
  );
  const aborted = Promise.withResolvers();
  const stop = () => aborted.reject(signal.reason);
  signal.addEventListener('abort', stop, { once: true });
  try {
    return await Promise.race([aborted.promise, action(signal)]);
  } finally {
    clearTimeout(timer);
    signal.removeEventListener('abort', stop);
    ctl.abort();
  }
}

function generated(offset, length) {
  const out = new Uint8Array(length);
  const words = new DataView(out.buffer);
  for (let i = 0; i < length; ) {
    const pos = offset + i;
    let x = Math.imul((pos >>> 2) + 1, 0x9e3779b1);
    x ^= x << 13;
    x ^= x >>> 17;
    x ^= x << 5;
    if (!(pos % 4) && length - i >= 4) {
      words.setUint32(i, x, true);
      i += 4;
    } else {
      out[i++] = x >>> (8 * (pos % 4));
    }
  }
  return out;
}

const workerScript = `const generated=${generated};self.oninstall=()=>self.skipWaiting();self.onactivate=e=>e.waitUntil(clients.claim());self.onfetch=e=>{const u=new URL(e.request.url);if(u.pathname.startsWith('/sw-body/'))e.respondWith(new Response(generated(0,Number(u.searchParams.get('size')))));if(u.pathname.startsWith('/sw-pass/'))e.respondWith(fetch(e.request))}`;

async function fixture(h2, signal) {
  const specs = new Map();
  const servers = [];
  const sockets = new Set();
  let serial = 0;
  async function respond(req, res) {
    req.resume();
    if (req.url === '/page' || req.url === '/sw.js') {
      const worker = req.url === '/sw.js';
      res.writeHead(200, {
        'Content-Type': worker ? 'text/javascript' : 'text/html',
        'Cache-Control': 'no-store',
      });
      res.end(worker ? workerScript : '<!doctype html><title>stream probe</title>');
      return;
    }
    const s = specs.get(req.url);
    if (!s) {
      res.writeHead(404);
      res.end();
      return;
    }
    const kind = s.kind;
    if (s.cache && s.primeHits === undefined)
      s.primeFinished = new Promise((resolve) => {
        res.once('finish', () => resolve(true));
        res.once('close', () => resolve(false));
      });
    if (kind === 'post') {
      s.requestBytes = 0;
      for await (const bytes of req) s.requestBytes += bytes.length;
    }
    const fields = {
      'Cache-Control': s.cache ? 'max-age=3600' : 'no-store',
      'Access-Control-Allow-Origin': '*',
    };
    if (s.type) fields['Content-Type'] = s.type;
    if (s.gate) fields['X-Content-Type-Options'] = 'nosniff';
    if (kind === 'revalidate') fields.ETag = '"stream-probe"';
    if (kind === 'redirect') fields.Location = s.location;
    const status =
      kind === 'redirect'
        ? 302
        : fields.ETag && req.headers['if-none-match'] === fields.ETag
          ? 304
          : 200;
    s.hits.push(status);
    if (status !== 200) {
      res.writeHead(status, fields);
      res.end();
      return;
    }
    const encoded = ['gzip', 'br'].includes(kind);
    if (encoded) fields['Content-Encoding'] = kind;
    if (kind === 'close') {
      res.useChunkedEncodingByDefault = false;
      fields.Connection = 'close';
    } else if (!['chunked', 'sse'].includes(kind) && (!encoded || s.compressed))
      fields['Content-Length'] = s.compressed?.length ?? s.size;
    res.writeHead(200, fields);
    res.flushHeaders();
    const ctl = new AbortController();
    res.once('close', () => ctl.abort());
    const delay = (n) => sleep(n, undefined, { signal: ctl.signal });
    const plain = hash();
    const wire = hash();
    s.sent = 0;
    s.decoded = 0;
    async function* source() {
      if (s.gate) await settle(s.gate.promise, ctl.signal, 400);
      if (kind === 'sse') {
        for (let i = 0; i < 30; i++) {
          await delay(100);
          yield Buffer.from(`data: ${i}\n\n`);
        }
        await delay(10000);
        return;
      }
      for (let pos = 0; pos < s.size; pos += block) {
        if (kind === 'slow') await delay((1000 * block) / (20 * MiB));
        if (kind === 'chunked' && pos) await delay(20);
        const bytes = s.read(pos, Math.min(block, s.size - pos));
        plain.update(bytes);
        s.decoded += bytes.length;
        if (!s.compressed) yield bytes;
      }
      s.plainSha = plain.digest('hex');
      if (s.compressed) yield s.compressed;
    }
    const meter = new Transform({
      transform(bytes, _, cb) {
        wire.update(bytes);
        s.sent += bytes.length;
        if (kind === 'sse') {
          s.decoded = s.sent;
          s.plainSha = s.wireSha = wire.copy().digest('hex');
        }
        cb(null, bytes);
      },
      flush(cb) {
        s.wireSha = wire.digest('hex');
        cb();
      },
    });
    await pipeline(
      Readable.from(source()),
      ...(encoded && !s.compressed ? [createGzip({ level: 1 })] : []),
      meter,
      res,
      { signal: ctl.signal }
    );
  }
  async function listen(secure) {
    const tls = (name) => readFile(new URL(`./fixtures/tls/${name}.pem`, import.meta.url));
    const serve = (req, res) =>
      respond(req, res).catch((e) => {
        if (!res.destroyed && !signal.aborted) errorLine('server', e);
        res.destroy();
      });
    const server = secure
      ? createSecureServer({ key: await tls('key'), cert: await tls('cert') }, serve)
      : createServer(serve);
    signal.throwIfAborted();
    servers.push(server);
    server.on('connection', (socket) => {
      sockets.add(socket);
      socket.once('close', () => sockets.delete(socket));
    });
    await new Promise((resolve, reject) => {
      server.once('error', reject);
      server.listen(0, '127.0.0.1', resolve);
    });
    return `${secure ? 'https://stream-probe.test' : 'http://127.0.0.1'}:${server.address().port}`;
  }
  const close = () => {
    for (const server of servers) server.close();
    for (const socket of sockets) socket.destroy();
  };
  signal.addEventListener('abort', close, { once: true });
  const origin = await listen(false);
  const secure = h2 ? await listen(true) : null;
  return {
    origin,
    make(kind, size, options = {}) {
      const s = { kind, size, type: 'application/octet-stream', hits: [], ...options };
      s.size = s.bytes?.length ?? size;
      s.read = s.bytes ? (o, n) => s.bytes.subarray(o, o + n) : generated;
      if (['gzip', 'br'].includes(kind)) {
        s.read = (offset, n) => {
          const bytes = generated(offset, n);
          for (let i = 0; i < n; i++) if (((offset + i) & 255) >= 64) bytes[i] = 0;
          return bytes;
        };
        if (size <= 2 * MiB)
          s.compressed = (kind === 'br' ? brotliCompressSync : gzipSync)(s.read(0, s.size));
      }
      const path = `/${kind}/${++serial}?size=${s.size}`;
      s.url = (kind === 'h2' ? secure : origin) + path;
      specs.set(path, s);
      return s;
    },
  };
}

async function transport(browser, signal) {
  const opened = channel('undici:websocket:open');
  const connected = channel('undici:client:connected');
  const replies = new Map();
  const closed = Promise.withResolvers();
  const pending = new Set();
  const link = { seq: 0, closeEvent: null, closed: closed.promise };
  const disconnected = () => new Error(`websocket closed ${JSON.stringify(link.closeEvent)}`);
  closed.promise.then(() => {
    for (const reject of pending) reject(disconnected());
  });
  let id = 0;
  const observeOpen = ({ websocket }) => {
    if (websocket?.url !== browser.wsUrl) return;
    link.observing = true;
    websocket.addEventListener('close', (e) => {
      link.closeEvent = { code: e.code, reason: reason(e.reason) };
      closed.resolve();
    });
    websocket.addEventListener('message', (e) => {
      link.seq++;
      const match = /^\s*\{\s*"id"\s*:\s*(\d+)/.exec(e.data.slice(0, 100));
      if (match) replies.get(Number(match[1]))?.(link.seq, e.data);
    });
  };
  const observeConnect = ({ socket }) => {
    if (socket.remotePort === Number(new URL(browser.wsUrl).port)) {
      link.tcp = socket;
      socket.once('close', () => {
        link.closeEvent ??= { code: null, reason: 'TCP closed; no websocket close event observed' };
        closed.resolve();
      });
    }
  };
  opened.subscribe(observeOpen);
  connected.subscribe(observeConnect);
  const close = () => {
    link.tcp?.resume();
    link.raw?.close();
    link.tcp?.destroy();
    opened.unsubscribe(observeOpen);
    connected.unsubscribe(observeConnect);
  };
  signal.addEventListener('abort', close, { once: true });
  try {
    link.raw = await rawSocket(browser.wsUrl);
  } finally {
    opened.unsubscribe(observeOpen);
    connected.unsubscribe(observeConnect);
  }
  if (signal.aborted) {
    close();
    signal.throwIfAborted();
  }
  link.send = (method, params, sid, stamp) => {
    if (link.closeEvent) return Promise.reject(disconnected());
    const n = ++id;
    if (stamp) replies.set(n, stamp);
    const waiter = Promise.withResolvers();
    pending.add(waiter.reject);
    link.raw.send(method, params, sid).then(waiter.resolve, waiter.reject);
    return waiter.promise.finally(() => {
      pending.delete(waiter.reject);
      replies.delete(n);
    });
  };
  return link;
}

async function page(ctx, signal, network = {}) {
  signal.throwIfAborted();
  if (ctx.link.closeEvent) ctx.link = await transport({ wsUrl: ctx.wsUrl }, ctx.signal);
  const { link, site } = ctx;
  const { targetId } = await link.send('Target.createTarget', {
    url: 'about:blank',
    background: true,
  });
  const close = () => link.send('Target.closeTarget', { targetId });
  if (signal.aborted) {
    await close();
    signal.throwIfAborted();
  }
  const cleanup = () => {
    void close().catch(() => {});
  };
  signal.addEventListener('abort', cleanup, { once: true });
  const { sessionId } = await link.send('Target.attachToTarget', { targetId, flatten: true });
  const send = (method, params, stamp) => link.send(method, params, sessionId, stamp);
  const event = (method, matches) => link.raw.event(method, sessionId, matches);
  const evalPage = async (expression) => {
    const r = await send('Runtime.evaluate', {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (r.exceptionDetails)
      throw new Error(
        r.exceptionDetails.exception?.description?.split('\n')[0] ?? r.exceptionDetails.text
      );
    return r.result?.value;
  };
  await send('Page.enable', {});
  await send('Network.enable', network);
  const load = event('Page.loadEventFired');
  try {
    await send('Page.navigate', { url: `${site.origin}/page` });
    await load.seen;
  } finally {
    load.cancel();
  }
  return {
    send,
    event,
    evalPage,
    detached: (fn) =>
      link.raw.event('Target.detachedFromTarget', undefined, (p) => {
        if (p.sessionId !== sessionId) return false;
        fn();
        return true;
      }),
    close() {
      signal.removeEventListener('abort', cleanup);
      return close();
    },
  };
}

const fetchScript = (url, opts = '{}') =>
  `fetch(${JSON.stringify(url)},${opts}).then(r=>r.body?.pipeTo(new WritableStream()))`;
const imageScript = (url) =>
  `new Promise(r=>{const i=new Image();i.onload=i.onerror=()=>r(i.naturalWidth);document.body.append(i);i.src=${JSON.stringify(url)}})`;
function stats(values) {
  values.sort((a, b) => a - b);
  const p = (q) => values[Math.ceil(values.length * q) - 1] ?? null;
  return { min: values[0] ?? null, p50: p(0.5), p95: p(0.95), max: p(1), count: values.length };
}
const resultOf = (p) => p.catch((e) => ({ error: reason(e) }));
async function getBody(pg, id, s) {
  if (!id) return { error: 'no requestId observed' };
  return resultOf(
    pg.send('Network.getResponseBody', { requestId: id }).then(({ body, base64Encoded }) => ({
      ok: true,
      base64Encoded,
      chars: body.length,
      bytes: base64Encoded ? Buffer.byteLength(body, 'base64') : Buffer.byteLength(body),
      textEqualsDecoded: s.text === undefined || base64Encoded ? null : body === s.text,
    }))
  );
}

function observe(ctx, pg, s, at, signal, hooks = {}) {
  const start = now();
  const sizes = [];
  const buckets = [];
  const arrival = hash();
  const combined = hash();
  const chunks = hash();
  let coherent = true;
  let first = null;
  let enabled = false;
  let call;
  let post;
  const finished = Promise.withResolvers();
  const terminal = (kind, p) => {
    r.end = kind;
    if (hooks.after)
      hooks.after[kind] = { seq: ctx.link.seq, errorText: p.errorText, canceled: p.canceled };
    r.errorText = p.errorText;
    r.canceled = p.canceled;
    r.finishEncoded = p.encodedDataLength;
    finished.resolve();
  };
  const r = {
    enableAt: at,
    call: 'not-called',
    bufferedChars: null,
    bufferedBytes: 0,
    chunkBytes: 0,
    dataEvents: 0,
    dataBearingEvents: 0,
    padded: 0,
    dataLength: 0,
    encodedDataLength: 0,
    firstDataSeq: null,
    replySeq: null,
    end: null,
    ...(ctx.name === 'classes' ? { controlled: s.controlled, fromServiceWorker: null } : {}),
  };
  let responseAt;
  const enable = (networkId = r.id) => {
    if (call || at === 'off' || !networkId) return call;
    const started = now();
    if (typeof at === 'number') r.delayAfterResponseMs = ms(responseAt);
    r.serverBytesAtCall = s.sent ?? 0;
    call = pg
      .send('Network.streamResourceContent', { requestId: networkId }, (seq, message) => {
        r.replySeq = seq;
        r.replyMessageBytes = Buffer.byteLength(message);
      })
      .then(({ bufferedData }) => {
        r.call = 'ok';
        r.callMs = ms(started);
        r.serverBytesAtReply = s.sent ?? 0;
        r.bufferedChars = bufferedData.length;
        const prefix = hash();
        for (let i = 0; i < bufferedData.length; i += 65536) {
          const bytes = Buffer.from(bufferedData.slice(i, i + 65536), 'base64');
          r.bufferedBytes += bytes.length;
          prefix.update(bytes);
          arrival.update(bytes);
          combined.update(bytes);
        }
        r.bufferedSha = prefix.digest('hex');
        if (r.chunkBytes && r.bufferedBytes) {
          const expected = hash();
          for (let i = 0; i < r.chunkBytes; i += block) {
            const bytes = s.read(r.bufferedBytes + i, Math.min(block, r.chunkBytes - i));
            combined.update(bytes);
            expected.update(bytes);
          }
          coherent = expected.digest('hex') === chunks.copy().digest('hex');
        }
        enabled = true;
      })
      .catch((e) => {
        r.callMs = ms(started);
        r.call = reason(e);
      })
      .finally(() => s.gate?.resolve());
    return call;
  };
  let delayed;
  const receive = (p) => {
    responseAt = now();
    r.responseReceivedSeq = ctx.link.observing ? ctx.link.seq : null;
    const resp = p.response;
    Object.assign(r, {
      mimeType: resp.mimeType,
      charset: resp.charset ?? null,
      status: resp.status,
      protocol: resp.protocol,
      fromDiskCache: resp.fromDiskCache ?? false,
      fromServiceWorker: resp.fromServiceWorker ?? null,
    });
    if (at === headers) enable();
    hooks.response?.(enable);
    if (typeof at === 'number')
      delayed = sleep(at, undefined, { signal })
        .then(enable)
        .catch(() => {});
  };
  const handlers = {
    requestWillBeSent(p) {
      if (p.request.url === s.url) {
        r.id = p.requestId;
        r.type = p.type;
        r.hasPostData = p.request.hasPostData;
        r.postDataChars = p.request.postData?.length ?? null;
        if (at === early) enable();
        if (s.kind === 'post')
          post = resultOf(
            pg
              .send('Network.getRequestPostData', { requestId: r.id })
              .then((v) => ({ chars: v.postData.length, whole: v.postData.length === 5 * MiB }))
          );
      } else if (r.id === p.requestId && p.redirectResponse) {
        r.redirectResponse = p.redirectResponse.status;
        if (at === headers) {
          r.redirectCallTrigger = 'redirectResponse-on-next-request';
          receive({ response: p.redirectResponse });
        }
        terminal('redirect', p);
        r.redirected = true;
      }
    },
    responseReceived: receive,
    responseReceivedExtraInfo(p) {
      r.extraStatus = p.statusCode;
    },
    requestServedFromCache() {
      r.servedFromCache = true;
    },
    dataReceived(p) {
      r.dataEvents++;
      r.dataLength += p.dataLength;
      r.encodedDataLength += p.encodedDataLength;
      hooks.data?.();
      if (hooks.after) hooks.after.dataReceived++;
      const b = Math.floor((now() - start) / 100);
      const bucket = (buckets[b] ??= [0, 0]);
      bucket[0]++;
      if (typeof p.data !== 'string' || !p.data.length) return;
      r.dataBearingEvents++;
      const bytes = Buffer.from(p.data, 'base64');
      if (!first) {
        first = Buffer.from(bytes.subarray(0, 32));
        r.firstDataSeq = ctx.link.observing ? ctx.link.seq : null;
      }
      arrival.update(bytes);
      chunks.update(bytes);
      if (enabled) combined.update(bytes);
      r.chunkBytes += bytes.length;
      sizes.push(bytes.length);
      if (p.data.endsWith('=')) r.padded++;
      bucket[1] += bytes.length;
      hooks.chunk?.(r);
    },
    loadingFinished(p) {
      terminal('loadingFinished', p);
    },
    loadingFailed(p) {
      terminal('loadingFailed', p);
    },
  };
  const watches = Object.entries(handlers).map(([name, handle]) =>
    pg.event(`Network.${name}`, (p) => {
      if (!signal.aborted && (name === early || (p.requestId === r.id && !r.redirected))) {
        try {
          handle(p);
        } catch (e) {
          r.eventError = reason(e);
          finished.resolve();
        }
      }
      return false;
    })
  );
  const stop = () => {
    for (const w of watches) w.cancel();
  };
  signal.addEventListener('abort', stop, { once: true });
  return {
    r,
    enable,
    ended: finished.promise,
    async report() {
      await delayed;
      await call;
      r.post = await post;
      const wallMs = ms(start);
      r.chunkSizes = stats(sizes);
      if (ctx.name === 'chunks') {
        r.chunkSizeUpperBounds = {};
        for (const size of sizes) {
          const bound = 2 ** Math.ceil(Math.log2(size));
          r.chunkSizeUpperBounds[bound] = (r.chunkSizeUpperBounds[bound] ?? 0) + 1;
        }
      }
      r.streamed = r.bufferedBytes + r.chunkBytes;
      r.callbackOrderSha = arrival.digest('hex');
      r.chunksSha = chunks.digest('hex');
      r.streamSha =
        enabled && r.bufferedBytes ? (coherent ? combined.digest('hex') : null) : r.chunksSha;
      r.wireSha = s.wireSha ?? null;
      r.decodedSha = s.plainSha ?? null;
      const checkable =
        r.end === 'loadingFinished' && r.call === 'ok' && !r.eventError && r.streamSha !== null;
      r.equalsWire = checkable && r.wireSha ? r.streamSha === r.wireSha : null;
      r.equalsDecoded = checkable && r.decodedSha ? r.streamSha === r.decodedSha : null;
      r.firstContinues =
        first && r.call === 'ok' ? first.equals(s.read(r.bufferedBytes, first.length)) : null;
      r.noGapOrOverlap =
        first && r.equalsDecoded !== null ? r.firstContinues && r.equalsDecoded : null;
      if (s.compressed && r.call === 'ok') {
        const parts = (bytes) => ({
          buffered: sha(bytes.subarray(0, r.bufferedBytes)) === r.bufferedSha,
          chunks: sha(bytes.subarray(r.bufferedBytes)) === r.chunksSha,
        });
        r.matchesDecodedParts = parts(s.read(0, s.size));
        r.matchesWireParts = parts(s.compressed);
      }
      r.serverBytes = s.sent ?? null;
      r.serverDecodedBytes = s.decoded ?? null;
      r.serverStatus = s.hits.slice(s.primeHits ?? 0);
      if (s.primeHits) r.primingStatus = s.hits.slice(0, s.primeHits);
      r.serverPostBytes = s.requestBytes;
      r.dataLengthEqualsDecoded = s.decoded == null ? null : r.dataLength === s.decoded;
      r.encodedDataLengthEqualsWire = s.sent == null ? null : r.encodedDataLength === s.sent;
      const count = Math.max(1, Math.ceil(wallMs / 100));
      const peak = [0, 0];
      for (const bucket of buckets)
        if (bucket) {
          peak[0] = Math.max(peak[0], bucket[0]);
          peak[1] = Math.max(peak[1], bucket[1]);
        }
      r.per100ms = {
        peakEventsPerSec: peak[0] * 10,
        meanEventsPerSec: (r.dataEvents * 10) / count,
        peakMiBPerSec: (peak[1] * 10) / MiB,
        meanMiBPerSec: (r.chunkBytes * 10) / count / MiB,
      };
      r.wallMs = wallMs;
      stop();
      signal.removeEventListener('abort', stop);
      const { id: _, ...report } = r;
      return report;
    },
  };
}

const FONT = Buffer.from(
  'd09GMgABAAAAAAFEAAoAAAAAAxgAAAD9AAEAAAAAAAAAAAAAAAAAAAAAAAAAAAAABmAANAoUNQE2AiQDBgsGAAQgBYIOByYbfAIAngVO2SdaxaYLOscoVH3/EM/z7dfum5k1zLLp6dvQTCSZpEBOxJ8anP7Ju96OVB7KAykZIZ19CrN9lKSojX7g+TJXoP9Pj4OEo0gyDihskQaet/AAdtKTHeQgcM/hJR6lthy3E9X0uQYaUQAXWnjF9m2DgooNVbCh2UbTBK+zflcCoICGoGIAaIDUzN/79QFBOFr/8eH/2NU/+A0ffkwHHVAVEOr2bEp6cq6DAACSHgRFFVAAADD2xYCYR0AxMi+gWbcmYGjdgSptIrZMby6W3HFz6AGG8T0WlVFnkZWp+m0QSDcE2aIEGyI1FSIRzdax3hwp0YIV1vFb',
  'base64'
);

async function settle(promise, signal, grace = 350) {
  const ctl = new AbortController();
  try {
    return await Promise.race([
      promise,
      sleep(grace, undefined, { signal: AbortSignal.any([signal, ctl.signal]) }),
    ]);
  } finally {
    ctl.abort();
  }
}

async function row(ctx, label, fn, timeout = 12000) {
  ctx.signal.throwIfAborted();
  try {
    const outcome = await bounded(ctx.signal, timeout, fn);
    ctx.rowDone(outcome === 'degenerate' ? 'rows_degenerate' : 'rows_done');
  } catch (e) {
    errorLine(`${ctx.name}/${label}`, e);
  }
}

async function sample(
  ctx,
  pg,
  s,
  at,
  signal,
  { script, body, midBody, more, label = s.kind } = {}
) {
  let midResult;
  const hooks = midBody
    ? {
        chunk(r) {
          midResult ??= getBody(pg, r.id, s).then((result) => ({
            ...result,
            terminalAtReply: r.end,
          }));
        },
      }
    : {};
  const o = observe(ctx, pg, s, at, signal, hooks);
  const evaluation = await resultOf(pg.evalPage(script ?? fetchScript(s.url)));
  await settle(o.ended, signal);
  const data = await o.report();
  const getResponseBody = body
    ? o.r.end
      ? await getBody(pg, o.r.id, s)
      : { notAttempted: 'terminal event not observed' }
    : undefined;
  fact(ctx.name, {
    label,
    size: s.size,
    ...data,
    ...more,
    pageError: evaluation?.error,
    getResponseBody,
    firstChunkBody: midBody
      ? midResult
        ? ((await settle(midResult, signal)) ?? 'unresolved: pending')
        : 'no data-bearing chunk'
      : undefined,
  });
}

async function enablePoint(ctx) {
  for (const n of sizes)
    for (const at of [250, early, headers, 50]) {
      await row(ctx, `${n}-${at}`, async (signal) => {
        await sample(ctx, await page(ctx, signal), ctx.site.make('fast', n * MiB), at, signal);
      });
    }
}

async function duringPause(task, signal) {
  return (await settle(task, signal, 500)) ?? { unresolved: 'pending before continueResponse' };
}

async function paused(ctx) {
  for (const n of [1, 64, 256])
    for (const at of ['paused', 'paused+250', 'responseAfterContinue']) {
      await row(ctx, `${n}-${at}`, async (signal) => {
        const pg = await page(ctx, signal);
        const s = ctx.site.make('fast', n * MiB);
        const seen = {
          paused: false,
          requestPausedSeq: null,
          continueSeq: null,
          dataEventsWhilePaused: null,
          dataReceivedEventsWhilePaused: null,
          continueResponse: 'not-sent',
        };
        let networkId;
        let continued = false;
        let received = false;
        let handling;
        const streamAfterContinue = () => {
          if (at === 'responseAfterContinue' && continued && received && networkId)
            o.enable(networkId);
        };
        const o = observe(ctx, pg, s, at, signal, {
          data() {
            if (seen.paused && !continued) seen.dataReceivedEventsWhilePaused++;
          },
          chunk() {
            if (seen.paused && !continued) seen.dataEventsWhilePaused++;
          },
          response() {
            received = true;
            streamAfterContinue();
          },
        });
        const resume = (requestId) =>
          resultOf(pg.send('Fetch.continueResponse', { requestId }).then(() => 'ok'));
        const onPause = async (p) => {
          seen.paused = true;
          seen.requestPausedSeq = ctx.link.observing ? ctx.link.seq : null;
          seen.dataEventsWhilePaused = seen.dataReceivedEventsWhilePaused = 0;
          networkId = p.networkId;
          seen.hasNetworkId = !!networkId;
          const start = now();
          try {
            if (at === 'paused+250') await sleep(250, undefined, { signal });
            if (at !== 'responseAfterContinue' && p.networkId) {
              seen.pauseToCallMs = ms(start);
              await duringPause(o.enable(p.networkId), signal);
            }
            if (n === 1) {
              const body = async (method, requestId) =>
                requestId
                  ? duringPause(
                      resultOf(
                        pg.send(method, { requestId }).then(({ body, base64Encoded }) => ({
                          ok: true,
                          chars: body.length,
                          base64Encoded,
                        }))
                      ),
                      signal
                    )
                  : { error: 'missing networkId' };
              [seen.pausedNetworkBody, seen.pausedFetchBody] = await Promise.all([
                body('Network.getResponseBody', p.networkId),
                body('Fetch.getResponseBody', p.requestId),
              ]);
            }
          } finally {
            seen.heldMs = ms(start);
            continued = true;
            seen.continueSeq = ctx.link.observing ? ++ctx.link.seq : null;
            const resuming = resume(p.requestId);
            streamAfterContinue();
            seen.continueResponse = await resuming;
          }
        };
        const watch = pg.event('Fetch.requestPaused', (p) => {
          if (p.request.url === s.url && !handling) handling = resultOf(onPause(p));
          else void resume(p.requestId);
          return false;
        });
        const cancel = () => watch.cancel();
        signal.addEventListener('abort', cancel, { once: true });
        try {
          await pg.send('Fetch.enable', {
            patterns: [{ urlPattern: '*', requestStage: 'Response' }],
          });
          const evaluation = await resultOf(pg.evalPage(fetchScript(s.url)));
          await settle(o.ended, signal);
          const handled = await handling;
          const data = await o.report();
          if (data.call === 'not-called')
            seen.reason = !seen.paused
              ? 'no-matching-pause'
              : !networkId
                ? 'missing-networkId'
                : (handled?.error ?? 'no-matching-responseReceived');
          fact(ctx.name, {
            size: s.size,
            ...data,
            ...seen,
            streamReplySeq: data.replySeq,
            networkIdMatchesRequest: seen.paused && o.r.id ? networkId === o.r.id : null,
            pauseError: handled?.error,
            pageError: evaluation?.error,
          });
          if (!seen.paused) return 'degenerate';
        } finally {
          cancel();
          signal.removeEventListener('abort', cancel);
        }
      });
    }
}

async function chunks(ctx) {
  for (const n of [64, 256])
    for (const kind of ['fast', 'gzip']) {
      await row(
        ctx,
        `${kind}-${n}`,
        async (signal) => {
          await sample(ctx, await page(ctx, signal), ctx.site.make(kind, n * MiB), early, signal);
        },
        18000
      );
    }
}

const register = `navigator.serviceWorker.register('/sw.js').then(()=>navigator.serviceWorker.ready).then(()=>navigator.serviceWorker.controller?true:new Promise(r=>navigator.serviceWorker.addEventListener('controllerchange',()=>r(true),{once:true})))`;
async function requestClass(ctx, kind, at, signal) {
  const make = ctx.site.make;
  let pg = await page(ctx, signal);
  if (kind === 'sse') return sse(ctx, pg, at, signal);
  const options = {};
  if (kind === 'image' || kind === 'memory-cache')
    Object.assign(options, { bytes: PNG, type: 'image/png' });
  if (kind === 'font') Object.assign(options, { bytes: FONT, type: 'font/woff2' });
  if (['memory-cache', 'disk-cache', 'revalidate'].includes(kind)) options.cache = true;
  const s = make(kind, 2 * MiB, options);
  let script;
  if (options.cache) {
    await pg.evalPage(kind === 'memory-cache' ? imageScript(s.url) : fetchScript(s.url));
    if ((await s.primeFinished) === false) throw new Error('priming response closed before finish');
    s.primeHits = s.hits.length;
    s.sent = s.decoded = s.wireSha = null;
    if (kind === 'disk-cache') {
      await pg.close();
      pg = await page(ctx, signal);
    }
    if (kind === 'revalidate') script = fetchScript(s.url, `{cache:'no-cache'}`);
  }
  if (kind === 'image' || kind === 'memory-cache') script = imageScript(s.url);
  if (kind === 'font')
    script = `new FontFace('StreamProbe','url('+${JSON.stringify(s.url)}+')').load().then(f=>f.status)`;
  if (kind === 'post') script = fetchScript(s.url, `{method:'POST',body:'P'.repeat(${5 * MiB})}`);
  if (kind.startsWith('sw-')) {
    await pg.evalPage(register);
    if (kind === 'sw-body') s.plainSha = sha(s.read(0, s.size));
  }
  if (kind === 'data' || kind === 'blob') {
    const text = 'stream probe URL body';
    s.bytes = Buffer.from(text);
    s.size = s.bytes.length;
    s.read = (o, n) => s.bytes.subarray(o, o + n);
    s.plainSha = sha(s.bytes);
    s.url =
      kind === 'data'
        ? `data:text/plain;base64,${s.bytes.toString('base64')}`
        : await pg.evalPage(`URL.createObjectURL(new Blob([${JSON.stringify(text)}]))`);
  }
  s.controlled = await pg.evalPage('Boolean(navigator.serviceWorker?.controller)');
  if (kind === 'redirect') {
    const final = make('final', s.size, { controlled: s.controlled });
    s.location = final.url;
    s.size = 0;
    s.plainSha = s.wireSha = sha('');
    const hop = observe(ctx, pg, s, at, signal);
    await sample(ctx, pg, final, at, signal, { script: fetchScript(s.url), body: true });
    fact(ctx.name, {
      label: kind,
      ...(await hop.report()),
      getBodyForReusedIdAfterFinal: await getBody(pg, hop.r.id, s),
    });
  } else await sample(ctx, pg, s, at, signal, { script, body: true });
}

async function sse(ctx, pg, at, signal) {
  const s = ctx.site.make('sse', 0, {
    type: 'text/event-stream',
    controlled: await pg.evalPage('Boolean(navigator.serviceWorker?.controller)'),
    bytes: Buffer.from(Array.from({ length: 30 }, (_, i) => `data: ${i}\n\n`).join('')),
  });
  const hooks = {};
  const o = observe(ctx, pg, s, at, signal, hooks);
  await pg.evalPage(`void(window.events=new EventSource(${JSON.stringify(s.url)}))`);
  const snapshots = [];
  const start = now();
  let openBody;
  let openReplyMs = null;
  for (const t of [1000, 2000, 3000]) {
    await sleep(Math.max(0, start + t - now()), undefined, { signal });
    snapshots.push({ ms: ms(start), streamed: o.r.chunkBytes + o.r.bufferedBytes, end: o.r.end });
    if (!openBody)
      openBody = getBody(pg, o.r.id, s).then((result) => {
        openReplyMs = ms(start);
        return result;
      });
  }
  hooks.after = { dataReceived: 0 };
  const beforeClose = o.r.end;
  const openCallSettledBeforeClose = openReplyMs !== null;
  const detached = pg.detached(() => {
    hooks.after.detached = true;
  });
  try {
    await pg.close();
    await settle(o.ended, signal);
  } finally {
    detached.cancel();
  }
  const afterCloseBody = await getBody(pg, o.r.id, s);
  fact(ctx.name, {
    label: 'sse',
    ...(await o.report()),
    snapshots,
    beforeClose,
    eventsAfterClose: hooks.after,
    openBody: (await settle(openBody, signal)) ?? 'pending after close',
    openCallSettledBeforeClose,
    openReplyMs,
    afterCloseBody,
  });
}

async function classes(ctx) {
  for (const kind of [
    'sse',
    'plain',
    'chunked',
    'close',
    'h2',
    'gzip',
    'br',
    'redirect',
    'memory-cache',
    'disk-cache',
    'revalidate',
    'data',
    'blob',
    'image',
    'font',
    'post',
    'sw-body',
    'sw-pass',
  ]) {
    for (const at of [early, headers])
      await row(ctx, `${kind}-${at}`, (signal) => requestClass(ctx, kind, at, signal), 6500);
  }
}

async function textRule(ctx) {
  const types = [
    'text/html; charset=utf-8',
    'text/html; charset=iso-8859-1',
    'text/plain',
    'application/json',
    'application/javascript',
    'text/css',
    'image/svg+xml',
    'application/xml',
    'application/octet-stream',
    'image/png',
    'font/woff2',
    'application/wasm',
    null,
  ];
  for (const type of types)
    await row(ctx, type ?? 'absent', async (signal) => {
      const pg = await page(ctx, signal);
      const text = type === 'application/json' ? '"café"' : 'café';
      const bytes =
        type === 'image/png'
          ? PNG
          : type === 'font/woff2'
            ? FONT
            : type === 'application/wasm'
              ? Buffer.from('0061736d01000000', 'hex')
              : Buffer.from(text, type?.endsWith('8859-1') ? 'latin1' : 'utf8');
      for (const at of ['off', headers])
        await sample(
          ctx,
          pg,
          ctx.site.make('text-rule', bytes.length, {
            type,
            bytes,
            text: bytes.toString(type?.endsWith('8859-1') ? 'latin1' : 'utf8'),
          }),
          at,
          signal,
          { body: true, more: { contentType: type } }
        );
    });
}

async function inspector(ctx) {
  await row(ctx, '64-first-chunk', async (signal) => {
    await sample(ctx, await page(ctx, signal), ctx.site.make('fast', 64 * MiB), headers, signal, {
      label: '64-first-chunk',
      midBody: true,
      body: true,
      more: { limits: 'default' },
    });
  });
  for (const n of [1, 8, 12, 64])
    for (const limits of ['default', 'large'])
      for (const at of ['off', headers]) {
        await row(ctx, `${n}-${limits}-${at}`, async (signal) => {
          const pg = await page(
            ctx,
            signal,
            limits === 'default'
              ? {}
              : { maxTotalBufferSize: 200000000, maxResourceBufferSize: 100000000 }
          );
          const s = ctx.site.make('fast', n * MiB, {
            gate: at === 'off' ? null : Promise.withResolvers(),
          });
          await sample(ctx, pg, s, at, signal, {
            body: true,
            more: { limits },
          });
        });
      }
}

async function navigate(ctx) {
  await row(
    ctx,
    'navigate',
    async (signal) => {
      const s = ctx.site.make('slow', 256 * MiB);
      const pg = await page(ctx, signal);
      let nav;
      const hooks = {
        chunk() {
          nav ??= resultOf(
            sleep(500, undefined, { signal }).then(() => {
              hooks.after = {
                dataReceived: 0,
                bytesAtNavigation: o.r.chunkBytes + o.r.bufferedBytes,
              };
              return pg.send('Page.navigate', { url: 'about:blank' });
            })
          );
        },
      };
      const o = observe(ctx, pg, s, headers, signal, hooks);
      const evaluation = resultOf(pg.evalPage(fetchScript(s.url)));
      await Promise.race([o.ended, evaluation]);
      await settle(o.ended, signal, 750);
      await nav;
      fact(ctx.name, {
        ...(await o.report()),
        afterNavigate: hooks.after ?? null,
        getResponseBody: await getBody(pg, o.r.id, s),
      });
    },
    16500
  );
}

async function reader(ctx) {
  for (const stall of [false, true])
    await row(
      ctx,
      stall ? 'pause' : 'baseline',
      async (signal) => {
        const s = ctx.site.make('fast', 256 * MiB);
        const pg = await page(ctx, signal);
        const tcp = ctx.link.tcp;
        const log = { stall, paused: false };
        let resumed;
        const start = now();
        const hooks = {
          chunk(r) {
            if (!stall || resumed || r.chunkBytes + r.bufferedBytes < 20 * MiB) return;
            if (!tcp) throw new Error('websocket transport socket unavailable');
            const bytes = r.chunkBytes;
            const tcpBefore = tcp.bytesRead;
            log.paused = true;
            tcp.pause();
            resumed = resultOf(
              (async () => {
                try {
                  await sleep(5000, undefined, { signal });
                } finally {
                  log.processedDuringPause = r.chunkBytes - bytes;
                  log.socketBytesDuringPause = tcp.bytesRead - tcpBefore;
                  tcp.resume();
                }
                const before = tcp.bytesRead;
                const chunksBefore = r.chunkBytes;
                await sleep(100, undefined, { signal });
                log.first100msSocketBytes = tcp.bytesRead - before;
                log.first100msChunkBytes = r.chunkBytes - chunksBefore;
              })()
            );
          },
        };
        const o = observe(ctx, pg, s, headers, signal, hooks);
        try {
          const evaluation = resultOf(pg.evalPage(fetchScript(s.url)));
          await Promise.race([evaluation, o.ended, ctx.link.closed]);
          await resumed;
          await settle(Promise.race([o.ended, ctx.link.closed]), signal, 2500);
          fact(ctx.name, { ...(await o.report()), ...log, close: ctx.link.closeEvent });
        } finally {
          tcp?.resume();
          fact(ctx.name, {
            ...log,
            close: ctx.link.closeEvent,
            end: o.r.end,
            chunkBytes: o.r.chunkBytes,
            wallMs: ms(start),
          });
        }
      },
      20000
    );
}

async function overhead(ctx) {
  for (const stream of [false, true])
    await row(ctx, String(stream), async (signal) => {
      const pg = await page(ctx, signal);
      const urls = Array.from({ length: 200 }, () => ctx.site.make('small', 4096).url);
      const wanted = new Set(urls);
      const calls = [];
      const latency = [];
      const errors = {};
      let requests = 0;
      const watch = pg.event('Network.requestWillBeSent', (p) => {
        if (!signal.aborted && wanted.has(p.request.url)) {
          requests++;
          if (stream) {
            const start = now();
            calls.push(
              pg
                .send('Network.streamResourceContent', { requestId: p.requestId })
                .catch((e) => {
                  const message = reason(e);
                  errors[message] = (errors[message] ?? 0) + 1;
                })
                .finally(() => latency.push(ms(start)))
            );
          }
        }
        return false;
      });
      try {
        const pageResult = await pg.evalPage(
          `(async()=>{const start=performance.now();const outcomes=await Promise.allSettled(${JSON.stringify(urls)}.map(u=>fetch(u).then(r=>r.body.pipeTo(new WritableStream()))));return {wallMs:performance.now()-start,fetchErrors:outcomes.filter(r=>r.status==='rejected').length}})()`
        );
        await Promise.all(calls);
        fact(ctx.name, { stream, requests, pageResult, callMs: stats(latency), errors });
      } finally {
        watch.cancel();
      }
    });
}

const groups = [
  ['paused', 45000, paused],
  ['enable-point', 35000, enablePoint],
  ['chunks', 25000, chunks],
  ['classes', 43000, classes],
  ['text-rule', 12000, textRule],
  ['inspector', 26000, inspector],
  ['navigate', 18000, navigate],
  ['reader', 27000, reader],
  ['overhead', 9000, overhead],
];

async function measureGroup(name, wsUrl, budget, rowDone) {
  const group = groups.find(([key]) => key === name);
  await bounded(null, budget, async (signal) => {
    const site = await fixture(name === 'classes', signal);
    const link = await transport({ wsUrl }, signal);
    await group[2]({ name, site, link, signal, wsUrl, rowDone });
  });
}

async function isolated(name, wsUrl, budget, signal, progress) {
  signal.throwIfAborted();
  const child = fork(import.meta.filename, ['--measure'], {
    silent: true,
    execArgv: ['--max-old-space-size=1024'],
  });
  const kill = () => child.kill('SIGKILL');
  signal.addEventListener('abort', kill, { once: true });
  const lines = createInterface({ input: child.stdout });
  lines.on('line', (line) => {
    if (line.startsWith('HAR-STREAM-PROBE ')) console.log(line);
  });
  child.on('message', (outcome) => {
    if (outcome === 'rows_done' || outcome === 'rows_degenerate') progress(outcome);
  });
  child.stderr.resume();
  try {
    await new Promise((resolve, reject) => {
      child.once('error', reject);
      child.once('close', (code, why) =>
        code === 0 ? resolve() : reject(new Error(`measurement child exited ${code ?? why}`))
      );
      child.send({ name, wsUrl, budget }, (error) => {
        if (error) reject(error);
      });
    });
  } finally {
    signal.removeEventListener('abort', kill);
    kill();
    lines.close();
  }
}

if (process.argv[2] === '--measure' && process.send) {
  process.once('disconnect', () => process.exit(0));
  process.once('message', async ({ name, wsUrl, budget }) => {
    try {
      await measureGroup(name, wsUrl, budget, (outcome) => process.send(outcome));
    } catch (e) {
      errorLine(name, e);
    }
    process.stdout.write('', () => process.exit(0));
  });
} else
  for (const [name, budget] of groups)
    chromeTest(`stream observation: ${name}`, { skip: !process.env.CI }, async () => {
      let browser;
      const counts = { rows_done: 0, rows_degenerate: 0 };
      try {
        try {
          browser = await launchBrowser([
            '--ignore-certificate-errors',
            '--no-proxy-server',
            '--host-resolver-rules=MAP stream-probe.test 127.0.0.1, MAP * ~NOTFOUND, EXCLUDE 127.0.0.1',
          ]);
        } catch (e) {
          errorLine(name, e);
          throw e;
        }
        try {
          await bounded(null, budget, (signal) =>
            isolated(name, browser.wsUrl, budget, signal, (outcome) => {
              counts[outcome]++;
            })
          );
        } catch (e) {
          errorLine(name, e);
        }
      } finally {
        fact(name, counts);
        try {
          await browser?.close();
        } catch (e) {
          errorLine(`${name}/close`, e);
        }
      }
    });
