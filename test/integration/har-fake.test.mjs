import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { globSync, writeFileSync } from 'node:fs';
import { chmod, mkdir, mkdtemp, readFile, realpath, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fakeCdp } from './fake-cdp.mjs';
import { harCommand, harHolder } from './har-support.mjs';
import './watchdog.mjs';

export async function harFixture(body, options = {}) {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-har-'));
  const emitters = new Map();
  const backend = await fakeCdp({
    refuseWhen: options.refuseWhen,
    intercept: options.intercept,
    onCommand(message, emit) {
      if (message.sessionId) emitters.set(message.sessionId, emit);
    },
    answers: {
      'Network.getResponseBody': options.body ?? { body: 'ordinary-body', base64Encoded: false },
    },
  });
  const tab = { targetId: 'TAB', url: 'https://example.test/', loaderId: 'L' };
  backend.targets.push(tab);
  const file = path.join(home, 'traffic.har');
  let held;
  const start = async (flags = []) => {
    held = harHolder(backend.url, ['har-start', '--tab', 'TAB', ...flags, file], home);
    await held.event('ready');
    return held;
  };
  const send = (method, params) => {
    for (const [session, emit] of emitters) {
      if (
        !backend.calls.some(
          (call) => call.method === 'Target.detachFromTarget' && call.params.sessionId === session
        )
      )
        emit(method, params);
    }
  };
  const request = (id, url, headers = {}, extra = {}) =>
    send('Network.requestWillBeSent', {
      requestId: id,
      loaderId: 'L',
      timestamp: 1,
      wallTime: 1700000000,
      documentURL: tab.url,
      type: 'Fetch',
      request: { url, method: 'GET', headers },
      ...extra,
    });
  const response = (id, url, headers = {}, status = 200) => {
    send('Network.responseReceived', {
      requestId: id,
      timestamp: 1.1,
      response: {
        url,
        headers,
        status,
        statusText: 'OK',
        mimeType: 'text/plain',
        encodedDataLength: 13,
      },
    });
    send('Network.loadingFinished', { requestId: id, timestamp: 1.2 });
  };
  const checkpoint = async (count) => {
    const origin = new URL(tab.url).origin;
    send('Page.frameNavigated', {
      frame: {
        id: 'TAB',
        loaderId: tab.loaderId,
        url: tab.url,
        securityOrigin: origin === 'null' ? '://' : origin,
      },
    });
    await held.event('checkpoint', (event) => count === undefined || event.entries === count);
    return JSON.parse(await readFile(file, 'utf8'));
  };
  try {
    await body({
      home,
      backend,
      tab,
      file,
      start,
      send,
      request,
      response,
      checkpoint,
      holder: () => held,
    });
  } finally {
    held?.child.kill('SIGKILL');
    await backend.close();
    await rm(home, { recursive: true, force: true });
  }
}

test('HAR stop retains traffic absorbed while finalizing another completed request', async () => {
  let finish;
  let inject = false;
  await harFixture(
    async ({ home, file, start, request, response, send }) => {
      const held = await start(['--content', 'embed']);
      const ready = await held.event('ready');
      finish = () => {
        const [record] = globSync(`${home}/**/*.har.json`);
        assert.ok(record);
        writeFileSync(record.replace(/\.json$/, '.stop'), ready.recordingId);
        request('TAIL', 'https://example.test/tail');
        response('TAIL', 'https://example.test/tail');
        send('Network.requestWillBeSent', {
          requestId: 'DENIED',
          loaderId: 'L',
          documentURL: 'https://vault.sliccy.ai/',
          type: 'Fetch',
          request: { url: 'https://example.test/protected-tail', method: 'GET', headers: {} },
        });
        response('DENIED', 'https://example.test/protected-tail');
      };
      request('FIRST', 'https://example.test/first');
      inject = true;
      response('FIRST', 'https://example.test/first');
      const ended = await held.ended;
      assert.equal(ended.code, 0, ended.stderr);
      assert.equal(held.events().at(-1).reason, 'stop');
      const har = JSON.parse(await readFile(file, 'utf8'));
      assert.deepEqual(
        har.log.entries.map((entry) => entry.request.url),
        ['https://example.test/first', 'https://example.test/tail']
      );
    },
    {
      intercept(message) {
        if (inject && message.method === 'Network.getResponseBody') {
          inject = false;
          finish();
        }
        return false;
      },
    }
  );
});

test('HAR keeps CORS preflight and worker fetches that Chrome reports with an empty loaderId', async () => {
  await harFixture(async ({ home, backend, file, start, request, response, checkpoint }) => {
    const held = await start();
    request(
      'PREFLIGHT',
      'https://api.example.test/cors',
      { 'Access-Control-Request-Method': 'POST' },
      { type: 'Preflight', loaderId: '', documentURL: 'https://example.test/' }
    );
    response('PREFLIGHT', 'https://api.example.test/cors', {}, 204);
    request(
      'WORKER',
      'https://api.example.test/from-worker',
      {},
      { type: 'Fetch', loaderId: '', documentURL: 'blob:https://example.test/1' }
    );
    response('WORKER', 'https://api.example.test/from-worker');
    const har = await checkpoint(2);
    assert.deepEqual(har.log.entries.map((entry) => entry.request.url).sort(), [
      'https://api.example.test/cors',
      'https://api.example.test/from-worker',
    ]);
    const stopped = await harCommand(backend.url, ['har-stop'], home);
    assert.equal(stopped.code, 0, stopped.stderr);
    assert.equal((await held.ended).code, 0);
    assert.equal(JSON.parse(await readFile(file, 'utf8')).log.entries.length, 2);
  });
});

test('in-flight ordinary fetches survive a soft verify pause without a protected document', async () => {
  await harFixture(async ({ home, backend, tab, file, start, send, request, response }) => {
    const held = await start();
    request('KEEP', 'https://example.test/api/keep');
    tab.url = 'https://example.test/';
    tab.loaderId = '';
    send('Page.frameNavigated', {
      frame: { id: 'TAB', loaderId: '', url: tab.url, securityOrigin: 'https://example.test' },
    });
    await held.event('paused');
    response('KEEP', 'https://example.test/api/keep');
    tab.loaderId = 'L';
    send('Page.frameNavigated', {
      frame: { id: 'TAB', loaderId: 'L', url: tab.url, securityOrigin: 'https://example.test' },
    });
    await held.event('resumed');
    const stopped = await harCommand(backend.url, ['har-stop'], home);
    assert.equal(stopped.code, 0, stopped.stderr);
    assert.equal((await held.ended).code, 0);
    const har = JSON.parse(await readFile(file, 'utf8'));
    assert.ok(
      har.log.entries.some((entry) => entry.request.url === 'https://example.test/api/keep'),
      JSON.stringify(har)
    );
  });
});

