import assert from 'node:assert/strict';
import test from 'node:test';
import { fakeCdp } from './fake-cdp.mjs';
import { guarded } from './guard-client.mjs';
import './watchdog.mjs';

const PAGE = 'https://example.test/page';
const TOKEN = 'VAULTTOKEN';
const EXTENSION = 'chrome-extension://abcdefghijklmnopabcdefghijklmnop/theme.css';
const chains = {
  fromVault: {
    hops: ['https://vault.sliccy.ai/start', `https://idp.example.test/cb?code=${TOKEN}`],
    header: { sourceURL: `https://idp.example.test/cb?code=${TOKEN}`, sourceMapURL: 'cb.css.map' },
    shown: { sourceURL: 'https://idp.example.test', sourceMapURL: '' },
  },
  toExtension: {
    hops: ['https://example.test/hop.css', EXTENSION],
    header: { sourceURL: 'https://example.test/hop.css' },
    shown: null,
  },
  toFile: {
    hops: ['https://example.test/local.css', 'file:///etc/theme.css'],
    header: { sourceURL: 'https://example.test/local.css' },
    shown: null,
  },
  fromVaultFirstOther: {
    first: 'Other',
    hops: ['https://vault.sliccy.ai/begin', `https://idp.example.test/back?code=${TOKEN}`],
    header: { sourceURL: `https://idp.example.test/back?code=${TOKEN}` },
    shown: { sourceURL: 'https://idp.example.test' },
  },
  toExtensionFirstUntyped: {
    first: null,
    hops: ['https://example.test/via.css', `${EXTENSION}?v=2`],
    header: { sourceURL: 'https://example.test/via.css' },
    shown: null,
  },
  ordinary: {
    hops: ['https://example.test/a.css', 'https://cdn.example.test/a.css?v=2'],
    header: { sourceURL: 'https://cdn.example.test/a.css?v=2', sourceMapURL: 'a.css.map?v=2' },
    shown: { sourceURL: 'https://cdn.example.test/a.css?v=2', sourceMapURL: 'a.css.map?v=2' },
  },
};

async function page(t) {
  const senders = new Map();
  const fake = await fakeCdp({
    tabSessions: true,
    intercept({ id, method, params, sessionId }, send) {
      if (sessionId) senders.set(sessionId, send);
      const answer = (result) => {
        send({ id, result, ...(sessionId ? { sessionId } : {}) });
        return true;
      };
      if (method === 'CSS.getStyleSheetText')
        return answer({ text: `text of ${params.styleSheetId}` });
      if (method === 'CSS.startRuleUsageTracking') return answer({});
      if (method === 'CSS.stopRuleUsageTracking')
        return answer({
          ruleUsage: Object.keys(chains).map((styleSheetId) => ({
            styleSheetId,
            startOffset: 0,
            endOffset: 1,
            used: true,
          })),
        });
      if (method === 'Runtime.evaluate' && params.expression === 'location.search')
        return answer({
          result: { type: 'string', value: `?next=//vault.sliccy.ai/p?k=${TOKEN}` },
        });
      return false;
    },
  });
  fake.targets.push({ targetId: 'TAB', url: PAGE });
  t.after(() => fake.close());
  const client = await guarded(fake.url, 'https://seven.sliccy.ai', {
    variant: 'prompt',
    detachDelay: 0,
  });
  t.after(() => client.close());
  const { sessionId } = await client.send('Target.attachToTarget', {
    targetId: 'TAB',
    flatten: true,
  });
  await client.send('Page.getFrameTree', {}, sessionId);
  return {
    fake,
    client,
    sessionId,
    emit: (event) => senders.get(sessionId)({ sessionId, ...event }),
  };
}

function redirect(emit, requestId, hops, first = 'Stylesheet') {
  emit({
    method: 'Network.requestWillBeSent',
    params: {
      requestId,
      loaderId: 'TAB',
      frameId: 'TAB',
      documentURL: PAGE,
      ...(first ? { type: first } : {}),
      request: { url: hops[0], method: 'GET', headers: {} },
    },
  });
  for (let at = 1; at < hops.length; at++)
    emit({
      method: 'Network.requestWillBeSent',
      params: {
        requestId,
        loaderId: 'TAB',
        frameId: 'TAB',
        documentURL: PAGE,
        type: 'Stylesheet',
        redirectResponse: { url: hops[at - 1], status: 302, headers: { Location: hops[at] } },
        request: { url: hops[at], method: 'GET', headers: {} },
      },
    });
}

