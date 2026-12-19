import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test from 'node:test';
import { fakeCdp } from './fake-cdp.mjs';
import './watchdog.mjs';

const discovery = new URL('../../packages/sliccy-browser/src/discover.js', import.meta.url).href;
const hook = registerHooks({
  load(url, context, next) {
    if (url !== discovery) return next(url, context);
    return {
      format: 'module',
      shortCircuit: true,
      source: 'export const resolveCdpEndpoint = () => ({url: globalThis.sliccyZoneFixture});',
    };
  },
});
const { default: browser, REFUSAL } = await import('../../packages/sliccy-browser/src/browser.js');
const { refusal } = await import('../../packages/sliccy-browser/src/guard.js');
hook.deregister();

const INVALID = refusal('url.invalid');
const zoneHosts = [
  'http://xn--a.sliccy.ai/',
  'http://xn--1ug.sliccy.ai/',
  'https://xn--a.sliccy.ai/',
  'https://xn--1ug.sliccy.ai/',
  'https://xn--4db870i.sliccy.ai/',
  'https://\u05d0\u1b3a.sliccy.ai/',
  'https://\u05d0\u1b3c\u05d0.sliccy.ai/',
  'http://\u0627\u1b42.sliccy.ai/',
];
const unparseable = ['https://xn--a.b.sliccy.ai/', 'https://xn--4db870i.example/'];
const ok = 'https://example.test/';

function zoneFake(url) {
  const fetched = [];
  const site = URL.parse(url);
  const ascii = site ? `${site.protocol}//${site.hostname}` : url;
  const written = url.replace(/\/$/, '');
  return {
    fetched,
    options: {
      answers: {
        'Network.getCookies': {
          cookies: [
            { name: 'host', value: 'ZONE', domain: site?.hostname ?? 'x', path: '/' },
            {
              name: 'partition',
              value: 'ZONE',
              domain: 'widget.example',
              path: '/',
              partitionKey: { topLevelSite: ascii, hasCrossSiteAncestor: true },
            },
            {
              name: 'written',
              value: 'ZONE',
              domain: 'widget.example',
              path: '/',
              partitionKey: { topLevelSite: written, hasCrossSiteAncestor: true },
            },
            { name: 'ok', value: 'allowed', domain: 'example.test', path: '/' },
          ],
        },
      },
      intercept(message, send) {
        if (message.method !== 'Runtime.evaluate') return false;
        const expression = String(message.params?.expression ?? '');
        let value;
        if (expression.trim() === 'document.baseURI') value = { type: 'string', value: ok };
        else if (expression.includes('await fetch(')) {
          fetched.push(expression);
          value = {
            type: 'object',
            value: { status: 200, statusText: 'OK', headers: {}, body: 'ok', url },
          };
        } else return false;
        send({
          id: message.id,
          ...(message.sessionId ? { sessionId: message.sessionId } : {}),
          result: { result: value },
        });
        return true;
      },
    },
  };
}

async function withEndpoint(explicit, url, work) {
  const { fetched, options } = zoneFake(url);
  const fake = await fakeCdp(options);
  fake.targets.splice(
    0,
    fake.targets.length,
    { targetId: 'HOST', url, type: 'page' },
    { targetId: 'OK', url: ok, type: 'page' }
  );
  const previous = process.env.SLICC_CDP_URL;
  globalThis.sliccyZoneFixture = fake.url;
  if (explicit) process.env.SLICC_CDP_URL = fake.url;
  else delete process.env.SLICC_CDP_URL;
  try {
    await work(fake, fetched);
  } finally {
    if (previous === undefined) delete process.env.SLICC_CDP_URL;
    else process.env.SLICC_CDP_URL = previous;
    delete globalThis.sliccyZoneFixture;
    await new Promise((resolve) => setTimeout(resolve, 10));
    await fake.close();
  }
}

const creations = (fake) => fake.calls.filter((call) => call.method === 'Target.createTarget');

for (const explicit of [false, true]) {
  const endpoint = explicit ? 'SLICC_CDP_URL' : 'discovered';
  test(`on a ${endpoint} endpoint, a zone host whose IDNA fails is refused like a Seven host`, async () => {
    for (const url of zoneHosts) {
      await withEndpoint(explicit, url, async (fake, fetched) => {
        assert.equal((await browser.findTab({ urlMatch: '.*' }))?.targetId, 'OK', url);
        await assert.rejects(browser.eval('HOST', '1'), { message: REFUSAL }, url);
        await assert.rejects(browser.ensureTab(url), { message: REFUSAL }, url);
        assert.equal(creations(fake).length, 0, url);
        await assert.rejects(browser.fetch('OK', url), { message: REFUSAL }, url);
        assert.deepEqual(fetched, [], url);
        for (const name of ['host', 'partition', 'written'])
          assert.equal(await browser.cookie('OK', name), null, `${url} ${name}`);
        assert.equal(await browser.cookie('OK', 'ok'), 'allowed', url);
        await assert.rejects(
          browser.websocket.on('HOST').forward({ sink: 'log' }),
          { message: REFUSAL },
          url
        );
      });
    }
  });

  test(`on a ${endpoint} endpoint, a host that stays unparseable keeps its previous answer`, async () => {
    for (const url of unparseable) {
      await withEndpoint(explicit, url, async (fake, fetched) => {
        if (explicit) {
          assert.equal(await browser.eval('HOST', '1'), 'fake-eval', url);
          assert.equal((await browser.fetch('OK', url))?.status, 200, url);
          assert.equal(fetched.length, 1, url);
        } else {
          await assert.rejects(browser.eval('HOST', '1'), { message: INVALID }, url);
          await assert.rejects(browser.ensureTab(url), { message: INVALID }, url);
          await assert.rejects(browser.fetch('OK', url), { message: INVALID }, url);
          assert.equal(creations(fake).length, 0, url);
          assert.deepEqual(fetched, [], url);
        }
      });
    }
  });
}
