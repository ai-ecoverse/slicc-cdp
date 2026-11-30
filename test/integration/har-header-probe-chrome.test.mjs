import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createServer as createSecureServer } from 'node:https';
import { setTimeout as delay } from 'node:timers/promises';
import { launchBrowser, rawSocket } from './browser.mjs';
import { chromeTest } from './chrome-policy.mjs';

const budget = 13000;
const drainMs = 500;
const hosts = {
  http: 'plain.header-probe.test',
  tls: 'app.header-probe.test',
  peer: 'peer.header-probe.test',
  other: 'other-header-probe.test',
};
const sensitive = ['cookie', 'authorization', 'set-cookie'];
const authorization = { Authorization: 'Bearer probe-token-1' };
const early = 'requestWillBeSent';
const received = 'responseReceived';
const extra = 'ExtraInfo';
const names = [
  early,
  early + extra,
  received,
  received + extra,
  'requestServedFromCache',
  'resourceChangedPriority',
  'responseReceivedEarlyHints',
  'dataReceived',
  'loadingFinished',
  'loadingFailed',
];
const fact = (group, fields) =>
  console.log(`HAR-HEADER-PROBE ${JSON.stringify({ group, ...fields })}`);

class ProbeError extends Error {}

function headers(fields = {}) {
  const entries = Object.entries(fields).map(([k, v]) => [k.toLowerCase(), v]);
  const names = [...new Set(entries.map(([k]) => k))].sort();
  return {
    names,
    ...Object.fromEntries(
      sensitive.map((k) => {
        const matches = entries.filter(([key]) => key === k);
        return [
          k,
          {
            present: matches.length > 0,
            bytes: matches.reduce((n, [, value]) => n + Buffer.byteLength(String(value)), 0),
          },
        ];
      })
    ),
  };
}

function response(r) {
  return {
    headers: headers(r.headers),
    status: r.status,
    headersText: Object.hasOwn(r, 'headersText'),
    fromDiskCache: r.fromDiskCache ?? null,
    fromMemoryCache: r.fromMemoryCache ?? null,
    fromServiceWorker: r.fromServiceWorker ?? null,
    fromPrefetchCache: r.fromPrefetchCache ?? null,
  };
}

function cookies(list) {
  if (!list) return null;
  return {
    count: list.length,
    blockedReasons: list.map((c) => c.blockedReasons ?? []),
    ...(list.some((c) => c.exemptionReason) && {
      exemptionReasons: list.map((c) => c.exemptionReason ?? null),
    }),
  };
}

function eventFields(name, p) {
  if (name === early)
    return {
      httpMethod: p.request.method,
      type: p.type,
      headers: headers(p.request.headers),
      redirectHasExtraInfo: p.redirectHasExtraInfo ?? null,
      ...(p.redirectResponse && { redirectResponse: response(p.redirectResponse) }),
    };
  if (name === received) return { ...response(p.response), hasExtraInfo: p.hasExtraInfo ?? null };
  if (name === early + extra)
    return { headers: headers(p.headers), associatedCookies: cookies(p.associatedCookies) };
  if (name === received + extra)
    return {
      headers: headers(p.headers),
      blockedCookies: cookies(p.blockedCookies),
      ...(p.exemptedCookies && { exemptedCookies: cookies(p.exemptedCookies) }),
      statusCode: p.statusCode,
      headersText: Object.hasOwn(p, 'headersText'),
    };
  if (name === 'loadingFailed')
    return {
      errorText: /^net::ERR_[A-Z0-9_]+\b/.exec(p.errorText)?.[0] ?? 'redacted',
      blockedReason: p.blockedReason ?? null,
      corsError: p.corsErrorStatus?.corsError ?? null,
      canceled: p.canceled ?? null,
    };
  if (name === 'responseReceivedEarlyHints') return { headers: headers(p.headers) };
  return {};
}

function summary() {
  const rows = (kinds) =>
    Object.fromEntries(kinds.map((k) => [k, Object.fromEntries(sensitive.map((h) => [h, false]))]));
  return {
    request: rows([early, early + extra]),
    response: rows([received, received + extra, 'redirectResponse', 'responseReceivedEarlyHints']),
    via_other_session: false,
  };
}

function record(result, name, fields, viaOtherSession) {
  const mark = (row, headers) => {
    for (const h of sensitive) row[h] ||= headers[h].present;
  };
  if (fields.headers) mark(result.request[name] ?? result.response[name], fields.headers);
  if (fields.redirectResponse)
    mark(result.response.redirectResponse, fields.redirectResponse.headers);
  result.via_other_session ||= viaOtherSession;
}