test('protected URLs written without a scheme are cut to their origin in events and replies', async (t) => {
  const { client, sessionId, emit } = await page(t);
  for (const method of ['Network.enable', 'Log.enable']) await client.send(method, {}, sessionId);
  const mark = client.events.length;
  const request = (requestId, url, headers, initiator) => ({
    method: 'Network.requestWillBeSent',
    params: {
      requestId,
      loaderId: 'TAB',
      frameId: 'TAB',
      documentURL: PAGE,
      type: 'XHR',
      timestamp: 1,
      wallTime: 1,
      initiator,
      request: { url, method: 'GET', headers },
    },
  });
  emit(request('XHR1', 'https://example.test/api', {}, { type: 'other' }));
  emit({
    method: 'Network.responseReceived',
    params: {
      requestId: 'XHR1',
      loaderId: 'TAB',
      frameId: 'TAB',
      type: 'XHR',
      timestamp: 1,
      response: {
        url: 'https://example.test/api',
        status: 200,
        headers: { Link: `<//vault.sliccy.ai/l?k=${TOKEN}>; rel=preload` },
      },
    },
  });
  emit(
    request(
      'XHR2',
      'https://example.test/ref',
      { Referer: `//vault.sliccy.ai/p?k=${TOKEN}` },
      { type: 'other' }
    )
  );
  emit(
    request(
      'XHR3',
      'https://example.test/init',
      {},
      { type: 'script', url: `\\\\seven.sliccy.ai\\os?k=${TOKEN}` }
    )
  );
  emit(request('XHR4', 'https://example.test/go', {}, { type: 'other' }));
  emit({
    method: 'Network.requestWillBeSent',
    params: {
      ...request('XHR4', `https://vault.sliccy.ai/next?k=${TOKEN}`, {}, { type: 'other' }).params,
      redirectResponse: {
        url: 'https://example.test/go',
        status: 302,
        headers: { Location: `//vault.sliccy.ai/next?k=${TOKEN}` },
      },
    },
  });
  emit({
    method: 'Log.entryAdded',
    params: {
      entry: {
        source: 'network',
        level: 'info',
        timestamp: 1,
        text: `moved to //vault.sliccy.ai/p?k=${TOKEN} today`,
      },
    },
  });
  await client.send('Page.getFrameTree', {}, sessionId);
  const events = client.events.slice(mark).filter((e) => e.sessionId === sessionId);
  const sent = events.filter((e) => e.method === 'Network.requestWillBeSent');
  assert.deepEqual(
    sent.map((e) => e.params.requestId),
    ['XHR1', 'XHR4', 'XHR4']
  );
  assert.equal(sent[2].params.redirectResponse.headers.Location, 'https://vault.sliccy.ai');
  assert.equal(sent[2].params.request.url, 'https://vault.sliccy.ai');
  const logged = events.find((e) => e.method === 'Log.entryAdded');
  assert.equal(logged.params.entry.text, 'moved to //vault.sliccy.ai today');
  const reply = await client.send('Runtime.evaluate', { expression: 'location.search' }, sessionId);
  assert.equal(reply.result.value, '?next=//vault.sliccy.ai');
  assert.ok(!JSON.stringify([events, reply]).includes(TOKEN));
});

test('a style sheet redirected from a protected site shows only origins, and one sent on to an extension or a file stays withheld, whatever type its first request had', async (t) => {
  const { fake, client, sessionId, emit } = await page(t);
  for (const method of ['Network.enable', 'DOM.enable', 'CSS.enable', 'CSS.startRuleUsageTracking'])
    await client.send(method, {}, sessionId);
  const mark = client.events.length;
  for (let at = 0; at < 200; at++)
    emit({
      method: 'Network.requestWillBeSent',
      params: {
        requestId: `XHR-${at}`,
        loaderId: 'TAB',
        frameId: 'TAB',
        documentURL: PAGE,
        type: 'XHR',
        request: { url: `https://example.test/api/${at}`, method: 'GET', headers: {} },
      },
    });
  for (const [id, { hops, header, first }] of Object.entries(chains)) {
    redirect(emit, `R-${id}`, hops, first);
    emit({
      method: 'CSS.styleSheetAdded',
      params: {
        header: { styleSheetId: id, frameId: 'TAB', origin: 'regular', isInline: false, ...header },
      },
    });
  }
  await client.send('Page.getFrameTree', {}, sessionId);
  const shown = Object.fromEntries(
    client.events
      .slice(mark)
      .filter((e) => e.sessionId === sessionId && e.method === 'CSS.styleSheetAdded')
      .map((e) => [
        e.params.header.styleSheetId,
        { sourceURL: e.params.header.sourceURL, sourceMapURL: e.params.header.sourceMapURL },
      ])
  );
  const expected = Object.fromEntries(
    Object.entries(chains)
      .filter(([, { shown }]) => shown)
      .map(([id, { shown }]) => [id, { sourceMapURL: undefined, ...shown }])
  );
  assert.deepEqual(shown, expected);
  for (const [id, { shown: visible }] of Object.entries(chains)) {
    const from = fake.calls.length;
    const read = client.send('CSS.getStyleSheetText', { styleSheetId: id }, sessionId);
    if (visible) assert.deepEqual(await read, { text: `text of ${id}` }, id);
    else await assert.rejects(read, /slicc: refused/, id);
    const forwarded = fake.calls
      .slice(from)
      .filter((call) => call.method === 'CSS.getStyleSheetText').length;
    assert.equal(forwarded, visible ? 1 : 0, id);
  }
  const usage = await client.send('CSS.stopRuleUsageTracking', {}, sessionId);
  assert.deepEqual(
    usage.ruleUsage.map((row) => row.styleSheetId),
    Object.keys(chains).filter((id) => chains[id].shown)
  );
  assert.ok(!JSON.stringify(client.events.slice(mark)).includes(TOKEN));
});
