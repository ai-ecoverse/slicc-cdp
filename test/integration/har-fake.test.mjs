import assert from 'node:assert/strict';
import { globSync, writeFileSync } from 'node:fs';
import { chmod, mkdir, mkdtemp, readFile, rm, stat, symlink, writeFile } from 'node:fs/promises';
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
  const start = async (flags = ['--content=embed']) => {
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
      frameId: 'TAB',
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
    send('Page.frameNavigated', {
      frame: { id: 'TAB', loaderId: 'L', url: tab.url, securityOrigin: new URL(tab.url).origin },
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
          frameId: 'TAB',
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
    await start(['--content', 'embed']);
    const load = (id, url, finished, documentURL = tab.url) => {
      send('Network.requestWillBeSent', {
        frameId: 'TAB',
        requestId: id,
        loaderId: 'L',
        timestamp: 1,
        wallTime: 1700000000,
        documentURL,
        type: 'Fetch',
        request: { url, method: 'GET', headers: {} },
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

test('HAR embeds inline text and byte entries without inventing missing request data', async () => {
  await harFixture(
    async ({ start, backend, request, response, checkpoint }) => {
      await start();
      const post = (id, mime, data) => {
        const url = `https://example.test/${id}`;
        const headers = { 'Content-Type': mime };
        request(
          id,
          url,
          {},
          { request: { url, method: 'POST', headers, hasPostData: true, ...data } }
        );
        response(id, url);
      };
      const chunks = (...parts) =>
        parts.map((part) => ({ bytes: Buffer.from(part).toString('base64') }));
      post('form', 'application/x-www-form-urlencoded;charset=UTF-8', {
        postData: 'item=caf%C3%A9&item=two+words',
      });
      post('binary', 'application/octet-stream', { postDataEntries: chunks([0, 255], [128, 1]) });
      post('redacted', 'text/plain', {
        postDataEntries: chunks('https://seven.sli', 'ccy.ai/private?secret=yes'),
      });
      post('empty', 'text/plain', { postData: '' });
      post('unavailable', 'text/plain', {});
      const { log } = await checkpoint(5);
      const [form, binary, redacted, empty, unavailable] = log.entries.map(
        (entry) => entry.request
      );
      assert.equal(form.postData.params, undefined);
      assert.equal(form.postData.text, 'item=caf%C3%A9&item=two+words');
      assert.equal(binary.postData.encoding, 'base64');
      assert.deepEqual([...Buffer.from(binary.postData.text, 'base64')], [0, 255, 128, 1]);
      assert.equal(binary.bodySize, 4);
      assert.equal(redacted.postData.text, 'https://seven.sliccy.ai');
      assert.equal(empty.postData.text, '');
      assert.equal(empty.bodySize, 0);
      assert.equal(unavailable.postData, undefined);
      assert.deepEqual(
        backend.calls
          .filter((call) => call.method === 'Network.getRequestPostData')
          .map((call) => call.params.requestId),
        ['unavailable']
      );
    },
    { refuseWhen: (message) => message.method === 'Network.getRequestPostData' }
  );
});

test('HAR reads a bounded ordinary fetch before continuing its response, not after a racing navigation', async () => {
  await harFixture(
    async ({ backend, tab, start, send, request, response, checkpoint }) => {
      await start();
      const url = 'https://example.test/api';
      request('R', url, {}, { request: { url, method: 'POST', headers: {}, postData: 'posted' } });
      send('Fetch.requestPaused', {
        requestId: 'FETCH',
        networkId: 'R',
        frameId: 'TAB',
        resourceType: 'Fetch',
        request: { url, method: 'POST', headers: {} },
        responseStatusCode: 200,
        responseHeaders: [
          { name: 'Content-Length', value: '8' },
          { name: 'Content-Type', value: 'text/plain' },
        ],
      });
      const continued = AbortSignal.timeout(5000);
      while (
        !backend.calls.some(
          (call) => call.method === 'Fetch.continueResponse' && call.params.requestId === 'FETCH'
        )
      ) {
        continued.throwIfAborted();
        await new Promise((resolve) => setTimeout(resolve, 5));
      }
      tab.loaderId = 'NEXT';
      response('R', url);
      const { log } = await checkpoint(1);
      assert.equal(log.entries[0].response.content.text, 'captured');
      assert.equal(log.entries[0].request.postData.text, 'posted');
      assert.ok(!backend.calls.some((call) => call.method === 'Network.getResponseBody'));
    },
    {
      intercept(message, send) {
        if (message.method !== 'Fetch.getResponseBody') return false;
        send({
          id: message.id,
          sessionId: message.sessionId,
          result: { body: Buffer.from('captured').toString('base64'), base64Encoded: true },
        });
        return true;
      },
    }
  );
});

for (const source of [
  'event postData',
  'event postDataEntries',
  'Network.getRequestPostData',
  'Fetch.getResponseBody text',
  'Fetch.getResponseBody base64',
  'Fetch.getResponseBody base64 unknown MIME',
  'Fetch.getResponseBody base64 non-UTF-8',
  'Network.getResponseBody text',
  'Network.getResponseBody base64',
]) {
  for (const origin of ['https://seven.sliccy.ai', 'https://ims-na1.adobelogin.com'])
    test(`HAR redacts ${new URL(origin).hostname} inside ${source}`, async () => {
      const secret = `posted ${origin}/auth/callback?code=body-secret`;
      const invalid = source.endsWith('non-UTF-8');
      const bytes = invalid
        ? Buffer.concat([Buffer.from([255]), Buffer.from(secret)])
        : Buffer.from(secret);
      const encoded = bytes.toString('base64');
      const isRequest = source.startsWith('event') || source === 'Network.getRequestPostData';
      const early = source.startsWith('Fetch.');
      let continued;
      const resumed = new Promise((resolve) => {
        continued = resolve;
      });
      await harFixture(
        async ({ start, backend, request, response, send, checkpoint }) => {
          await start();
          const url = 'https://example.test/ordinary';
          const data =
            source === 'event postData'
              ? { postData: secret }
              : source === 'event postDataEntries'
                ? { postDataEntries: [{ bytes: encoded }] }
                : {};
          request(
            'R',
            url,
            {},
            {
              request: {
                url,
                method: isRequest ? 'POST' : 'GET',
                headers: {},
                hasPostData: isRequest,
                ...data,
              },
            }
          );
          if (early) {
            send('Fetch.requestPaused', {
              requestId: 'F',
              networkId: 'R',
              frameId: 'TAB',
              resourceType: 'Fetch',
              request: { url, method: 'GET', headers: {} },
              responseStatusCode: 200,
              responseHeaders: [
                {
                  name: 'Content-Type',
                  value: source.endsWith('unknown MIME') ? 'application/x-test' : 'text/plain',
                },
                { name: 'Content-Length', value: String(bytes.length) },
              ],
            });
            await resumed;
          }
          response('R', url);
          const { log } = await checkpoint(1);
          const [entry] = log.entries;
          const payload = isRequest ? entry.request.postData : entry.response.content;
          const text =
            payload.encoding === 'base64'
              ? Buffer.from(payload.text, 'base64').toString()
              : payload.text;
          assert.equal(text, invalid ? undefined : `posted ${origin}`);
          assert.ok(!JSON.stringify(log).includes('body-secret'));
          if (!source.startsWith('event'))
            assert.ok(backend.calls.some((call) => call.method === source.split(' ')[0]));
          if (early && !invalid)
            assert.ok(!backend.calls.some((call) => call.method === 'Network.getResponseBody'));
        },
        {
          intercept(message, send) {
            if (message.method === 'Fetch.continueResponse' && message.params.requestId === 'F')
              continued();
            if (
              message.method !== source.split(' ')[0] &&
              !(invalid && message.method === 'Network.getResponseBody')
            )
              return false;
            const result =
              source === 'Network.getRequestPostData'
                ? { postData: secret }
                : {
                    body: source.includes('base64') ? encoded : secret,
                    base64Encoded: source.includes('base64'),
                  };
            send({ id: message.id, sessionId: message.sessionId, result });
            return true;
          },
        }
      );
    });
}

test('record URL exports ordinary navigation queries with protected nested URLs reduced to their origins', async () => {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-har-record-'));
  const outer = new URL('https://example.test/start');
  outer.searchParams.set('ims', 'https://ims-na1.adobelogin.com/authorize?code=nested-value');
  outer.searchParams.set('relay', 'https://www.sliccy.ai/auth/callback?state=nested-value');
  outer.searchParams.set('note', 'a&b');
  const url = outer.href;
  let issued;
  const navigation = new Promise((r) => {
    issued = r;
  });
  const backend = await fakeCdp({
    intercept(message, send) {
      if (message.method !== 'Page.navigate' || message.params.url !== url) return false;
      const tab = backend.targets.at(-1);
      const loaderId = 'LANDED';
      const frame = {
        id: tab.targetId,
        loaderId,
        url,
        securityOrigin: 'https://example.test',
      };
      Object.assign(tab, { url: frame.url, loaderId, frame });
      const event = (method, params) => send({ method, params, sessionId: message.sessionId });
      event('Network.requestWillBeSent', {
        frameId: frame.id,
        loaderId,
        requestId: 'NAV',
        documentURL: frame.url,
        type: 'Document',
        request: { url, method: 'GET', headers: {} },
      });
      event('Page.frameNavigated', { frame });
      event('Network.responseReceived', {
        requestId: 'NAV',
        response: { url: frame.url, status: 200, headers: {} },
      });
      event('Network.loadingFinished', { requestId: 'NAV' });
      send({
        id: message.id,
        sessionId: message.sessionId,
        result: { loaderId, frameId: frame.id },
      });
      issued();
      return true;
    },
  });
  const held = harHolder(backend.url, ['record', url], home);
  try {
    const ready = await held.event('ready');
    await navigation;
    held.child.stdin.end();
    const result = await held.ended;
    assert.equal(result.code, 0, result.stderr);
    const { log } = JSON.parse(await readFile(ready.path, 'utf8'));
    assert.equal(log.entries.length, 1, JSON.stringify(log));
    const request = log.entries[0].request;
    assert.ok(!JSON.stringify(request).includes('nested-value'), JSON.stringify(request));
    assert.deepEqual(request.queryString, [
      { name: 'ims', value: 'https://ims-na1.adobelogin.com' },
      { name: 'relay', value: 'https://www.sliccy.ai' },
      { name: 'note', value: 'a&b' },
    ]);
  } finally {
    held.child.kill('SIGKILL');
    await backend.close();
    await rm(home, { recursive: true, force: true });
  }
});

test('HAR leaves an ordinary document redirect to IMS to Chrome without recording the credential hop', async () => {
  await harFixture(async ({ backend, start, send, request, response, checkpoint }) => {
    await start();
    const url = 'https://example.test/out',
      ims = 'https://ims-na1.adobelogin.com/authorize?state=ims-marker';
    const session = backend.calls.find(
      (c) => c.method === 'Target.setAutoAttach' && c.params.autoAttach
    ).sessionId;
    request('R', url, {}, { type: 'Document' });
    send('Fetch.requestPaused', {
      requestId: 'F',
      networkId: 'R',
      resourceType: 'Document',
      frameId: 'TAB',
      request: { url, method: 'GET', headers: {} },
      responseStatusCode: 302,
      responseHeaders: [{ name: 'Location', value: ims }],
    });
    const deadline = AbortSignal.timeout(5000);
    while (
      !backend.calls.some(
        (c) =>
          c.sessionId === session &&
          c.params.requestId === 'F' &&
          c.method.startsWith('Fetch.continue')
      )
    ) {
      deadline.throwIfAborted();
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
    request(
      'R',
      ims,
      {},
      { type: 'Document', redirectResponse: { url, status: 302, headers: { Location: ims } } }
    );
    response('R', ims);
    const { log } = await checkpoint();
    assert.ok(!JSON.stringify(log).includes('ims-marker'));
    assert.ok(!log.entries.some((e) => e.request.url.startsWith('https://ims-na1')));
    assert.ok(
      !backend.calls.some((c) => c.method === 'Fetch.failRequest' && c.params.requestId === 'F')
    );
    assert.ok(
      backend.calls.some(
        (c) =>
          c.sessionId === session &&
          c.params.requestId === 'F' &&
          ['Fetch.continueRequest', 'Fetch.continueResponse'].includes(c.method)
      )
    );
  });
});

test('HAR waits for expected extra info and checks redirect response headers before recording a hop', async () => {
  await harFixture(async ({ start, request, response, send, checkpoint }) => {
    await start();
    const url = 'https://example.test/source',
      next = 'https://example.test/next',
      ims = 'https://ims-na1.adobelogin.com/private';
    const post = (id) =>
      request(
        id,
        url,
        {},
        { request: { url, method: 'POST', headers: {}, postData: 'not-recorded' } }
      );
    post('REDIRECT');
    request(
      'REDIRECT',
      next,
      {},
      { redirectResponse: { url, status: 302, headers: { Location: next, Referer: ims } } }
    );
    response('REDIRECT', next);
    post('LATE');
    send('Network.responseReceived', {
      requestId: 'LATE',
      hasExtraInfo: true,
      response: { url, status: 200, headers: {} },
    });
    send('Network.loadingFinished', { requestId: 'LATE' });
    const first = await checkpoint();
    assert.equal(first.log.entries.length, 0, JSON.stringify(first));
    send('Network.requestWillBeSentExtraInfo', {
      requestId: 'LATE',
      headersText: `Referer: ${ims}`,
    });
    send('Network.responseReceivedExtraInfo', { requestId: 'LATE', statusCode: 200, headers: {} });
    request('OK', next);
    response('OK', next);
    const last = await checkpoint(1);
    assert.equal(last.log.entries[0].request.url, next);
  });
});

test('HAR does not use preceding redirect extra headers for a failed later hop', async () => {
  await harFixture(async ({ start, request, send, checkpoint }) => {
    await start();
    const a = 'https://example.test/a',
      b = 'https://example.test/b';
    request('R', a);
    request('R', b, {}, { redirectResponse: { url: a, status: 302, headers: { Location: b } } });
    send('Network.responseReceivedExtraInfo', {
      requestId: 'R',
      statusCode: 302,
      headers: { Location: b, 'X-Hop': 'first' },
    });
    send('Network.loadingFailed', { requestId: 'R', timestamp: 3 });
    const { log } = await checkpoint();
    assert.deepEqual(
      log.entries.map((e) => e.request.url),
      [a]
    );
  });
});

test('HAR embeds completed ordinary disk-cache and service-worker responses only when requested', async () => {
  await harFixture(async ({ start, request, send, checkpoint }) => {
    await start(['--content=embed']);
    for (const source of ['fromDiskCache', 'fromServiceWorker']) {
      const url = `https://example.test/${source}`;
      request(source, url);
      send('Network.responseReceived', {
        requestId: source,
        loaderId: 'L',
        frameId: 'TAB',
        type: 'Fetch',
        hasExtraInfo: false,
        response: {
          url,
          status: 200,
          statusText: 'OK',
          protocol: 'h2',
          encodedDataLength: 0,
          mimeType: 'text/plain',
          headers: { 'content-type': 'text/plain', 'cache-control': 'public, max-age=3600' },
          fromDiskCache: source === 'fromDiskCache',
          fromServiceWorker: source === 'fromServiceWorker',
          ...(source === 'fromServiceWorker'
            ? { serviceWorkerResponseSource: 'cache-storage', cacheStorageCacheName: 'assets-v1' }
            : {}),
        },
      });
      send('Network.loadingFinished', { requestId: source, timestamp: 1.2, encodedDataLength: 0 });
    }
    const { log } = await checkpoint(2);
    assert.deepEqual(
      log.entries.map((e) => e.response.content.text),
      ['ordinary-body', 'ordinary-body']
    );
  });
});

test('HAR keeps both ordinary redirect hops while their promised extra info arrives later', async () => {
  await harFixture(async ({ start, file, request, send, checkpoint }) => {
    const held = await start();
    const a = 'https://example.test/a',
      b = 'https://example.test/b';
    request('R', a);
    request(
      'R',
      b,
      {},
      {
        redirectHasExtraInfo: true,
        redirectResponse: { url: a, status: 302, headers: { Location: b } },
      }
    );
    send('Network.responseReceived', {
      requestId: 'R',
      hasExtraInfo: true,
      response: { url: b, status: 200, headers: {} },
    });
    send('Network.loadingFinished', { requestId: 'R' });
    assert.equal((await checkpoint()).log.entries.length, 0);
    for (const code of [302, 200]) {
      send('Network.requestWillBeSentExtraInfo', { requestId: 'R', headers: {} });
      send('Network.responseReceivedExtraInfo', { requestId: 'R', statusCode: code, headers: {} });
    }
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
    const { log } = JSON.parse(await readFile(file, 'utf8'));
    assert.deepEqual(
      log.entries.map((e) => e.request.url),
      [a, b]
    );
  });
});

for (const name of ['Origin', 'Referer'])
  test(`HAR checks ${name} on a Fetch response before admission`, async () => {
    await harFixture(async ({ start, backend, request, response, send, checkpoint }) => {
      await start();
      const url = 'https://example.test/ordinary';
      request('R', url);
      send('Fetch.requestPaused', {
        requestId: 'F',
        networkId: 'R',
        frameId: 'TAB',
        resourceType: 'Fetch',
        request: { url, method: 'GET', headers: {} },
        responseStatusCode: 200,
        responseHeaders: [
          { name, value: 'https://ims-na1.adobelogin.com/private' },
          { name: 'Content-Length', value: '9' },
        ],
      });
      response('R', url);
      request('OK', `${url}/ok`);
      response('OK', `${url}/ok`);
      const { log } = await checkpoint();
      assert.deepEqual(
        log.entries.map((e) => e.request.url),
        [`${url}/ok`]
      );
      assert.ok(
        !backend.calls.some(
          (c) => ['R', 'F'].includes(c.params.requestId) && c.method.endsWith('getResponseBody')
        )
      );
    });
  });

for (const dest of [
  'https://ims-na1.adobelogin.com/authorize?client_id=id&state=private',
  'https://www.sliccy.ai/auth/callback?code=private&state=private',
])
  test(`HAR serializes guarded redirects with an ordinary source containing ${new URL(dest).hostname}`, async () => {
    await harFixture(async ({ start, request, send, checkpoint }) => {
      await start();
      const outer = 'https://example.test/start?next=' + encodeURIComponent(dest),
        location = 'https://seven.sliccy.ai/private';
      request('R', outer);
      send('Fetch.requestPaused', {
        requestId: 'F',
        networkId: 'R',
        resourceType: 'Fetch',
        frameId: 'TAB',
        request: { url: outer, method: 'GET', headers: {} },
        responseStatusCode: 302,
        responseHeaders: [{ name: 'Location', value: location }],
      });
      const har = await checkpoint();
      assert.equal(har.log.entries.length, 1, JSON.stringify(har));
      const serialized = JSON.stringify(har);
      for (const marker of [new URL(dest).hostname, 'client_id', 'state=', 'code='])
        assert.ok(!serialized.includes(marker), serialized);
    });
  });

test('HAR discards an early Fetch read across a credential commit and ordinary return', async () => {
  let continued;
  const resumed = new Promise((r) => {
    continued = r;
  });
  await harFixture(
    async ({ start, request, response, send, checkpoint }) => {
      await start();
      const url = 'https://example.test/r';
      request('R', url);
      send('Fetch.requestPaused', {
        requestId: 'F',
        networkId: 'R',
        frameId: 'TAB',
        resourceType: 'Fetch',
        request: { url, method: 'GET', headers: {} },
        responseStatusCode: 200,
        responseHeaders: [{ name: 'Content-Length', value: '5' }],
      });
      await resumed;
      response('R', url);
      const { log } = await checkpoint(1);
      assert.equal(log.entries[0].response.content.text, undefined);
    },
    {
      intercept(message, send) {
        if (message.method === 'Fetch.continueResponse' && message.params.requestId === 'F')
          continued();
        if (message.method !== 'Fetch.getResponseBody') return false;
        for (const origin of ['https://ims-na1.adobelogin.com', 'https://example.test'])
          send({
            method: 'Page.frameNavigated',
            sessionId: message.sessionId,
            params: {
              frame: { url: `${origin}/`, id: 'TAB', loaderId: 'L', securityOrigin: origin },
            },
          });
        send({
          id: message.id,
          sessionId: message.sessionId,
          result: { body: 'first', base64Encoded: false },
        });
        return true;
      },
    }
  );
});

test('HAR omits response-stage header ambiguity and failed-hop bodies before late guards arrive', async () => {
  await harFixture(async ({ start, request, send, checkpoint }) => {
    await start(['--content=embed', '--include-credentials']);
    const url = 'https://example.test/source';
    const post = (id) =>
      request(
        id,
        url,
        {},
        {
          request: {
            url,
            method: 'POST',
            headers: { Authorization: 'not-exported' },
            postData: 'not-exported',
          },
        }
      );
    post('PROJECTED');
    send('Fetch.requestPaused', {
      requestId: 'F',
      networkId: 'PROJECTED',
      frameId: 'TAB',
      resourceType: 'Fetch',
      request: { url, method: 'POST', headers: {} },
      responseStatusCode: 302,
      responseHeaders: [
        { name: 'Location', value: 'https://seven.sliccy.ai/private' },
        { name: 'Origin', value: 'https://ims-na1.adobelogin.com' },
      ],
    });
    post('FAILED');
    send('Network.responseReceivedExtraInfo', {
      requestId: 'FAILED',
      statusCode: 302,
      headers: { Location: 'https://example.test/next' },
    });
    send('Network.loadingFailed', { requestId: 'FAILED' });
    const first = await checkpoint();
    assert.ok(!JSON.stringify(first).includes('not-exported'));
    assert.ok(!first.log.entries.some((e) => e.response.redirectURL.includes('seven')));
    send('Network.requestWillBeSentExtraInfo', {
      requestId: 'FAILED',
      headers: { Referer: 'https://ims-na1.adobelogin.com' },
    });
  });
});

const hiddenHarUrls = {
  'seven protected origin': 'https://seven.sliccy.ai/private?password=hidden-marker',
  'relay callback with code and state':
    'https://www.sliccy.ai/auth/callback?code=hidden-marker&state=hidden-marker',
  'protected suffix and callback path': 'http://sub.app.sliccy.ai/auth/callback?code=hidden-marker',
  'vault host': 'https://vault.sliccy.ai/private?key=hidden-marker',
  'lease-pilot kept origin': 'https://lease-pilot.sliccy.ai/private?key=hidden-marker',
  'IMS production sign-in client':
    'https://ims-na1.adobelogin.com/ims/authorize?client_id=experience-catalyst-prod&redirect_uri=https%3A%2F%2Fwww.sliccy.ai%2Fauth%2Fcallback&state=hidden-marker',
  'IMS staging credential floor':
    'https://ims-na1-stg1.adobelogin.com/ims/authorize?client_id=stored-id&state=hidden-marker',
};

for (const [name, hidden] of Object.entries(hiddenHarUrls)) {
  test(`HAR excludes ${name} on request, response, Referer and redirect hops`, async () => {
    await harFixture(async ({ start, backend, request, response, checkpoint, send }) => {
      await start();
      const post = (id, url, extra = {}) =>
        request(
          id,
          url,
          {},
          {
            request: {
              url,
              method: 'POST',
              headers: { Authorization: 'hidden-marker' },
              postData: 'hidden-marker',
            },
            ...extra,
          }
        );
      const ordinary = 'https://example.test/';
      post('REQUEST', hidden);
      response('REQUEST', ordinary);
      post('RESPONSE', ordinary);
      response('RESPONSE', hidden, { 'Set-Cookie': 'private=hidden-marker' });
      request('REFERER', ordinary, { Referer: hidden, Authorization: 'hidden-marker' });
      response('REFERER', ordinary, { 'Set-Cookie': 'private=hidden-marker' });
      request('HOP', `${ordinary}redirect`);
      send('Network.responseReceivedExtraInfo', {
        requestId: 'HOP',
        statusCode: 302,
        headers: { Location: hidden },
      });
      send('Network.loadingFailed', { requestId: 'HOP', timestamp: 1.2, errorText: 'blocked' });
      request('OK', `${ordinary}ok`);
      response('OK', `${ordinary}ok`);
      const { log } = await checkpoint();
      assert.ok(log.entries.some((e) => e.request.url.endsWith('/ok')));
      assert.ok(!JSON.stringify(log).includes('hidden-marker'), JSON.stringify(log));
      for (const entry of log.entries.filter((e) => !e.request.url.endsWith('/ok'))) {
        assert.ok(entry.request.url.startsWith(ordinary));
        assert.equal(entry.request.postData, undefined);
        assert.equal(entry.response.content.text, undefined);
        if (entry.response.redirectURL)
          assert.equal(entry.response.redirectURL, new URL(hidden).origin);
      }
      assert.ok(
        !backend.calls.some(
          (c) => /getResponseBody|getRequestPostData/.test(c.method) && c.params.requestId !== 'OK'
        )
      );
    });
  });
}

test('HAR redacts protected URLs in ordinary form fields, JSON secrets, and nested request queries, not arbitrary passwords or tokens', async () => {
  await harFixture(async ({ start, request, response, checkpoint }) => {
    await start();
    const relay = hiddenHarUrls['relay callback with code and state'];
    const url = 'https://example.test/submit?next=https://seven.sliccy.ai/path?token=hidden-marker';
    for (const [id, mime, text] of [
      [
        'form',
        'application/x-www-form-urlencoded',
        new URLSearchParams({
          password: 'ordinary-password',
          token: 'ordinary-token',
          callback: relay,
        }).toString(),
      ],
      [
        'json',
        'application/json',
        JSON.stringify({ password: 'ordinary-password', token: 'ordinary-token', secret: relay }),
      ],
    ]) {
      request(
        id,
        url,
        {},
        { request: { url, method: 'POST', headers: { 'Content-Type': mime }, postData: text } }
      );
      response(id, url);
    }
    const { log } = await checkpoint();
    assert.equal(log.entries.length, 2, JSON.stringify(log));
    assert.ok(!JSON.stringify(log).includes('hidden-marker'), JSON.stringify(log));
    for (const { request } of log.entries) {
      assert.equal(new URL(request.url).searchParams.get('next'), 'https://seven.sliccy.ai');
      assert.match(request.postData.text, /ordinary-password/);
      assert.match(request.postData.text, /ordinary-token/);
    }
  });
});

test('HAR omits over-limit and streaming bodies without issuing body reads', async () => {
  await harFixture(async ({ backend, start, request, send, checkpoint }) => {
    await start();
    for (const [id, headers] of [
      ['large', { 'Content-Length': '8388609' }],
      ['stream', { 'Content-Type': 'text/event-stream' }],
    ]) {
      const url = `https://example.test/${id}`;
      request(
        id,
        url,
        {},
        {
          request: {
            url,
            method: 'POST',
            headers: { 'Content-Length': '8388609' },
            hasPostData: true,
          },
        }
      );
      send('Network.responseReceived', {
        requestId: id,
        timestamp: 1.1,
        response: {
          url,
          headers,
          status: 200,
          mimeType: headers['Content-Type'] ?? 'application/octet-stream',
        },
      });
      send('Network.loadingFinished', { requestId: id, timestamp: 1.2 });
    }
    const { log } = await checkpoint(2);
    for (const entry of log.entries) {
      assert.equal(entry.response.content.text, undefined);
      assert.equal(entry.request.postData, undefined);
    }
    assert.ok(!backend.calls.some((c) => /getResponseBody|getRequestPostData/.test(c.method)));
  });
});

test('HAR without a content flag remains metadata only', async () => {
  await harFixture(async ({ start, request, response, checkpoint, backend }) => {
    await start([]);
    const url = 'https://example.test/data';
    request('R', url, {}, { request: { url, method: 'POST', headers: {}, postData: 'ordinary' } });
    response('R', url);
    const { log } = await checkpoint(1);
    assert.equal(log.entries[0].request.postData, undefined);
    assert.equal(log.entries[0].response.content.text, undefined);
    assert.ok(!backend.calls.some((c) => /getResponseBody|getRequestPostData/.test(c.method)));
  });
});

test('HAR --content omit atomically checkpoints metadata without bodies or credentials', async () => {
  await harFixture(async ({ home, backend, file, start, request, response, checkpoint }) => {
    const held = await start(['--content=omit']);
    const ready = await held.event('ready');
    assert.match(ready.recordingId, /^rec-/);
    assert.equal(ready.path, file);
    const other = await harCommand(backend.url, ['-s=other', 'har-stop'], home);
    assert.equal(other.code, 1);
    assert.match(other.stderr, /no HAR recording/);
    const again = await harCommand(backend.url, ['har-start', file], home);
    assert.equal(again.code, 1);
    assert.match(again.stderr, /already in progress/);
    const url = 'https://example.test/api?q=one';
    const headers = {
      Cookie: 'credential-cookie',
      Authorization: 'credential-authorization',
      'Proxy-Authorization': 'credential-proxy',
      Accept: 'text/plain',
    };
    request('R', url, {}, { request: { url, method: 'POST', headers, hasPostData: true } });
    response('R', 'https://example.test/api?q=one', {
      'Set-Cookie': 'credential-set-cookie',
      'X-OK': 'yes',
    });
    const har = await checkpoint(1);
    assert.equal(har.log.version, '1.2');
    assert.equal(har.log.entries.length, 1);
    const entry = har.log.entries[0];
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
      request(
        `BAD${index}`,
        url,
        {},
        { request: { url, method: 'POST', headers: {}, hasPostData: true } }
      );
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
      frameId: 'TAB',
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
    const bodyCalls = backend.calls.filter((call) =>
      ['Network.getResponseBody', 'Network.getRequestPostData'].includes(call.method)
    );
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

test('HAR admits only the ordinary main document ending a pause and omits unverified candidates', async () => {
  await harFixture(async ({ home, backend, tab, start, send, request, response, checkpoint }) => {
    tab.url = 'about:blank';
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
    send('Page.frameNavigated', {
      frame: { id: 'TAB', loaderId: 'L', url: tab.url, securityOrigin: 'https://example.test' },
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
    const held = await start(['--content=omit']);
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

test('HAR preserves the existing output at startup and replaces a final symlink without changing its referent', {
  skip: process.platform === 'win32',
}, async () => {
  await harFixture(async ({ file, home, start, request, response, checkpoint }) => {
    const target = path.join(home, 'previous');
    await writeFile(target, 'previous archive');
    await chmod(target, 0o644);
    await symlink(target, file);
    await start();
    assert.equal(await readFile(file, 'utf8'), 'previous archive');
    request('R', 'https://example.test/current');
    response('R', 'https://example.test/current');
    const har = await checkpoint(1);
    assert.equal(har.log.version, '1.2');
    assert.equal((await stat(file)).mode & 0o777, 0o600);
    assert.equal((await stat(target)).mode & 0o777, 0o644);
    assert.equal(await readFile(target, 'utf8'), 'previous archive');
  });
});

test('HAR keeps authoritative response headers for a 200 next to 304 extra info and rejects a child frame', async () => {
  await harFixture(async ({ start, send, request, response, checkpoint }) => {
    await start();
    const url = 'https://example.test/current';
    request('CHILD', url, { 'X-Child': 'child-only' }, { frameId: 'CHILD', loaderId: 'child' });
    response('CHILD', url, { 'X-Child': 'child-only' });
    request('R', url);
    send('Network.responseReceivedExtraInfo', {
      requestId: 'R',
      statusCode: 304,
      headers: { 'X-Value': 'other-hop' },
    });
    response('R', url, { 'X-Value': 'current' });
    const har = await checkpoint();
    assert.equal(har.log.entries.length, 1);
    assert.ok(!JSON.stringify(har).includes('other-hop'));
    assert.ok(!JSON.stringify(har).includes('child-only'));
    assert.equal(
      har.log.entries[0].response.headers.find((h) => h.name === 'X-Value').value,
      'current'
    );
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
    assert.equal(JSON.parse(next.stdout.trim().split('\n').at(-1)).reason, 'stdin');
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
        await fast.event('ready');
        release();
        slow.child.stdin.end();
        const rejected = await slow.ended;
        assert.equal(rejected.code, 1, rejected.stdout);
        assert.match(rejected.stderr, /already in progress/);
        const stopped = await harCommand(backend.url, ['har-stop'], home);
        assert.equal(stopped.code, 0, stopped.stderr);
        assert.equal((await fast.ended).code, 0);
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
      backend.targets.push({ targetId, url });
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
    }
  });
});