function describeRequest(group, { routes, visit, session }) {
  const path = routes[0]?.split('/')[1];
  if (!path) return { role: 'unrouted' };
  if (routes.length > 1)
    return { role: 'redirect-chain', hops: routes.map((route, i) => ({ hop: i + 1, route })) };
  if (path === 'include' || path === 'strict')
    return { role: 'observed', same_site: path === 'include' };
  if (path === 'page')
    return { role: group === 'PLAIN' && visit > 1 ? 'observed-navigation' : 'setup-navigation' };
  if (path.endsWith('.js')) return { role: 'worker-script' };
  if (['seed', 'cross-seed'].includes(path) || (group === 'CACHED' && visit === 1))
    return { role: 'priming' };
  return { role: session === 'page' ? 'observed' : 'worker-fetch' };
}

function trace(group) {
  const events = [];
  const requests = new Map();
  const visits = new Map();
  return {
    add(session, name, p, route) {
      const key = `${session}:${p.requestId}`;
      if (!requests.has(key))
        requests.set(key, { session, requestId: p.requestId, routes: [], cache_hit: false });
      const req = requests.get(key);
      req.sawMain ||= name === early || name === received;
      if (route) {
        if (!req.routes.length) {
          const label = `${session}:${route}`;
          req.visit = (visits.get(label) ?? 0) + 1;
          visits.set(label, req.visit);
        }
        if (name === early || !req.routes.length) req.routes.push(route);
      }
      const fields = eventFields(name, p);
      req.cache_hit ||= Boolean(
        name === 'requestServedFromCache' ||
          fields.fromDiskCache ||
          fields.fromMemoryCache ||
          fields.fromPrefetchCache
      );
      events.push({ req, name, fields, route, hop: route && req.routes.length });
    },
    report(complete) {
      const routed = Map.groupBy(
        [...requests.values()].filter((req) => req.routes.length),
        (req) => req.requestId
      );
      const byRequest = new Map();
      const rollup = summary();
      const bySession = {};
      let observed = 0;
      let unroutedExtraInfo = 0;
      for (const [index, { req, name, fields, route, hop }] of events.entries()) {
        const { session, requestId } = req;
        let owner = req;
        if (!req.routes.length) {
          if (!name.endsWith(extra)) continue;
          const candidates = routed.get(requestId) ?? [];
          if (!req.sawMain && candidates.length === 1) owner = candidates[0];
          else unroutedExtraInfo++;
        }
        const viaOtherSession = owner !== req;
        if (!byRequest.has(owner)) byRequest.set(owner, { seen: {}, ...summary() });
        const perRequest = byRequest.get(owner);
        perRequest.seen[name] = (perRequest.seen[name] ?? 0) + 1;
        record(perRequest, name, fields, viaOtherSession);
        record(rollup, name, fields, viaOtherSession);
        observed++;
        const counts = (bySession[session] ??= {});
        counts[name] = (counts[name] ?? 0) + 1;
        fact(group, {
          seq: index + 1,
          session,
          requestId,
          routes: owner.routes,
          visit: owner.visit,
          ...(viaOtherSession && {
            via_other_session: true,
            requestSession: owner.session,
            matchedBy: 'requestId',
          }),
          ...(!owner.routes.length && { unrouted: true }),
          method: `Network.${name}`,
          ...(route && { route }),
          ...(hop && owner.routes.length > 1 && { hop }),
          ...fields,
          ...(name === received && { cache_hit: owner.cache_hit }),
        });
      }
      for (const [req, result] of byRequest) {
        fact(group, {
          kind: 'request-summary',
          session: req.session,
          requestId: req.requestId,
          routes: req.routes,
          visit: req.visit,
          ...describeRequest(group, req),
          ...result,
        });
      }
      fact(group, {
        kind: 'summary',
        complete,
        observed,
        bySession,
        unroutedExtraInfo,
        unmatchedEvents: events.length - observed + unroutedExtraInfo,
        drainMs,
        ...rollup,
      });
    },
  };
}

function serviceWorker() {
  self.oninstall = (e) => e.waitUntil(self.skipWaiting());
  self.onactivate = (e) => e.waitUntil(self.clients.claim());
  self.onfetch = (e) => {
    const path = new URL(e.request.url).pathname;
    if (path === '/synthetic')
      e.respondWith(
        new Response('synthetic', { headers: { 'Set-Cookie': 'probe-sw=probe-cookie' } })
      );
    if (path === '/pass') e.respondWith(fetch(e.request));
  };
}