test('HAR sizes come from the finished load and protected responses still carry no body', async () => {
  await harFixture(async ({ backend, tab, start, send, checkpoint }) => {
    const held = await start(['--content', 'embed']);
    const ready = await held.event('ready');
    assert.deepEqual(Object.keys(ready), ['entries', 'event', 'path', 'recordingId', 'tab']);
    const load = (id, url, finished, documentURL = tab.url) => {
      send('Network.requestWillBeSent', {
        requestId: id,
        loaderId: 'L',
        timestamp: 1,
        wallTime: 1700000000,
        documentURL,
        type: 'Fetch',
        request: { url, method: 'POST', headers: {}, postData: `post-${id}` },
      });
      send('Network.responseReceived', {
        requestId: id,
        timestamp: 1.1,
        response: {
          url,
          headers: {},
          status: 200,
          statusText: 'OK',
          mimeType: 'application/json',
          encodedDataLength: 0,
        },
      });
      send('Network.loadingFinished', { requestId: id, timestamp: 1.2, ...finished });
    };
    load('SIZED', 'https://example.test/api/sized', { encodedDataLength: 4090 });
    load('UNSIZED', 'https://example.test/api/unsized', {});
    load('PROTECTED', 'https://seven.sliccy.ai/private?secret=seven-secret', {
      encodedDataLength: 4090,
    });
    load(
      'PROTECTED_DOCUMENT',
      'https://example.test/api/from-vault',
      {
        encodedDataLength: 4090,
      },
      'https://vault.sliccy.ai/'
    );
    const har = await checkpoint(2);
    const sized = har.log.entries.find((entry) => entry.request.url.endsWith('/sized'));
    const unsized = har.log.entries.find((entry) => entry.request.url.endsWith('/unsized'));
    assert.equal(sized.response.content.size, 4090);
    assert.equal(sized.response.bodySize, 4090);
    assert.equal(sized.response.content.text, 'ordinary-body');
    assert.equal(unsized.response.content.size, 0);
    assert.equal(unsized.response.content.text, 'ordinary-body');
    assert.deepEqual(sized.request.postData, {
      mimeType: 'application/octet-stream',
      text: 'post-SIZED',
    });
    assert.equal(sized.request.bodySize, 10);
    assert.ok(!JSON.stringify(har).includes('post-PROTECTED'));
    assert.doesNotMatch(held.output().stderr, /private output/);
    assert.deepEqual(
      har.log.entries.map((entry) => entry.request.url),
      ['https://example.test/api/sized', 'https://example.test/api/unsized']
    );
    assert.ok(!JSON.stringify(har).includes('seven-secret'));
    assert.ok(!JSON.stringify(har).includes('from-vault'));
    assert.deepEqual(
      backend.calls
        .filter((call) => call.method === 'Network.getResponseBody')
        .map((call) => call.params.requestId),
      ['SIZED', 'UNSIZED']
    );
  });
});

test('HAR captures ordinary traffic, atomically checkpoints, strips credentials and omits bodies', async () => {
  await harFixture(async ({ home, backend, file, start, request, response, checkpoint }) => {
    const held = await start();
    const ready = await held.event('ready');
    assert.match(ready.recordingId, /^rec-/);
    assert.equal(ready.path, file);
    assert.deepEqual(Object.keys(ready), ['entries', 'event', 'path', 'recordingId', 'tab']);
    const other = await harCommand(backend.url, ['-s=other', 'har-stop'], home);
    assert.equal(other.code, 1);
    assert.match(other.stderr, /no HAR recording/);
    const again = await harCommand(backend.url, ['har-start', file], home);
    assert.equal(again.code, 1);
    assert.match(again.stderr, /already in progress/);
    request('R', 'https://example.test/api?q=one', {
      Cookie: 'credential-cookie',
      Authorization: 'credential-authorization',
      'Proxy-Authorization': 'credential-proxy',
      Accept: 'text/plain',
    });
    response('R', 'https://example.test/api?q=one', {
      'Set-Cookie': 'credential-set-cookie',
      'X-OK': 'yes',
    });
    const form = 'https://example.test/form';
    const post = { url: form, method: 'POST', headers: {}, postData: 'ordinary-post' };
    request('P', form, {}, { request: post });
    response('P', form);
    const har = await checkpoint(2);
    assert.equal(har.log.version, '1.2');
    assert.equal(har.log.entries.length, 2);
    const entry = har.log.entries[0];
    const posted = har.log.entries[1];
    assert.equal(posted.request.method, 'POST');
    assert.equal(posted.request.postData, undefined);
    assert.equal(posted.request.bodySize, -1);
    assert.equal(posted.response.content.text, undefined);
    assert.ok(!JSON.stringify(har).includes('ordinary-post'));
    assert.equal(entry.startedDateTime, '2023-11-14T22:13:20.000Z');
    assert.deepEqual(entry.request.queryString, [{ name: 'q', value: 'one' }]);
    assert.deepEqual(entry.request.cookies, []);
    assert.deepEqual(entry.response.cookies, []);
    assert.equal(entry.response.content.text, undefined);
    assert.equal(entry.request.postData, undefined);
    assert.ok(!JSON.stringify(har).includes('credential-'));
    assert.ok(
      !backend.calls.some(
        (call) =>
          call.method === 'Network.getResponseBody' || call.method === 'Network.getRequestPostData'
      )
    );
    const wrong = await harCommand(backend.url, ['stop-recording', 'wrong'], home);
    assert.equal(wrong.code, 1);
    assert.match(wrong.stderr, /does not belong/);
    const stopped = await harCommand(backend.url, ['stop-recording', ready.recordingId], home);
    assert.equal(stopped.code, 0, stopped.stderr);
    assert.equal(JSON.parse(stopped.stdout).recordingId, ready.recordingId);
    assert.equal((await held.ended).code, 0);
    assert.equal((await harCommand(backend.url, ['har-stop'], home)).code, 1);
  });
});

