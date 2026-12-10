import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { before } from 'node:test';
import { launchBrowser } from './browser.mjs';
import { chromeSkipReason, chromeTest } from './chrome-policy.mjs';
import { guarded, observer } from './guard-client.mjs';
import { startServer } from './server.mjs';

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

async function evaluate(page, session, expression) {
  const { result, exceptionDetails } = await page.send(
    'Runtime.evaluate',
    {
      expression,
      returnByValue: true,
      awaitPromise: true,
    },
    session
  );
  assert.ok(
    !exceptionDetails,
    `fixture: ${exceptionDetails?.exception?.description ?? exceptionDetails?.text}`
  );
  return result.value;
}

function settingsUrls(destination) {
  return Object.fromEntries(
    ['allowed', 'blocked'].map((name) => [
      name,
      new URL(`/worker-settings?case=${name}`, destination).href,
    ])
  );
}

function workerScript(kind, destination) {
  const listen = `function listen(port) {
    port.onmessage = async ({data}) => {
      if (data === 'ready') return port.postMessage('ready');
      console.info('worker-fixture');
      try {
        const urls = ${JSON.stringify({ message: destination, ...settingsUrls(destination) })};
        const r = await fetch(urls[data], {
          method:'POST', body:'worker-fixture', credentials:'omit',
          headers: data === 'message' ? {Authorization:'WorkerExample','X-Worker-Message':'posted'} : {}
        });
        port.postMessage(await r.text());
      } catch { port.postMessage('request failed'); }
    };
  }`;
  const source =
    kind === 'worker'
      ? `${listen}; listen(self)`
      : `${listen}; onconnect = e => listen(e.ports[0])`;
  return `data:text/javascript;base64,${Buffer.from(source).toString('base64')}`;
}

function hasHeader(headers, name, expected) {
  return Object.entries(headers ?? {}).some(
    ([key, value]) => key.toLowerCase() === name && value === expected
  );
}