function dedicatedWorker() {
  self.onmessage = async () => {
    try {
      for (const path of ['/seed', '/echo']) await (await fetch(path)).text();
      self.postMessage(true);
    } catch {
      self.postMessage(false);
    }
  };
}

async function fixture(ctx) {
  const origins = new Map();
  const site = { wire: [] };
  async function listen(tls, labels) {
    const serve = (req, res) => {
      try {
        const path = req.url;
        const fields = { 'Cache-Control': 'no-store', 'Content-Type': 'text/plain' };
        let status = 200;
        let body = 'ok';
        if (path === '/page') {
          fields['Content-Type'] = 'text/html';
          body = '<!doctype html><title>header probe</title><link rel="icon" href="data:,">';
        } else if (path === '/sw.js' || path === '/worker.js') {
          fields['Content-Type'] = 'text/javascript';
          body = `(${path === '/sw.js' ? serviceWorker : dedicatedWorker})()`;
        } else if (path === '/seed') {
          fields['Set-Cookie'] = [
            'probe-http=probe-cookie; Path=/; HttpOnly',
            'probe-lax=probe-cookie; Path=/; SameSite=Lax',
          ];
          if (tls) fields['Set-Cookie'].push('probe-secure=probe-cookie; Path=/; Secure');
        } else if (path === '/redirect') {
          status = 302;
          fields.Location = '/final';
          fields['Set-Cookie'] = 'probe-redirect=probe-cookie; Path=/';
        } else if (path === '/fresh' || path === '/etag') {
          fields['Cache-Control'] = 'max-age=60';
          fields['Set-Cookie'] = 'probe-cache=probe-cookie; Path=/';
          if (path === '/etag') {
            fields.ETag = '"probe-etag"';
            if (req.headers['if-none-match'] === fields.ETag) status = 304;
          }
          site.wire.push(status);
        } else if (path === '/cross-seed') {
          fields['Set-Cookie'] = [
            'probe-none=probe-cookie; Path=/; SameSite=None; Secure',
            'probe-strict=probe-cookie; Path=/; SameSite=Strict; Secure',
          ];
        } else if (path === '/include' || path === '/strict') {
          if (origins.has(req.headers.origin))
            fields['Access-Control-Allow-Origin'] = req.headers.origin;
          fields['Access-Control-Allow-Credentials'] = 'true';
          if (path === '/strict')
            fields['Set-Cookie'] =
              'probe-cross-write=probe-cookie; Path=/; SameSite=Strict; Secure';
        } else if (path === '/pass') fields['Set-Cookie'] = 'probe-pass=probe-cookie; Path=/';
        else if (!['/echo', '/auth-fetch', '/auth-xhr', '/final'].includes(path)) status = 404;
        if (!ctx.signal.aborted)
          fact(ctx.name, {
            kind: 'server',
            path: status === 404 ? 'other' : path,
            ...(['/include', '/strict'].includes(path) && {
              same_site:
                req.headers.origin === site.tls
                  ? true
                  : req.headers.origin === site.other
                    ? false
                    : null,
            }),
            status,
            cookie: Object.hasOwn(req.headers, 'cookie'),
            authorization: Object.hasOwn(req.headers, 'authorization'),
          });
        res.writeHead(status, fields);
        res.end(body);
      } catch {
        res.destroy();
        ctx.fail('fixture response');
      }
    };
    const pem = (name) => readFile(new URL(`./fixtures/tls/${name}.pem`, import.meta.url));
    const server = tls
      ? createSecureServer({ key: await pem('key'), cert: await pem('cert') }, serve)
      : createServer(serve);
    ctx.signal.throwIfAborted();
    server.on('error', () => ctx.fail('fixture server'));
    ctx.signal.addEventListener('abort', () => server.closeAllConnections(), { once: true });
    await new Promise((resolve) =>
      server.listen({ port: 0, host: '127.0.0.1', signal: ctx.signal }, resolve)
    );
    for (const key of labels) {
      site[key] = `${tls ? 'https' : 'http'}://${hosts[key]}:${server.address().port}`;
      origins.set(site[key], key);
    }
  }
  if (['PLAIN', 'AUTHORIZATION', 'REDIRECT CHAIN', 'CACHED'].includes(ctx.name))
    await listen(false, ['http']);
  if (ctx.name === 'PLAIN' || !site.http) await listen(true, ['tls', 'peer', 'other']);
  site.route = (url) => {
    if (!URL.canParse(url)) return null;
    const { origin, pathname } = new URL(url);
    return origins.has(origin) ? `${origins.get(origin)}${pathname}` : null;
  };
  return site;
}