test('HAR rejects protected and unknown URLs and bodies, redacts redirect carriers and resumes after protected navigation', async () => {
  await harFixture(async ({ home, backend, tab, start, send, request, response, checkpoint }) => {
    const held = await start(['--content', 'embed', '--include-credentials']);
    request('OK', 'https://example.test/public', { Cookie: 'ordinary-cookie' });
    response('OK', 'https://example.test/public');
    for (const [index, url] of [
      'https://seven.sliccy.ai/private?secret=seven-secret',
      'https://vault.sliccy.ai/private?secret=vault-secret',
      'file:///private/unknown',
      'unknown://private/secret',
      'not-a-url',
    ].entries()) {
      request(`BAD${index}`, url);
      response(`BAD${index}`, url, { 'Set-Cookie': 'protected-cookie' });
    }
    request('REDIRECT', 'https://example.test/redirect');
    send('Fetch.requestPaused', {
      requestId: 'FREDIRECT',
      networkId: 'REDIRECT',
      resourceType: 'Fetch',
      frameId: 'TAB',
      request: { url: 'https://example.test/redirect', method: 'GET', headers: {} },
      responseStatusCode: 302,
      responseHeaders: [
        { name: 'Location', value: 'https://seven.sliccy.ai/private?redirect-secret=1' },
        { name: 'Refresh', value: '0;url=https://vault.sliccy.ai/private?redirect-secret=1' },
        { name: 'Content-Location', value: 'https://vault.sliccy.ai/private?redirect-secret=1' },
        { name: 'Link', value: '<https://seven.sliccy.ai/private?redirect-secret=1>; rel=preload' },
      ],
    });
    send('Network.requestWillBeSent', {
      requestId: 'REDIRECT',
      timestamp: 1.1,
      wallTime: 1700000000,
      loaderId: 'L',
      documentURL: tab.url,
      type: 'Fetch',
      request: {
        url: 'https://seven.sliccy.ai/private?redirect-secret=1',
        method: 'GET',
        headers: {},
      },
      redirectResponse: {
        url: 'https://example.test/redirect',
        status: 302,
        headers: {
          Location: 'https://seven.sliccy.ai/private?redirect-secret=1',
          Refresh: '0; url=https://vault.sliccy.ai/private?redirect-secret=1',
          'Content-Location': 'https://vault.sliccy.ai/private?redirect-secret=1',
          Link: '<https://seven.sliccy.ai/private?redirect-secret=1>; rel=preload',
        },
      },
    });
    const har = await checkpoint(2);
    assert.equal(har.log.entries[0].response.content.text, 'ordinary-body');
    assert.ok(
      har.log.entries[0].request.headers.some((header) => header.value === 'ordinary-cookie')
    );
    const redirect = har.log.entries.find((entry) => entry.response.status === 302);
    assert.equal(redirect.request.url, 'https://example.test/redirect');
    assert.equal(redirect.response.redirectURL, 'https://seven.sliccy.ai');
    const carriers = Object.fromEntries(
      redirect.response.headers.map((header) => [header.name.toLowerCase(), header.value])
    );
    assert.equal(carriers.refresh, '0;url=https://vault.sliccy.ai');
    assert.equal(carriers['content-location'], 'https://vault.sliccy.ai');
    assert.equal(carriers.link, '<https://seven.sliccy.ai>; rel=preload');
    assert.ok(!JSON.stringify(har).includes('redirect-secret'));
    assert.ok(!JSON.stringify(har).includes('protected-cookie'));
    assert.ok(!JSON.stringify(har).includes('seven-secret'));
    assert.ok(!JSON.stringify(har).includes('vault-secret'));
    const bodyCalls = backend.calls.filter((call) => call.method === 'Network.getResponseBody');
    assert.deepEqual(
      bodyCalls.map((call) => call.params.requestId),
      ['OK']
    );
    tab.url = 'https://seven.sliccy.ai/private';
    send('Page.frameNavigated', {
      frame: { id: 'TAB', loaderId: 'P', url: tab.url, securityOrigin: new URL(tab.url).origin },
    });
    await held.event('paused');
    request('FROM_PROTECTED', 'https://example.test/leak');
    response('FROM_PROTECTED', 'https://example.test/leak');
    tab.url = 'https://example.test/back';
    await held.event('resumed');
    request('BACK', 'https://example.test/back-fetch');
    response('BACK', 'https://example.test/back-fetch');
    const after = await checkpoint(3);
    assert.ok(!JSON.stringify(after).includes('/leak'));
    const stopped = await harCommand(backend.url, ['har-stop'], home);
    assert.equal(stopped.code, 0, stopped.stderr);
    assert.equal((await held.ended).code, 0);
  });
});

test('a paused holder answers the old connection guard while it reattaches on a fresh one', async () => {
  const sockets = [];
  const guards = new Map();
  const answers = new Map();
  let held;
  let paused;
  const answered = new Promise((resolve) => {
    paused = resolve;
  });
  const pause = (send, sessionId, requestId, url) =>
    send({
      method: 'Fetch.requestPaused',
      sessionId,
      params: {
        requestId,
        networkId: requestId,
        frameId: 'TAB',
        resourceType: 'Document',
        request: { url, method: 'GET', headers: {} },
      },
    });
  await harFixture(
    async ({ tab, start, send }) => {
      const holder = await start();
      tab.url = 'https://seven.sliccy.ai/private';
      send('Page.frameNavigated', {
        frame: { id: 'TAB', loaderId: 'P', url: tab.url, securityOrigin: new URL(tab.url).origin },
      });
      await holder.event('paused');
      tab.url = 'https://example.test/back';
      const settled = await Promise.race([
        answered.then(() => 'answered'),
        new Promise((resolve) => setTimeout(() => resolve('stalled'), 8000)),
      ]);
      assert.equal(settled, 'answered', JSON.stringify([...answers]));
      assert.deepEqual(Object.fromEntries(answers), {
        'OLD-ORDINARY': { method: 'Fetch.continueRequest' },
        'OLD-PROTECTED': { method: 'Fetch.failRequest', errorReason: 'BlockedByClient' },
      });
      await holder.event('resumed');
      holder.child.stdin.end();
      assert.equal((await holder.ended).code, 0);
    },
    {
      intercept(message, send) {
        if (!sockets.includes(send)) sockets.push(send);
        const connection = sockets.indexOf(send);
        if (
          message.method === 'Fetch.enable' &&
          message.params.patterns?.some((pattern) => pattern.resourceType === 'Document')
        )
          guards.set(connection, message.sessionId);
        if (
          connection === 0 &&
          ['Fetch.continueRequest', 'Fetch.failRequest'].includes(message.method) &&
          message.params.requestId?.startsWith('OLD-')
        ) {
          answers.set(message.params.requestId, {
            method: message.method,
            ...(message.params.errorReason ? { errorReason: message.params.errorReason } : {}),
          });
          if (answers.size === 2) {
            paused();
            held?.();
          }
          return false;
        }
        if (
          connection === 1 &&
          !held &&
          message.method === 'Network.enable' &&
          message.sessionId === guards.get(1)
        ) {
          held = () => send({ id: message.id, sessionId: message.sessionId, result: {} });
          pause(sockets[0], guards.get(0), 'OLD-ORDINARY', 'https://example.test/back');
          pause(
            sockets[0],
            guards.get(0),
            'OLD-PROTECTED',
            'https://seven.sliccy.ai/private?old-secret=1'
          );
          return true;
        }
        return false;
      },
    }
  );
});

test('a projected tree on a locked ordinary page does not resume HAR capture', async () => {
  await harFixture(async ({ backend, tab, start, request, response, checkpoint }) => {
    tab.childFrames = [
      {
        frame: {
          id: 'PRIVATE-FRAME',
          parentId: 'TAB',
          loaderId: 'CHILD',
          url: 'https://vault.sliccy.ai/private',
          securityOrigin: 'https://vault.sliccy.ai',
        },
      },
    ];
    const held = await start(['--content=embed']);
    await held.event('paused');
    request('SKIPPED', 'https://example.test/while-paused');
    response('SKIPPED', 'https://example.test/while-paused');
    const har = await checkpoint(0);
    held.child.stdin.end();
    const ended = await held.ended;
    assert.equal(ended.code, 0, ended.stderr);
    assert.deepEqual(har.log.entries, []);
    assert.doesNotMatch(ended.stdout + ended.stderr, /PRIVATE-FRAME|while-paused|vault/);
    assert.ok(!held.events().some((event) => event.event === 'resumed'));
    assert.ok(!backend.calls.some((call) => call.method === 'Network.getResponseBody'));
  });
});

