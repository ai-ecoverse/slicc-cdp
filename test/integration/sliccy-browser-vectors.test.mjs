import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test from 'node:test';
import { engine } from '@ai-ecoverse/slicc-browsers/engine';
import { run } from '@ai-ecoverse/slicc-browsers/guard-runner';
import set from '@ai-ecoverse/slicc-browsers/guard-vectors.json' with { type: 'json' };
import vectors from '@ai-ecoverse/slicc-browsers/protected.json' with { type: 'json' };
import { fakeCdp } from './fake-cdp.mjs';
import { differential } from './sliccy-browser-differential.mjs';
import './watchdog.mjs';

const guard = engine();
const discovery = new URL('../../packages/sliccy-browser/src/discover.js', import.meta.url).href;
const hook = registerHooks({
  load(url, context, next) {
    if (url !== discovery) return next(url, context);
    return {
      format: 'module',
      shortCircuit: true,
      source: 'export const resolveCdpEndpoint = () => ({url: globalThis.sliccyVectorFixture});',
    };
  },
});
const { default: browser } = await import('../../packages/sliccy-browser/src/browser.js');
hook.deregister();

const blocked = (verdict, explicit) =>
  explicit ? ['seven', 'slicc'].includes(verdict.role) : verdict.protected;

function sealed(failed, explicit) {
  if (!failed) return false;
  const verdict = guard.urlClass(failed);
  return verdict.role === 'unparseable' || blocked(verdict, explicit);
}

test('the frozen matcher and the engine agree apart from the listed decision changes', (t) => {
  const { count, exceptions } = differential();
  t.diagnostic(
    `${count} comparisons; ${exceptions.length} named changes; engine ${guard.info().digest}`
  );
});

const capabilities = { scope: 'sliccy-browser', rawCdp: false };

function pageClient(tab) {
  return {
    transport: 'sliccy-browser',
    events: [],
    async send(method, params) {
      if (!globalThis.sliccyVectorFixture || method !== 'Runtime.evaluate')
        throw new Error(`no public API fixture for ${method}`);
      return { result: { value: await browser.evalAsync(tab, params.expression) } };
    },
  };
}

test('account for every published guard-vector row without claiming raw CDP coverage', async (t) => {
  const execution = await run(set, {
    capabilities,
    client: pageClient('ordinary'),
    targets: Object.fromEntries(
      Object.keys(set.targets).map((name) => [name, `https://${name}.fixture.invalid`])
    ),
    fixture: {
      log: () => [],
      redirectSecret() {
        throw new Error('no interception API');
      },
    },
  });
  const result = execution.summary({
    guard: 'sliccy-browser',
    sha: process.env.GITHUB_SHA ?? 'local',
  });
  t.diagnostic(result.line);
  assert.equal(
    result.results.length,
    set.vectors.reduce((n, row) => n + row.targets.length * Object.keys(set.variants).length, 0)
  );
  assert.deepEqual(result.missing, []);
  assert.deepEqual(result.forged, []);
  assert.equal(result.observerSkipped, 0);
  assert.equal(result.incomplete, 0);
  assert.equal(result.pass, false);
  assert.match(result.line, /^GUARD-INCOMPLETE .*rawCdp:false/);
  assert.ok(result.skips['not-supported:rawCdp'] > 0);
});