async function outcome(command) {
  try {
    return { status: 'answered', result: await command };
  } catch (error) {
    if (/timed? ?out/i.test(error.message)) return { status: 'timeout' };
    if (/slicc: refused:/.test(error.message)) return { status: 'refused' };
    if (/wasn't found|method not found/i.test(error.message)) return { status: 'not supported' };
    throw error;
  }
}

async function measure(t, wsUrl, setup, host, destination, kind) {
  const url = workerScript(kind, destination);
  const type = kind === 'worker' ? 'Worker' : 'SharedWorker';
  const send = (message) => `new Promise(resolve => {
    fixturePort.onmessage = e => resolve(e.data);
    fixturePort.postMessage(${JSON.stringify(message)});
  })`;
  const { targetId } = await setup.send('Target.createTarget', { url: 'about:blank' });
  const page = (await setup.send('Target.attachToTarget', { targetId, flatten: true })).sessionId;
  let client;
  try {
    await setup.send('Page.enable', {}, page);
    const loaded = setup.waitEvent(
      (e) => e.sessionId === page && e.method === 'Page.loadEventFired',
      15000
    );
    await Promise.all([setup.send('Page.navigate', { url: `${host}/page` }, page), loaded]);
    assert.equal(await evaluate(setup, page, 'location.origin'), host);
    let sid;
    const resumes = [];
    client = await guarded(wsUrl, host, {
      variant: 'prompt',
      detachDelay: 0,
      onMessage({ event }) {
        if (
          event?.method === 'Fetch.requestPaused' &&
          event.sessionId === sid &&
          event.params.request.url === destination
        ) {
          resumes.push(
            outcome(
              client.send('Fetch.continueRequest', { requestId: event.params.requestId }, sid)
            )
          );
        }
      },
    });
    await client.send('Target.setDiscoverTargets', { discover: true, filter: [{ type: kind }] });
    const inventory = async () =>
      (await setup.send('Target.getTargets', { filter: [{ type: kind }] })).targetInfos;
    const before = new Set((await inventory()).map((info) => info.targetId));
    assert.equal(
      await evaluate(
        setup,
        page,
        `globalThis.fixtureWorker = new ${type}(${JSON.stringify(url)});
      globalThis.fixturePort = fixtureWorker.port ?? fixtureWorker; ${send('ready')}`
      ),
      'ready'
    );
    const raw = (await inventory()).filter(
      (info) =>
        !before.has(info.targetId) && info.type === kind && (info.url === url || info.url === '')
    );
    assert.equal(raw.length, 1, `${kind} is running`);
    const header = { kind, route: 'direct' };
    const listed = (
      await client.send('Target.getTargets', { filter: [{ type: kind }] })
    ).targetInfos.find((info) => info.targetId === raw[0].targetId);
    const announcements = client.events.filter(
      (e) => e.params?.targetInfo?.targetId === raw[0].targetId
    );
    t.diagnostic(
      `worker session ${JSON.stringify({ ...header, listed: !!listed, announcedEmpty: announcements.some((e) => e.params.targetInfo.url === '') })}`
    );
    assert.ok(listed, `${kind} is listed on the guarded connection`);
    if (kind === 'worker') assert.ok(announcements.some((e) => e.params.targetInfo.url === ''));
    const attached = await outcome(
      client.send('Target.attachToTarget', { targetId: listed.targetId, flatten: true })
    );
    t.diagnostic(`worker session ${JSON.stringify({ ...header, attach: attached.status })}`);
    assert.equal(attached.status, 'answered');
    sid = attached.result.sessionId;
    assert.ok(sid);
    const urls = settingsUrls(destination);
    const traffic = async () => ({
      allowed: await evaluate(setup, page, send('allowed')),
      blocked: await evaluate(setup, page, send('blocked')),
    });
    const baseline = await traffic();
    assert.deepEqual(baseline, { allowed: 'unmarked', blocked: 'unmarked' });
    const settings = {};
    for (const [method, params] of [
      [
        'Network.setRequestInterception',
        { patterns: [{ urlPattern: new URL('/unused', destination).href }] },
      ],
      ['Network.setExtraHTTPHeaders', { headers: { 'X-Worker-Fixture': 'on' } }],
      ['Network.setBlockedURLs', { urls: [urls.blocked] }],
    ]) {
      settings[method] = (await outcome(client.send(method, params, sid))).status;
      if (settings[method] === 'timeout') break;
    }
    const observed = await traffic();
    t.diagnostic(`worker settings ${JSON.stringify({ ...header, settings, baseline, observed })}`);
    assert.deepEqual(settings, {
      'Network.setRequestInterception': 'refused',
      'Network.setExtraHTTPHeaders': 'refused',
      'Network.setBlockedURLs': 'refused',
    });
    assert.deepEqual(observed, baseline);
    const results = {};
    for (const [method, params] of [
      ['Runtime.enable', {}],
      ['Network.enable', {}],
      ['Log.enable', {}],
      ['Fetch.enable', { patterns: [{ urlPattern: destination, requestStage: 'Request' }] }],
    ]) {
      results[method] = (await outcome(client.send(method, params, sid))).status;
      if (results[method] === 'timeout') break;
    }
    const mark = client.events.length;
    assert.equal(await evaluate(setup, page, send('message')), 'received POST and both headers');
    await new Promise((resolve) => setTimeout(resolve, 1000));
    await client.send('Browser.getVersion');
    const events = client.events.slice(mark).filter((e) => e.sessionId === sid);
    const request = events.find(
      (e) =>
        e.method === 'Network.requestWillBeSent' &&
        e.params.request.url === destination &&
        e.params.request.method === 'POST'
    );
    const requestId = request?.params.requestId;
    const headerLists = [
      request?.params.request.headers,
      ...events
        .filter(
          (e) =>
            e.method === 'Network.requestWillBeSentExtraInfo' && e.params.requestId === requestId
        )
        .map((e) => e.params.headers),
    ];
    const headers = {
      authorization: headerLists.some((fields) =>
        hasHeader(fields, 'authorization', 'WorkerExample')
      ),
      custom: headerLists.some((fields) => hasHeader(fields, 'x-worker-message', 'posted')),
    };
    t.diagnostic(`worker request headers ${JSON.stringify({ ...header, ...headers })}`);
    const visibility = {
      request: !!request,
      postData: request?.params.request.postData === 'worker-fixture',
      response: events.some(
        (e) =>
          e.method === 'Network.responseReceived' &&
          e.params.requestId === requestId &&
          e.params.response.url === destination
      ),
      console: events.some(
        (e) =>
          e.method === 'Runtime.consoleAPICalled' &&
          e.params.args.some((a) => a.value === 'worker-fixture')
      ),
      pauses: resumes.length,
    };
    await Promise.all(resumes);
    t.diagnostic(
      `worker session ${JSON.stringify({ ...header, results, ...visibility, eventTypes: [...new Set(events.map((e) => e.method))].sort() })}`
    );
    const shared = kind === 'shared_worker';
    assert.deepEqual(headers, { authorization: shared, custom: shared });
    assert.deepEqual(visibility, {
      request: shared,
      postData: shared,
      response: shared,
      console: false,
      pauses: 0,
    });
    if (shared) {
      assert.deepEqual(results, {
        'Runtime.enable': 'answered',
        'Network.enable': 'answered',
        'Log.enable': 'answered',
        'Fetch.enable': 'answered',
      });
    } else {
      assert.deepEqual(results, { 'Runtime.enable': 'timeout' });
      assert.equal(events.length, 0);
    }
  } finally {
    await setup.send('Target.closeTarget', { targetId });
    await client?.close();
  }
}

chromeTest(
  'Chrome: direct sessions for dedicated and shared data workers',
  { timeout: 240000 },
  async (t) => {
    const site = await startServer();
    t.after(site.close);
    const backend = await startServer();
    t.after(backend.close);
    const browser = await launchBrowser();
    const raw = await observer(browser.wsUrl);
    try {
      const { product } = await raw.send('Browser.getVersion');
      t.diagnostic(`worker browser ${product}`);
      for (const kind of ['worker', 'shared_worker']) {
        await measure(t, browser.wsUrl, raw, site.origin, `${backend.origin}/worker-message`, kind);
      }
    } finally {
      await raw.close();
      await browser.close();
    }
  }
);