test('HAR admits only the ordinary main document ending a pause and omits unverified candidates', async () => {
  await harFixture(async ({ home, backend, tab, start, send, request, response, checkpoint }) => {
    tab.url = 'about:blank';
    tab.loaderId = 'BLANK';
    const held = await start(['--content=embed']);
    await held.event('paused');
    request('PAUSED_FETCH', 'https://example.test/not-recorded');
    response('PAUSED_FETCH', 'https://example.test/not-recorded');
    request(
      'CHILD_DOCUMENT',
      'https://example.test/child',
      {},
      { type: 'Document', frameId: 'CHILD', documentURL: 'https://example.test/child' }
    );
    response('CHILD_DOCUMENT', 'https://example.test/child');
    request(
      'UNVERIFIED_DOCUMENT',
      'https://example.test/unverified',
      {},
      {
        type: 'Document',
        frameId: 'TAB',
        documentURL: 'https://example.test/unverified',
        loaderId: 'UNVERIFIED',
      }
    );
    response('UNVERIFIED_DOCUMENT', 'https://example.test/unverified');
    await checkpoint(0);
    request(
      'DOCUMENT',
      'https://example.test/page',
      {},
      { type: 'Document', frameId: 'TAB', documentURL: 'https://example.test/page', loaderId: 'L' }
    );
    tab.url = 'https://example.test/page';
    tab.loaderId = 'L';
    send('Page.frameNavigated', {
      frame: {
        id: 'TAB',
        loaderId: tab.loaderId,
        url: tab.url,
        securityOrigin: 'https://example.test',
      },
    });
    await held.event('resumed');
    response('DOCUMENT', 'https://example.test/page');
    const har = await checkpoint(1);
    assert.equal(har.log.entries[0].request.url, tab.url);
    assert.equal(har.log.entries[0].response.content.text, 'ordinary-body');
    assert.ok(!JSON.stringify(har).includes('not-recorded'));
    assert.ok(!JSON.stringify(har).includes('/child'));
    assert.ok(!JSON.stringify(har).includes('/unverified'));
    assert.deepEqual(
      backend.calls
        .filter((call) => call.method === 'Network.getResponseBody')
        .map((call) => call.params.requestId),
      ['DOCUMENT']
    );
    const stopped = await harCommand(backend.url, ['har-stop'], home);
    assert.equal(stopped.code, 0, stopped.stderr);
    assert.equal((await held.ended).code, 0);
  });
});

test('HAR keeps the main document of the resumed loader when its loading completes before the commit', async () => {
  await harFixture(async ({ home, backend, tab, file, start, send, request, response }) => {
    tab.url = 'about:blank';
    tab.loaderId = 'BLANK';
    const held = await start();
    await held.event('paused');
    const trees = () => backend.calls.filter((call) => call.method === 'Page.getFrameTree').length;
    const absorbed = async () => {
      const from = trees();
      while (trees() < from + 2) await new Promise((resolve) => setTimeout(resolve, 10));
    };
    const document = (id, url, loaderId, extra = {}) =>
      request(
        id,
        url,
        {},
        { type: 'Document', frameId: 'TAB', documentURL: url, loaderId, ...extra }
      );
    document('OTHER', 'https://example.test/unverified', 'OTHER');
    response('OTHER', 'https://example.test/unverified');
    document('DOCUMENT', 'https://example.test/start', 'NEXT');
    await absorbed();
    document('DOCUMENT', 'https://example.test/page', 'NEXT', {
      redirectResponse: {
        url: 'https://example.test/start',
        status: 302,
        statusText: 'Found',
        headers: { Location: 'https://example.test/page' },
      },
    });
    response('DOCUMENT', 'https://example.test/page');
    await absorbed();
    const before = held.events().filter((event) => event.event === 'checkpoint').length;
    tab.url = 'https://example.test/page';
    tab.loaderId = 'NEXT';
    send('Page.frameNavigated', {
      frame: { id: 'TAB', loaderId: 'NEXT', url: tab.url, securityOrigin: 'https://example.test' },
    });
    await held.event('resumed');
    await held.event(
      'checkpoint',
      () => held.events().filter((event) => event.event === 'checkpoint').length > before
    );
    const stopped = await harCommand(backend.url, ['har-stop'], home);
    assert.equal(stopped.code, 0, stopped.stderr);
    assert.equal((await held.ended).code, 0);
    const har = JSON.parse(await readFile(file, 'utf8'));
    assert.deepEqual(
      har.log.entries.map((entry) => [entry.request.url, entry.response.status]),
      [
        ['https://example.test/start', 302],
        ['https://example.test/page', 200],
      ],
      JSON.stringify(har)
    );
    assert.ok(!JSON.stringify(har).includes('/unverified'));
    assert.ok(!backend.calls.some((call) => call.method === 'Network.getResponseBody'));
  });
});

test('completed ordinary traffic survives a later protected navigation without reading its body', async () => {
  await harFixture(async ({ backend, tab, file, start, request, response, send }) => {
    const held = await start(['--content=embed']);
    request('COMPLETED_BEFORE_NAV', 'https://example.test/completed-before-nav');
    response('COMPLETED_BEFORE_NAV', 'https://example.test/completed-before-nav');
    tab.url = 'https://seven.sliccy.ai/private';
    send('Page.frameNavigated', {
      frame: {
        id: 'TAB',
        loaderId: 'PROTECTED',
        url: tab.url,
        securityOrigin: 'https://seven.sliccy.ai',
      },
    });
    await held.event('paused');
    const har = JSON.parse(await readFile(file, 'utf8'));
    assert.equal(har.log.entries.length, 1, JSON.stringify(har));
    assert.equal(har.log.entries[0].request.url, 'https://example.test/completed-before-nav');
    assert.equal(har.log.entries[0].response.content.text, undefined);
    assert.ok(!backend.calls.some((call) => call.method === 'Network.getResponseBody'));
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
  });
});

test('HAR retains ordinary redirect sources delivered through Network extra-info before a guarded failure', async () => {
  await harFixture(async ({ home, backend, start, request, send, checkpoint }) => {
    const held = await start(['--content=embed']);
    request('REDIRECT_EXTRA', 'https://example.test/extra-redirect', {
      Cookie: 'ordinary-credential',
    });
    send('Network.responseReceivedExtraInfo', {
      requestId: 'REDIRECT_EXTRA',
      statusCode: 302,
      headers: {
        Location: 'https://seven.sliccy.ai/private?extra-secret=1',
        'Set-Cookie': 'ordinary-response-credential',
      },
    });
    send('Network.loadingFailed', {
      requestId: 'REDIRECT_EXTRA',
      timestamp: 1.1,
      errorText: 'net::ERR_BLOCKED_BY_CLIENT',
      blockedReason: 'inspector',
    });
    request('REDIRECT_FETCH_LATE', 'https://example.test/late-fetch');
    send('Network.loadingFailed', {
      requestId: 'REDIRECT_FETCH_LATE',
      timestamp: 1.1,
      errorText: 'net::ERR_BLOCKED_BY_CLIENT',
      blockedReason: 'inspector',
    });
    send('Fetch.requestPaused', {
      requestId: 'FETCH_LATE',
      networkId: 'REDIRECT_FETCH_LATE',
      frameId: 'TAB',
      resourceType: 'Fetch',
      request: { url: 'https://example.test/late-fetch', method: 'GET', headers: {} },
      responseStatusCode: 302,
      responseHeaders: [
        { name: 'Location', value: 'https://seven.sliccy.ai/private?late-secret=1' },
      ],
    });
    const har = await checkpoint();
    assert.equal(har.log.entries.length, 2, JSON.stringify(har));
    assert.ok(
      har.log.entries.some((entry) => entry.request.url === 'https://example.test/late-fetch')
    );
    assert.ok(!JSON.stringify(har).includes('late-secret'));
    assert.ok(
      backend.calls.some(
        (call) =>
          call.method === 'Fetch.enable' &&
          call.params.patterns?.some((pattern) => pattern.requestStage === 'Response')
      )
    );
    const entry = har.log.entries[0];
    assert.equal(entry.request.url, 'https://example.test/extra-redirect');
    assert.equal(entry.response.status, 302);
    assert.equal(entry.response.redirectURL, 'https://seven.sliccy.ai');
    assert.ok(!JSON.stringify(har).includes('extra-secret'));
    assert.ok(!JSON.stringify(har).includes('ordinary-credential'));
    assert.ok(!JSON.stringify(har).includes('ordinary-response-credential'));
    assert.ok(!backend.calls.some((call) => call.method === 'Network.getResponseBody'));
    const result = await harCommand(backend.url, ['har-stop'], home);
    assert.equal(result.code, 0, result.stderr);
    assert.equal((await held.ended).code, 0);
  });
});