for (const explicit of [false, true])
  test(`public API decisions match the engine (${explicit ? 'explicit' : 'discovered'} endpoint)`, async (t) => {
    const fake = await fakeCdp({
      answers: {
        'Network.getCookies': {
          cookies: vectors.cookieDomains.map(({ domain }, i) => ({
            name: String(i),
            domain,
            value: 'visible',
          })),
        },
      },
    });
    const previous = process.env.SLICC_CDP_URL;
    globalThis.sliccyVectorFixture = fake.url;
    if (explicit) process.env.SLICC_CDP_URL = fake.url;
    else delete process.env.SLICC_CDP_URL;
    const pages = [...new Set(vectors.urls.map((row) => row.url))]
      .map((url) => ({ url }))
      .concat(vectors.targets);
    let checked = 0;
    try {
      for (const [i, row] of pages.entries()) {
        const targetId = `page-${i}`;
        const type = row.type ?? 'page';
        const url =
          row.documentURL === vectors.errorPage.url &&
          (row.unreachableURL === row.url || row.url === '')
            ? row.documentURL
            : row.url;
        const frame = {
          id: targetId,
          url,
          securityOrigin: row.contextOrigin,
          unreachableUrl: row.unreachableURL,
        };
        fake.targets.splice(0, fake.targets.length, { targetId, url: row.url, type, frame });
        const verdict = guard.targetClass(row);
        const denied = blocked(verdict, explicit) || (!explicit && type !== 'page');
        if (type === 'page') {
          const listed = browser.findTab({ urlMatch: '.*' });
          if (denied) await assert.rejects(listed, /slicc: refused:/, JSON.stringify(row));
          else {
            const tab = await listed;
            assert.equal(tab?.targetId, targetId, JSON.stringify(row));
            const raw = guard.urlClass(row.url);
            if (blocked(raw, explicit)) {
              assert.equal(tab.url, raw.origin, JSON.stringify(row));
              assert.equal(tab.title, '', JSON.stringify(row));
            }
          }
          checked++;
        }
        const evalResult = browser.eval(targetId, '42');
        if (denied || sealed(row.unreachableURL, explicit))
          await assert.rejects(evalResult, /slicc: refused:/, JSON.stringify(row));
        else assert.equal(await evalResult, 'fake-eval', JSON.stringify(row));
        checked++;
      }
      const url = 'https://ordinary.fixture.invalid/';
      for (const [i, row] of vectors.frames.entries()) {
        const targetId = `root-${i}`;
        const frame = {
          id: 'child',
          parentId: targetId,
          url: row.url,
          securityOrigin: row.securityOrigin ?? row.contextOrigin,
          unreachableUrl: row.unreachableURL,
        };
        const facts = {
          url: frame.url,
          documentURL: frame.url,
          securityOrigin: frame.securityOrigin,
          unreachableURL: frame.unreachableUrl,
        };
        fake.targets.splice(0, fake.targets.length, {
          targetId,
          url,
          tree: { frame: { id: targetId, url }, childFrames: [{ frame }] },
        });
        const result = browser.websocket.on(targetId).forward({ sink: 'log' });
        if (blocked(guard.frameClass(facts), explicit) || sealed(facts.unreachableURL, explicit))
          await assert.rejects(result, /slicc: refused:/, JSON.stringify(row));
        else await (await result).close();
        checked++;
      }
      fake.targets.splice(0, fake.targets.length, { targetId: 'ordinary', url });
      const check = {
        result: 'value',
        path: 'result.result.value',
        equals: 'fake-eval',
        observer: 'client',
      };
      const local = await run(
        {
          ...set,
          vectors: [
            {
              id: 'sliccy.bound-page',
              kind: 'cdp',
              scope: 'sliccy-browser',
              targets: ['ordinary'],
              setup: [],
              trigger: [{ page: 'eval', expression: 'document.title', as: 'value' }],
              observe: { readable: { check } },
              liveCheck: check,
              expected: { readable: true },
              control: { origin: 'ordinary', via: 'guard', expected: { readable: true } },
            },
          ],
        },
        {
          capabilities,
          client: pageClient('ordinary'),
          targets: { ordinary: url },
          fixture: { log: () => [] },
        }
      );
      assert.equal(
        local.summary({ guard: 'sliccy-browser' }).pass,
        true,
        JSON.stringify(local.results)
      );
      for (const [i, row] of vectors.cookieDomains.entries()) {
        assert.equal(
          await browser.cookie('ordinary', String(i)),
          guard.cookieDomain(row.domain) ? null : 'visible',
          row.domain
        );
        checked++;
      }
      t.diagnostic(
        `PUBLIC-API-PASS sliccy-browser ${explicit ? 'explicit' : 'discovered'}: ${checked} decisions, engine ${guard.info().digest}`
      );
    } finally {
      if (previous === undefined) delete process.env.SLICC_CDP_URL;
      else process.env.SLICC_CDP_URL = previous;
      delete globalThis.sliccyVectorFixture;
      await new Promise((resolve) => setTimeout(resolve, 10));
      await fake.close();
    }
  });