async function openPage(ctx, raw, site) {
  const send = async (method, params, sessionId) => {
    ctx.signal.throwIfAborted();
    try {
      const result = await raw.send(method, params, sessionId);
      ctx.signal.throwIfAborted();
      return result;
    } catch (error) {
      const code = /"code":(-?\d+)/.exec(error.message)?.[1];
      throw new ProbeError(`${method} failed${code ? ` (${code})` : ''}`);
    }
  };
  const watch = (method, sid, handler) => {
    const w = raw.event(method, sid, (p) => {
      if (!ctx.signal.aborted) {
        try {
          handler(p);
        } catch {
          ctx.fail(`observing ${method}`);
        }
      }
      return false;
    });
    ctx.signal.addEventListener('abort', w.cancel, { once: true });
  };
  const enable = (sid, session) => {
    for (const name of names)
      watch(`Network.${name}`, sid, (p) => {
        ctx.trace.add(session, name, p, site.route(p.request?.url ?? p.response?.url));
      });
    return send('Network.enable', {}, sid);
  };
  const { targetId } = await send('Target.createTarget', { url: 'about:blank', background: true });
  const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
  const page = (method, params) => send(method, params, sessionId);
  await page('Page.enable');
  await page('Page.setLifecycleEventsEnabled', { enabled: true });
  await enable(sessionId, 'page');
  return {
    async attempt(action) {
      try {
        await action();
      } catch (e) {
        ctx.signal.throwIfAborted();
        ctx.error(e);
      }
    },
    async navigate(origin) {
      ctx.stage = `navigate ${site.route(`${origin}/page`)}`;
      const loaded = new Set();
      let loaderId;
      const load = raw.event('Page.lifecycleEvent', sessionId, (p) => {
        if (p.name !== 'load') return false;
        loaded.add(p.loaderId);
        return p.loaderId === loaderId;
      });
      try {
        const nav = await page('Page.navigate', { url: `${origin}/page` });
        if (nav.errorText || !nav.loaderId) throw new ProbeError('navigation failed');
        loaderId = nav.loaderId;
        if (!loaded.has(loaderId)) await ctx.wait(load.seen);
      } finally {
        load.cancel();
      }
    },
    async evaluate(label, fn, ...args) {
      ctx.stage = label;
      const expression = `(${fn})(...${JSON.stringify(args)})`;
      const r = await page('Runtime.evaluate', {
        expression,
        awaitPromise: true,
        returnByValue: true,
      });
      if (r.exceptionDetails) throw new ProbeError('page script threw');
      return r.result.value;
    },
    async attachServiceWorker() {
      ctx.stage = 'attach controlling service worker';
      const { targetInfos } = await send('Target.getTargets', {
        filter: [{ type: 'service_worker' }],
      });
      const target = targetInfos.find((t) => t.url === `${site.tls}/sw.js`);
      if (!target) throw new ProbeError('no fixture service worker target');
      const { sessionId: sid } = await send('Target.attachToTarget', {
        targetId: target.targetId,
        flatten: true,
      });
      await enable(sid, 'service_worker');
    },
    async autoAttachWorker() {
      ctx.stage = 'auto-attach dedicated worker';
      watch('Target.attachedToTarget', sessionId, (p) => {
        if (p.targetInfo.type !== 'worker') return;
        void enable(p.sessionId, 'worker')
          .then(() => send('Runtime.runIfWaitingForDebugger', {}, p.sessionId))
          .catch(() => ctx.fail('enable or resume dedicated worker'));
      });
      await page('Target.setAutoAttach', {
        autoAttach: true,
        waitForDebuggerOnStart: true,
        flatten: true,
        filter: [{ type: 'worker' }],
      });
    },
  };
}

const fetchBody = async (url, options) => {
  const r = await fetch(url, options);
  await r.text();
  return r.status;
};
const get = (pg, path, options = {}) =>
  pg.evaluate(`fetch ${new URL(path, 'https://probe.test').pathname}`, fetchBody, path, options);