test('HAR output preserves shared directory permissions and makes only the archive private', async () => {
  await harFixture(async ({ home, backend }) => {
    const parent = path.join(home, 'shared');
    const directory = path.join(parent, 'public');
    await mkdir(directory, { recursive: true });
    await chmod(parent, 0o755);
    await chmod(directory, 0o755);
    const file = path.join(directory, 'traffic.har');
    const result = await harCommand(backend.url, ['har-start', '--tab', 'TAB', file], home);
    assert.equal(result.code, 0, result.stderr);
    if (process.platform !== 'win32') {
      assert.equal((await stat(parent)).mode & 0o777, 0o755);
      assert.equal((await stat(directory)).mode & 0o777, 0o755);
      assert.equal((await stat(file)).mode & 0o777, 0o600);
    }
    assert.equal(JSON.parse(await readFile(file, 'utf8')).log.version, '1.2');
  });
});

test('a stale killed HAR holder is reclaimed automatically', async () => {
  await harFixture(async ({ start, home, backend, file }) => {
    const first = await start();
    first.child.kill('SIGKILL');
    await first.ended;
    await new Promise((resolve) => setTimeout(resolve, 5200));
    const next = await harCommand(backend.url, ['har-start', '--tab', 'TAB', file], home);
    assert.equal(next.code, 0, next.stderr);
    const stopped = JSON.parse(next.stdout.trim().split('\n').at(-1));
    assert.equal(stopped.reason, 'stdin');
    assert.equal(stopped.teardown, undefined);
  });
});

test('slow HAR setup cannot steal an active holder lease after the stale interval', async () => {
  let entered;
  let release;
  const waiting = new Promise((resolve) => {
    entered = resolve;
  });
  let intercepted = false;
  await harFixture(
    async ({ home, backend, file }) => {
      const slow = harHolder(
        backend.url,
        ['har-start', '--tab', 'TAB', path.join(home, 'slow.har')],
        home
      );
      let fast;
      try {
        await waiting;
        await new Promise((resolve) => setTimeout(resolve, 5200));
        fast = harHolder(backend.url, ['har-start', '--tab', 'TAB', file], home);
        const rejected = await fast.ended;
        assert.equal(rejected.code, 1, rejected.stdout);
        assert.match(rejected.stderr, /already in progress/);
        release();
        await slow.event('ready');
        const stopped = await harCommand(backend.url, ['har-stop'], home);
        assert.equal(stopped.code, 0, stopped.stderr);
        assert.equal((await slow.ended).code, 0);
      } finally {
        slow.child.kill('SIGKILL');
        fast?.child.kill('SIGKILL');
      }
    },
    {
      intercept(message, send) {
        if (
          !intercepted &&
          message.method === 'Fetch.enable' &&
          message.params.patterns?.some((pattern) => pattern.requestStage === 'Response')
        ) {
          intercepted = true;
          release = () => send({ id: message.id, sessionId: message.sessionId, result: {} });
          entered();
          return true;
        }
        return false;
      },
    }
  );
});

test('HAR refuses protected and unclassifiable selected tabs before any body method reaches CDP', async () => {
  await harFixture(async ({ home, backend, file }) => {
    const ordinary = await harCommand(backend.url, ['har-start', '--tab', 'TAB', file], home);
    assert.equal(ordinary.code, 0, ordinary.stderr);
    for (const [index, url] of [
      'https://seven.sliccy.ai/private',
      'https://vault.sliccy.ai/private',
      'file:///private',
      'unclassifiable',
    ].entries()) {
      const targetId = `REFUSED${index}`;
      const frame = URL.canParse(url)
        ? undefined
        : { id: targetId, loaderId: 'L', url, securityOrigin: '://' };
      backend.targets.push({ targetId, url, frame });
      const result = await harCommand(
        backend.url,
        ['har-start', '--tab', targetId, '--content=embed', '--include-credentials', file],
        home
      );
      assert.equal(result.code, 1, url);
      assert.ok(
        !backend.calls.some((call) =>
          /getResponseBody|getRequestPostData|getResourceContent/.test(call.method)
        )
      );
    }
  });
});

test('HAR filter refusals leave no ready event, lease, control record or archive', async () => {
  await harFixture(async ({ home, backend }) => {
    for (const command of [['har-start', 'traffic.har'], ['record']]) {
      for (const [flags, error] of [
        ...['', '!', '!{broken', 'function', '!a=>b', '!https://example.test;x'].map((pattern) => [
          [`--filter=${pattern}`, '--filter=**'],
          /URL glob, not arbitrary JavaScript/,
        ]),
        [Array(65).fill('--filter=!x'), /64 URL patterns/],
        [[`--filter=!${'é'.repeat(512)}`], /1,024 bytes/],
        ...['x:y', 'bad name', '', 'a\r\nb', 'ü'].map((name) => [
          [`--filter-header=${name}`, '--filter-header=ok'],
          /HTTP token/,
        ]),
        [Array(65).fill('--filter-header=x'), /64 header names/],
        [[`--filter-header=${'x'.repeat(257)}`], /256 bytes/],
      ]) {
        const result = await harCommand(backend.url, [...command, ...flags], home);
        assert.equal(result.code, 1);
        assert.equal(result.stdout, '');
        assert.match(result.stderr, error);
        assert.deepEqual(globSync('**/*', { cwd: home }), []);
      }
    }
    assert.equal(backend.calls.length, 0);
  });
});

test('HAR without filter flags matches the base archive byte for byte', async () => {
  await harFixture(async ({ file, start, request, response, checkpoint }) => {
    const held = await start();
    const url = 'https://example.test/api/path?a=b';
    request('GOLD', url, { Accept: 'text/plain', Cookie: 'private' });
    response('GOLD', url, { Server: 'fixture', 'Set-Cookie': 'private' });
    await checkpoint(1);
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
    assert.deepEqual(
      await readFile(file),
      await readFile(new URL('./fixtures/har-default.har', import.meta.url))
    );
  });
});

