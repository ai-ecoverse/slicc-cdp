import assert from 'node:assert/strict';
import { fixtureServer } from '@ai-ecoverse/slicc-browsers/fixture';
import { launchBrowser } from './browser.mjs';
import { chromeTest as test } from './chrome-policy.mjs';
import { guarded, observer } from './guard-client.mjs';
import { browserArgs, origins } from './guard-fixture.mjs';

async function navigate(raw, session, url) {
  const loaded = raw.waitEvent(
    (event) => event.method === 'Page.loadEventFired' && event.sessionId === session,
    15000
  );
  await raw.send('Page.navigate', { url }, session);
  await loaded;
}

const untouched = { injected: false, binding: 'undefined', decoded: 'a' };

async function read(raw, session, contextId) {
  return (
    await raw.send(
      'Runtime.evaluate',
      {
        expression:
          "({injected:globalThis.__persistent_probe === true,binding:typeof globalThis.persistentProbeBinding,decoded:atob('YQ==') ?? null})",
        returnByValue: true,
        ...(contextId ? { contextId } : {}),
      },
      session
    )
  ).result.value;
}

test('persistent page capabilities are denied before later documents', {
  timeout: 180000,
}, async (t) => {
  const fixture = await fixtureServer();
  const sites = origins(fixture);
  try {
    for (const variant of ['navigation', 'history', 'child']) {
      await t.test(variant, async () => {
        const browser = await launchBrowser(browserArgs());
        const raw = await observer(browser.wsUrl);
        const client = await guarded(browser.wsUrl, sites.client, {
          variant: 'prompt',
          detachDelay: 2000,
        });
        try {
          const { targetId } = await raw.send('Target.createTarget', {
            url: 'about:blank',
            background: true,
          });
          const { sessionId } = await raw.send('Target.attachToTarget', {
            targetId,
            flatten: true,
          });
          await raw.send('Page.enable', {}, sessionId);
          if (variant === 'history') await navigate(raw, sessionId, `${sites.seven}/doc`);
          await navigate(raw, sessionId, `${sites.ordinary}/doc`);
          const { sessionId: held } = await client.send('Target.attachToTarget', {
            targetId,
            flatten: true,
          });
          for (const [method, params] of [
            [
              'Page.addScriptToEvaluateOnNewDocument',
              { source: 'globalThis.__persistent_probe = true' },
            ],
            ['Page.setBypassCSP', { enabled: true }],
            ['Network.setExtraHTTPHeaders', { headers: { 'x-persistent-probe': 'changed' } }],
            ['Emulation.setScriptExecutionDisabled', { value: true }],
          ])
            await assert.rejects(client.send(method, params, held), /slicc: refused:/);
          await client.send('Runtime.enable', {}, held);
          const context = client.events.find(
            (event) =>
              event.method === 'Runtime.executionContextCreated' &&
              event.sessionId === held &&
              event.params.context.auxData?.isDefault
          )?.params.context;
          assert.ok(context, 'a verified ordinary main-world context was observed');
          assert.deepEqual(await read(raw, sessionId), untouched);
          const worldName = 'persistent-probe';
          await client.send(
            'Page.createIsolatedWorld',
            { frameId: context.auxData.frameId, worldName },
            held
          );
          for (const scope of [
            {},
            { executionContextName: worldName },
            { executionContextId: context.id },
          ]) {
            for (const name of ['persistentProbeBinding', 'atob']) {
              await assert.rejects(
                client.send('Runtime.addBinding', { name, ...scope }, held),
                /slicc: refused:/
              );
            }
          }
          assert.deepEqual(await read(raw, sessionId), untouched);
          if (variant !== 'child') {
            const url = `${variant === 'history' ? sites.seven : sites.vault}/doc`;
            let method = 'Runtime.evaluate';
            let params = { expression: `location.assign(${JSON.stringify(url)})` };
            if (variant === 'history') {
              const history = await raw.send('Page.getNavigationHistory', {}, sessionId);
              const entry = history.entries.find((item) => item.url === url);
              assert.ok(entry);
              method = 'Page.navigateToHistoryEntry';
              params = { entryId: entry.id };
            }
            const committed = raw.waitEvent(
              (event) =>
                event.method === 'Page.frameNavigated' &&
                event.sessionId === sessionId &&
                !event.params.frame.parentId &&
                (event.params.frame.url === url ||
                  (variant === 'navigation' && event.params.frame.unreachableUrl === url)),
              15000
            );
            await Promise.all([committed, raw.send(method, params, sessionId)]);
          } else {
            const parent = await raw.send('Page.getFrameTree', {}, sessionId);
            const from = raw.events.length;
            const inserted = await raw.send(
              'Runtime.evaluate',
              {
                expression: `new Promise(resolve=>{const frame=document.createElement('iframe');frame.onload=()=>resolve(true);frame.src=${JSON.stringify(`${sites.seven}/doc`)};document.body.append(frame);})`,
                returnByValue: true,
                awaitPromise: true,
              },
              sessionId
            );
            assert.equal(inserted.exceptionDetails, undefined);
            assert.equal(inserted.result.value, true);
            const childFrameId = raw.events
              .slice(from)
              .find(
                (event) =>
                  event.method === 'Page.frameAttached' &&
                  event.sessionId === sessionId &&
                  event.params.parentFrameId === parent.frameTree.frame.id
              )?.params.frameId;
            assert.ok(childFrameId, 'the child is attached to the verified parent frame');
            const targets = await raw.send('Target.getTargets', {});
            const oopif = targets.targetInfos.find(
              (info) => info.type === 'iframe' && info.targetId === childFrameId
            );
            if (oopif) {
              const { sessionId: child } = await raw.send('Target.attachToTarget', {
                targetId: oopif.targetId,
                flatten: true,
              });
              assert.deepEqual(await read(raw, child), untouched);
            } else {
              await raw.send('Runtime.enable', {}, sessionId);
              const childContext = raw.events.findLast(
                (event) =>
                  event.method === 'Runtime.executionContextCreated' &&
                  event.sessionId === sessionId &&
                  event.params.context.auxData?.isDefault &&
                  event.params.context.auxData.frameId === childFrameId
              )?.params.context;
              assert.ok(childContext);
              assert.deepEqual(await read(raw, sessionId, childContext.id), untouched);
            }
          }
          assert.deepEqual(await read(raw, sessionId), untouched);
          assert.ok(fixture.log().every((entry) => !entry.headers['x-persistent-probe']));
        } finally {
          await client.close();
          await raw.close();
          await browser.close();
        }
      });
    }
  } finally {
    await fixture.close();
  }
});