const groups = {
  async PLAIN(pg, site) {
    for (const origin of [site.http, site.tls])
      await pg.attempt(async () => {
        await pg.navigate(origin);
        await get(pg, '/seed');
        await get(pg, '/echo');
        await pg.navigate(origin);
      });
  },
  async AUTHORIZATION(pg) {
    await pg.attempt(() => get(pg, '/auth-fetch', { headers: authorization }));
    await pg.evaluate(
      'authorization XHR',
      (auth) =>
        new Promise((resolve, reject) => {
          const xhr = new XMLHttpRequest();
          xhr.open('GET', '/auth-xhr');
          xhr.setRequestHeader('Authorization', auth);
          xhr.onload = () => resolve(xhr.status);
          xhr.onerror = () => reject(new Error('XHR failed'));
          xhr.send();
        }),
      authorization.Authorization
    );
  },
  async 'REDIRECT CHAIN'(pg) {
    await get(pg, '/redirect', { headers: authorization });
  },
  async CACHED(pg, site) {
    await get(pg, '/seed');
    for (const path of ['/fresh', '/etag'])
      await pg.attempt(async () => {
        await get(pg, path);
        const start = site.wire.length;
        const status = await get(pg, path, path === '/etag' ? { cache: 'no-cache' } : {});
        const wireStatuses = site.wire.slice(start);
        fact('CACHED', {
          kind: 'repeat',
          path,
          visit: 2,
          status,
          wireStatuses,
          cache_hit: status === 200 && !wireStatuses.length,
        });
      });
  },
  async 'SERVICE WORKER'(pg) {
    await pg.evaluate('register and claim', async () => {
      const sw = navigator.serviceWorker;
      await sw.register('/sw.js');
      await sw.ready;
      if (!sw.controller)
        await new Promise((resolve) =>
          sw.addEventListener('controllerchange', resolve, { once: true })
        );
    });
    await pg.attempt(() => pg.attachServiceWorker());
    await pg.attempt(() => get(pg, '/seed'));
    await pg.attempt(() => get(pg, '/synthetic'));
    await get(pg, '/pass');
  },
  async 'DEDICATED WORKER'(pg) {
    await pg.autoAttachWorker();
    const ok = await pg.evaluate(
      'worker seed and echo',
      () =>
        new Promise((resolve, reject) => {
          const worker = new Worker('/worker.js');
          worker.onmessage = (e) => resolve(e.data);
          worker.onerror = () => reject(new Error('worker failed'));
          worker.postMessage(true);
        })
    );
    if (!ok) throw new ProbeError('worker fetch failed');
  },
  async 'CROSS-ORIGIN'(pg, site) {
    await pg.navigate(site.peer);
    await get(pg, '/cross-seed');
    for (const [origin, path] of [
      [site.tls, '/include'],
      [site.other, '/strict'],
    ])
      await pg.attempt(async () => {
        await pg.navigate(origin);
        await get(pg, site.peer + path, { credentials: 'include' });
      });
  },
};

async function measure(ctx, browser) {
  ctx.stage = 'fixture';
  const site = await fixture(ctx);
  ctx.signal.throwIfAborted();
  ctx.stage = 'raw socket';
  const raw = await rawSocket(browser.wsUrl);
  try {
    ctx.stage = 'page setup';
    const pg = await ctx.wait(openPage(ctx, raw, site));
    if (!['PLAIN', 'CROSS-ORIGIN'].includes(ctx.name)) await pg.navigate(site.http ?? site.tls);
    await ctx.wait(groups[ctx.name](pg, site));
    ctx.stage = 'late event drain';
    await delay(drainMs, undefined, { signal: ctx.signal });
  } finally {
    raw.close();
  }
}

async function observe(name, action) {
  const ctl = new AbortController();
  const stopped = Promise.withResolvers();
  let errors = 0;
  const ctx = {
    name,
    signal: ctl.signal,
    trace: trace(name),
    stage: 'launch',
    wait: (promise) => Promise.race([stopped.promise, promise]),
    fail: (message) => stopped.reject(new ProbeError(message)),
    error(e) {
      errors++;
      fact(name, {
        kind: 'error',
        stage: ctx.stage,
        error: e instanceof ProbeError ? e.message : 'operation failed',
      });
    },
  };
  const timer = setTimeout(() => ctx.fail('group deadline'), budget);
  try {
    await ctx.wait(action(ctx));
  } catch (e) {
    ctx.error(e);
  } finally {
    clearTimeout(timer);
    ctl.abort();
    ctx.trace.report(errors === 0);
  }
}

for (const name of Object.keys(groups))
  chromeTest(`header observation: ${name}`, { skip: !process.env.CI }, () =>
    observe(name, async (ctx) => {
      const browser = await launchBrowser(
        [
          '--ignore-certificate-errors',
          '--no-proxy-server',
          `--host-resolver-rules=${[...Object.values(hosts).map((host) => `MAP ${host} 127.0.0.1`), 'MAP * ~NOTFOUND', 'EXCLUDE 127.0.0.1'].join(', ')}`,
        ],
        { signal: ctx.signal, deadlineAt: Date.now() + budget }
      );
      try {
        ctx.signal.throwIfAborted();
        await ctx.wait(measure(ctx, browser));
        ctx.stage = 'browser close';
      } finally {
        await browser.close();
      }
    })
  );