test('HAR validates its SLICC options before any browser connection', async () => {
  await harFixture(async ({ home, backend }) => {
    for (const [args, pattern] of [
      [['har-start'], /requires <file>/],
      [['har-start', '--content', 'attach', 'x.har'], /omit or embed/],
      [['har-start', '--mode', 'bad', 'x.har'], /full or minimal/],
      [['record', '--filter=(entry) => true'], /URL glob, not arbitrary JavaScript/],
      [['record', 'https://seven.sliccy.ai/private'], /ordinary http\(s\)/],
      [['record', '--filter={broken'], /URL glob/],
    ]) {
      const result = await harCommand(backend.url, args, home);
      assert.equal(result.code, 1, args.join(' '));
      assert.match(result.stderr, pattern);
    }
    assert.equal(backend.calls.length, 0);
    for (const name of ['har-start', 'har-stop', 'record', 'stop-recording']) {
      const result = await harCommand(backend.url, [name, '--help'], home);
      assert.equal(result.code, 0);
      assert.match(result.stdout, /HAR/);
      if (name === 'har-start' || name === 'record') {
        assert.doesNotMatch(result.stdout, /credential-origin|blanks matching metadata/);
      }
    }
  });
});

const signInHosts = ['ims-na1.adobelogin.com', 'ims-na1-stg1.adobelogin.com', 'idp.example.test'];
const relayURL = 'https://www.sliccy.ai/auth/callback?code=SYNTH-CODE&state=SYNTH-STATE';
const harModes = [
  ['har-start', []],
  ['har-start', ['--content', 'embed']],
  ['record', []],
  ['record', ['--content', 'embed']],
];

async function trafficFixture(mode, flags, body) {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-har-traffic-'));
  const emitters = new Map();
  const backend = await fakeCdp({
    onCommand(message, emit) {
      if (message.sessionId) emitters.set(message.sessionId, emit);
    },
    answers: { 'Network.getResponseBody': { body: 'ordinary-body', base64Encoded: false } },
  });
  let held;
  try {
    let tab;
    let file;
    if (mode === 'record') {
      held = harHolder(backend.url, ['record', ...flags, 'https://example.test/page'], home);
      file = (await held.event('ready')).path;
      await held.event('resumed');
      tab = backend.targets.find((item) => item.url === 'https://example.test/page');
    } else {
      tab = { targetId: 'TAB', url: 'https://example.test/', loaderId: 'L' };
      backend.targets.push(tab);
      file = path.join(home, 'traffic.har');
      held = harHolder(backend.url, ['har-start', '--tab', 'TAB', ...flags, file], home);
      await held.event('ready');
    }
    const send = (method, params) => {
      for (const emit of emitters.values()) emit(method, params);
    };
    const request = (id, url, headers = {}, type = 'Fetch', fields = {}, wallTime = 1700000000) =>
      send('Network.requestWillBeSent', {
        requestId: id,
        loaderId: tab.loaderId,
        frameId: tab.targetId,
        timestamp: 1,
        wallTime,
        documentURL: tab.url,
        type,
        request: { url, method: 'GET', headers, ...fields },
      });
    const response = (id, url, headers = {}, fields = {}) => {
      send('Network.responseReceived', {
        requestId: id,
        timestamp: 1.1,
        response: {
          url,
          headers,
          status: 200,
          statusText: 'OK',
          mimeType: 'text/plain',
          encodedDataLength: 13,
          ...fields,
        },
      });
      send('Network.loadingFinished', { requestId: id, timestamp: 1.2 });
    };
    const redirect = (id, from, to, next = to) => {
      request(id, from);
      send('Fetch.requestPaused', {
        requestId: `F${id}`,
        networkId: id,
        resourceType: 'Fetch',
        frameId: tab.targetId,
        request: { url: from, method: 'GET', headers: {} },
        responseStatusCode: 302,
        responseHeaders: [{ name: 'Location', value: to }],
      });
      send('Network.requestWillBeSent', {
        requestId: id,
        loaderId: tab.loaderId,
        frameId: tab.targetId,
        timestamp: 1.1,
        wallTime: 1700000000,
        documentURL: tab.url,
        type: 'Fetch',
        request: { url: next, method: 'GET', headers: {} },
        redirectResponse: { url: from, status: 302, headers: { Location: to } },
      });
      response(id, next);
    };
    const settle = async () => {
      const control = 'https://example.test/sentinel';
      request('SENTINEL', control, { 'Content-Type': 'text/plain' }, 'Fetch', {
        method: 'POST',
        hasPostData: true,
        postData: 'ordinary-post',
      });
      response('SENTINEL', control);
      const count = () => held.events().filter((item) => item.event === 'checkpoint').length;
      for (;;) {
        const before = count();
        send('Page.frameNavigated', {
          frame: {
            id: tab.targetId,
            loaderId: tab.loaderId,
            url: tab.url,
            securityOrigin: new URL(tab.url).origin,
          },
        });
        await held.event('checkpoint', () => count() > before);
        const text = await readFile(file, 'utf8');
        if (text.includes('https://example.test/sentinel')) break;
      }
      const checkpointed = await readFile(file, 'utf8');
      const stopped = await harCommand(backend.url, ['har-stop'], home);
      assert.equal(stopped.code, 0, stopped.stderr);
      assert.equal((await held.ended).code, 0);
      const written = await readFile(file, 'utf8');
      assert.equal(
        held.events().findLast((event) => event.event === 'checkpoint').entries,
        JSON.parse(checkpointed).log.entries.length
      );
      assert.equal(JSON.parse(stopped.stdout).entries, JSON.parse(written).log.entries.length);
      return [checkpointed, written].map((text) => {
        const entries = assertHar12(text);
        const sentinel = entries.find((entry) => entry.request.url === control);
        assert.ok(sentinel);
        const embed = flags.includes('embed');
        assert.equal(sentinel.response.content.text, embed ? 'ordinary-body' : undefined);
        assert.equal(sentinel.request.postData?.text, embed ? 'ordinary-post' : undefined);
        return entries.filter((entry) => entry !== sentinel);
      });
    };
    const attribute = async (intent) => {
      const config =
        process.platform === 'darwin' ? path.join(home, 'Library', 'Application Support') : home;
      const dir = path.join(config, 'slicc', 'playwright-cli', 'intents');
      const start = 1700000001000;
      const entry = { id: `${start}-intent`, tab: tab.targetId, start, intent };
      await mkdir(dir, { recursive: true });
      await writeFile(path.join(dir, `${entry.id}.json`), JSON.stringify(entry));
    };
    await body({ request, response, redirect, settle, attribute });
  } finally {
    held?.child.kill('SIGKILL');
    await backend.close();
    await rm(home, { recursive: true, force: true });
  }
}

test('both HAR commands apply URL and header filters to each checkpoint', async () => {
  for (const [command, include] of [
    ['har-start', '--url-filter=**/{keep,drop,sentinel}'],
    ['record', '--filter=**/{keep,drop,sentinel}'],
  ]) {
    const flags = [
      include,
      '--filter=!**/drop',
      '--filter-header=Authorization',
      '--include-credentials',
    ];
    await trafficFixture(command, flags, async ({ request, response, settle }) => {
      for (const id of ['keep', 'drop', 'other']) {
        const url = `https://example.test/${id}`;
        request(id, url, { Authorization: 'private', Cookie: 'keep' });
        response(id, url, { authorization: 'private', 'Set-Cookie': 'keep' });
      }
      for (const entries of await settle()) {
        assert.deepEqual(
          entries.map((e) => e.request.url),
          ['https://example.test/keep']
        );
        assert.deepEqual(entries[0].request.headers, [{ name: 'Cookie', value: 'keep' }]);
        assert.deepEqual(entries[0].response.headers, [{ name: 'Set-Cookie', value: 'keep' }]);
      }
    });
  }
});

function assertHar12(text) {
  const { log } = JSON.parse(text);
  assert.equal(log.version, '1.2');
  const types = (object, schema) => {
    for (const [name, kind] of Object.entries(schema)) {
      if (kind === 'array') assert.ok(Array.isArray(object[name]), name);
      else assert.equal(typeof object[name], kind, name);
    }
  };
  types(log, { creator: 'object', entries: 'array' });
  types(log.creator, { name: 'string', version: 'string' });
  for (const entry of log.entries) {
    types(entry, {
      startedDateTime: 'string',
      time: 'number',
      request: 'object',
      response: 'object',
      cache: 'object',
      timings: 'object',
    });
    types(entry.timings, { send: 'number', wait: 'number', receive: 'number' });
    types(entry.request, {
      method: 'string',
      url: 'string',
      httpVersion: 'string',
      cookies: 'array',
      headers: 'array',
      queryString: 'array',
      headersSize: 'number',
      bodySize: 'number',
    });
    types(entry.response, {
      status: 'number',
      statusText: 'string',
      httpVersion: 'string',
      cookies: 'array',
      headers: 'array',
      content: 'object',
      redirectURL: 'string',
      headersSize: 'number',
      bodySize: 'number',
    });
    types(entry.response.content, { size: 'number', mimeType: 'string' });
    if (entry.request.postData) types(entry.request.postData, { mimeType: 'string' });
    for (const pair of [
      ...entry.request.headers,
      ...entry.response.headers,
      ...entry.request.queryString,
    ])
      types(pair, { name: 'string', value: 'string' });
  }
  return log.entries;
}

function signInURL(host, carrier = 'URL') {
  return `https://${host}/ims/authorize/v1?client_id=SYNTH-CLIENT-${carrier}&state=SYNTH-STATE-${carrier}&code=SYNTH-CODE-${carrier}`;
}

function locationOf(entry) {
  return entry.response.headers
    .filter((header) => header.name.toLowerCase() === 'location')
    .map((header) => header.value);
}

function pairsOf(url) {
  return [...new URL(url).searchParams].map(([name, value]) => ({ name, value }));
}

const controlRedirect = 'https://example.test/control-redirect';
const controlTarget = 'https://ordinary.test/control-target';

test('HAR records a source hop with a sign-in URL in its query like any hop', async () => {
  for (const [mode, flags] of harModes) {
    for (const host of signInHosts) {
      await trafficFixture(mode, flags, async ({ redirect, settle }) => {
        const source = `https://example.test/start?next=${encodeURIComponent(signInURL(host))}`;
        redirect('SOURCE', source, controlTarget);
        for (const entries of await settle()) {
          assert.deepEqual(
            entries.map((entry) => entry.request.url),
            [source, controlTarget]
          );
          assert.deepEqual(entries[0].request.queryString, pairsOf(source));
          assert.deepEqual(locationOf(entries[0]), [controlTarget]);
        }
      });
    }
  }
});

test('HAR records a redirect into a sign-in origin with its Location and destination hop', async () => {
  for (const [mode, flags] of harModes) {
    for (const host of signInHosts) {
      await trafficFixture(mode, flags, async ({ redirect, settle }) => {
        const target = signInURL(host);
        redirect('LOGIN', 'https://example.test/login', target);
        redirect('CONTROL', controlRedirect, controlTarget);
        for (const entries of await settle()) {
          assert.deepEqual(
            entries.map((entry) => entry.request.url),
            ['https://example.test/login', target, controlRedirect, controlTarget],
            JSON.stringify(entries)
          );
          const [hop, landed] = entries;
          assert.equal(hop.response.status, 302);
          assert.deepEqual(locationOf(hop), [target]);
          assert.equal(hop.response.redirectURL, target);
          assert.deepEqual(landed.request.queryString, pairsOf(target));
          assert.equal(landed.response._url, target);
        }
      });
    }
  }
});

test('HAR records documents and fetches on a sign-in origin with the usual header rules', async () => {
  for (const [mode, flags] of harModes) {
    for (const host of signInHosts) {
      await trafficFixture(mode, flags, async ({ request, response, settle, attribute }) => {
        await attribute(`Inspect ${signInURL(host, 'INTENT')}`);
        const fetched = signInURL(host, 'FETCH');
        const document = signInURL(host, 'DOCUMENT');
        request('FETCHED', fetched, {
          Cookie: 'idp-cookie',
          Authorization: 'idp-authorization',
          'X-Links': `https://example.test/first, ${signInURL(host, 'LIST')}`,
        });
        response(
          'FETCHED',
          fetched,
          { 'Set-Cookie': 'idp-set-cookie', Refresh: `0; url=${signInURL(host, 'REFRESH')}` },
          { statusText: `See ${signInURL(host, 'STATUS')}` }
        );
        request('DOCUMENT', document, {}, 'Document');
        response('DOCUMENT', document);
        for (const entries of await settle()) {
          assert.deepEqual(
            entries.map((entry) => entry.request.url),
            [fetched, document]
          );
          const [entry] = entries;
          assert.deepEqual(entry.request.headers, [
            { name: 'X-Links', value: `https://example.test/first, ${signInURL(host, 'LIST')}` },
          ]);
          assert.deepEqual(entry.response.headers, [
            { name: 'Refresh', value: `0; url=${signInURL(host, 'REFRESH')}` },
          ]);
          assert.equal(entry.response.statusText, `See ${signInURL(host, 'STATUS')}`);
          assert.deepEqual(entry.request.queryString, pairsOf(fetched));
          assert.ok(!JSON.stringify(entries).includes('idp-cookie'));
          assert.ok(!JSON.stringify(entries).includes('idp-set-cookie'));
          assert.ok(!JSON.stringify(entries).includes('idp-authorization'));
        }
      });
    }
  }
});

test('HAR records sign-in userinfo, network paths and encoded sign-in URLs like any URL', async () => {
  for (const [mode, flags] of harModes) {
    await trafficFixture(mode, flags, async ({ request, response, settle }) => {
      const host = signInHosts[0];
      const root = 'https://ordinary.test/login';
      const sources = [
        `https://${host}%2F@ordinary.test/p?keep=1`,
        `https://ordinary.test/a//${host}/b`,
        `${root}?next=https%3A%2F%2F${host}/p?code=SYNTH-PART&state=SYNTH-STATE#after`,
        `${root}/https%3A%2F%2F${host}/p/SYNTH-PATH?code=SYNTH-PART`,
        `${root}?keep=plain&next=${signInURL(host, 'RAW')}&last=ambiguous#fragment`,
      ];
      for (const [index, url] of sources.entries()) {
        request(`URL-${index}`, url);
        response(`URL-${index}`, url);
      }
      for (const entries of await settle()) {
        assert.equal(entries.length, sources.length, JSON.stringify(entries));
        for (const entry of entries) assert.ok(entry.request.url.includes(host), entry.request.url);
      }
    });
  }
});

test('HAR keeps its existing shapes for relay, nested protected and ordinary query URLs', async () => {
  for (const [mode, flags] of harModes) {
    await trafficFixture(mode, flags, async ({ request, response, redirect, settle }) => {
      const relaySource = `https://example.test/start?next=${encodeURIComponent(relayURL)}`;
      request('RELAY_QUERY', relaySource);
      response('RELAY_QUERY', relaySource);
      redirect('RELAY_LOCATION', 'https://example.test/go', relayURL);
      request('RELAY_REFERER', 'https://example.test/after', { Referer: relayURL });
      response('RELAY_REFERER', 'https://example.test/after');
      const nested = `https://example.test/start?next=${encodeURIComponent('https://seven.sliccy.ai/private?secret=SYNTH-CODE')}`;
      request('NESTED', nested);
      response('NESTED', nested);
      request('PLAIN', 'https://example.test/start?next=plain&other=1');
      response('PLAIN', 'https://example.test/start?next=plain&other=1');
      for (const entries of await settle()) {
        assert.deepEqual(
          entries.map((entry) => entry.request.url),
          ['https://example.test/go', 'https://example.test/start?next=plain&other=1'],
          JSON.stringify(entries)
        );
        const [relay, plain] = entries;
        assert.deepEqual(locationOf(relay), ['https://www.sliccy.ai']);
        assert.equal(relay.response.redirectURL, 'https://www.sliccy.ai');
        assert.deepEqual(plain.request.queryString, [
          { name: 'next', value: 'plain' },
          { name: 'other', value: '1' },
        ]);
        assert.equal(plain.response._url, 'https://example.test/start?next=plain&other=1');
        assert.equal(plain.response.redirectURL, '');
      }
    });
  }
});

test('HAR preserves a double slash in an ordinary path', async () => {
  for (const [mode, flags] of harModes) {
    await trafficFixture(mode, flags, async ({ request, response, settle }) => {
      const url = 'https://ordinary.test/a//x?keep=1#after';
      request('ORDINARY-PATH', url);
      response('ORDINARY-PATH', url);
      for (const entries of await settle()) {
        assert.equal(entries.length, 1);
        assert.equal(entries[0].request.url, url);
        assert.equal(entries[0].response._url, url);
        assert.deepEqual(entries[0].request.queryString, [{ name: 'keep', value: '1' }]);
      }
    });
  }
});

test('HAR keeps sign-in names in har-start protocol errors', async () => {
  const full = signInURL(signInHosts[0], 'ERROR');
  await harFixture(
    async ({ home, backend, file }) => {
      const holder = harHolder(backend.url, ['har-start', '--tab', 'TAB', file], home);
      try {
        const ended = await holder.ended;
        assert.equal(ended.code, 1);
        assert.ok(ended.stderr.includes(full), ended.stderr);
      } finally {
        await reap(holder);
      }
    },
    {
      intercept(message, send) {
        if (message.method !== 'Target.attachToTarget') return false;
        send({
          id: message.id,
          sessionId: message.sessionId,
          error: { code: -32000, message: `Could not complete ${full}` },
        });
        return true;
      },
    }
  );
});

async function reap(...holders) {
  for (const holder of holders) holder?.child.kill('SIGKILL');
  await Promise.all(holders.map((holder) => holder?.ended));
}

async function controlFile(home) {
  const key = createHash('sha256')
    .update(await realpath(home))
    .digest('hex');
  const base =
    process.platform === 'darwin' ? path.join(home, 'Library', 'Application Support') : home;
  const dir = path.join(base, 'slicc', 'playwright-cli', 'sessions');
  await mkdir(dir, { recursive: true, mode: 0o700 });
  return path.join(dir, `${key}.har.json`);
}

async function seeded(home, file) {
  const control = await controlFile(home);
  const recordingId = 'rec-1700000000000-0123456789ab';
  const hash = createHash('sha256').update(recordingId).digest('hex');
  return {
    control,
    done: control.replace(/\.json$/, `.${hash}.done`),
    record: {
      state: 'recording',
      recordingId,
      beat: Date.now() - 60000,
      path: file,
      tab: 'TAB',
    },
  };
}

const storedErrors = [
  ['trailing whitespace and a newline', 'disk full  \n', 'disk full  \n'],
  [
    'an ordinary error',
    'har-start: could not write /srv/out/traffic.har: Permission denied (os error 13)',
    'har-start: could not write /srv/out/traffic.har: Permission denied (os error 13)',
  ],
  ['an exact 262,144-byte ordinary error', 'e'.repeat(262144), 'e'.repeat(262144)],
  [
    'an error naming a sign-in origin',
    `Could not complete ${signInURL(signInHosts[0], 'STORED')}\n`,
    `Could not complete ${signInURL(signInHosts[0], 'STORED')}\n`,
  ],
];

function assertStopReply(output, expected) {
  const lines = output.stdout.split('\n').filter(Boolean);
  assert.equal(lines.length, 1, output.stdout.slice(0, 200));
  const stopped = JSON.parse(lines[0]);
  assert.equal(stopped.state, 'stopped');
  assert.ok(
    stopped.error === expected,
    `stdout error ${String(JSON.stringify(stopped.error)).slice(0, 80)}`
  );
  assert.ok(
    output.stderr === `${expected}\n`,
    `stderr ${JSON.stringify(output.stderr.slice(0, 80))}`
  );
  assert.equal(output.code, 1);
}

function stoppedResult(record, stored) {
  return JSON.stringify({
    ...record,
    event: 'stopped',
    state: 'stopped',
    reason: 'error',
    error: stored,
  });
}

for (const [name, stored, expected] of storedErrors) {
  test(`har-stop acknowledges ${name} from a recording-specific completion file with one error on both streams`, async () => {
    await harFixture(async ({ home, backend, file }) => {
      const { control, done, record } = await seeded(home, file);
      await writeFile(control, JSON.stringify(record));
      await writeFile(done, stoppedResult(record, stored));
      const reply = await harCommand(backend.url, ['har-stop'], home);
      assertStopReply(reply, expected);
      await assert.rejects(stat(done));
      await assert.rejects(stat(control));
    });
  });

  test(`har-stop acknowledges ${name} from an existing stopped control record with one error on both streams`, async () => {
    await harFixture(async ({ home, backend, file }) => {
      const { control, record } = await seeded(home, file);
      await writeFile(control, stoppedResult(record, stored));
      assertStopReply(await harCommand(backend.url, ['har-stop'], home), expected);
      await assert.rejects(stat(control));
    });
  });
}
