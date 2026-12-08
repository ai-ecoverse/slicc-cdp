import assert from 'node:assert/strict';
import path from 'node:path';
import { screenFor } from '@ai-ecoverse/slicc-shared-web/harness';
import { launchManagedBrowser, rawSocket } from './browser.mjs';
import { chromeTest as test } from './chrome-policy.mjs';
import { nativeRunner } from './runners.mjs';
import { startServer } from './server.mjs';
import './watchdog.mjs';

const exe = (name) =>
  path.resolve('target/debug', process.platform === 'win32' ? `${name}.exe` : name);

const LOGGER =
  "window.events = []; for (const type of ['mousedown', 'mouseup', 'click']) addEventListener(type, (event) => events.push(type + ':' + event.isTrusted + ':' + (event.target.id || event.target.nodeName)), true)";

async function inTab(raw, targetId, expression) {
  const { sessionId } = await raw.send('Target.attachToTarget', { targetId, flatten: true });
  try {
    const { result } = await raw.send(
      'Runtime.evaluate',
      { expression, returnByValue: true },
      sessionId
    );
    return result.value;
  } finally {
    await raw.send('Target.detachFromTarget', { sessionId }).catch(() => {});
  }
}

async function until(read, expected, label) {
  const deadline = Date.now() + 10000;
  let last;
  while (Date.now() < deadline) {
    last = await read();
    if (last === expected) return;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  assert.fail(`${label}: ${JSON.stringify(last)}`);
}

test('the first playwright-cli click on a fresh background tab of a launched headed Chrome arrives from Chrome', {
  timeout: 180000,
}, async () => {
  const site = await startServer();
  const screen = await screenFor(true, process.env);
  let browser;
  let raw;
  try {
    browser = await launchManagedBrowser({
      executable: process.env.CHROMIUM_EXECUTABLE || undefined,
      headless: false,
      sandbox: false,
      env: screen.env,
    });
    raw = await rawSocket(browser.wsUrl);
    const runner = nativeRunner(exe('playwright-cli'), exe('curlwright'), browser.wsUrl);
    const cwd = await runner.fresh();
    const pw = async (args) => {
      const result = await runner.playwright(args, cwd);
      assert.equal(result.code, 0, `${args.join(' ')}: ${result.stderr}\n${result.stdout}`);
      return result.stdout;
    };
    const tab = (await pw(['open', `${site.origin}/page`])).match(/\[targetId: ([^\]]+)\]/)?.[1];
    assert.ok(tab);
    assert.equal(await inTab(raw, tab, 'document.visibilityState'), 'hidden');
    await inTab(raw, tab, LOGGER);
    const ref = (await pw(['snapshot'])).match(/button "Go"(?: \[[^\]]+\])*? \[ref=(e\d+)\]/)?.[1];
    assert.ok(ref);
    await pw(['click', ref]);
    await until(
      () => inTab(raw, tab, "document.getElementById('out').textContent"),
      'clicked',
      'click'
    );
    assert.deepEqual(await inTab(raw, tab, 'window.events'), [
      'mousedown:true:go',
      'mouseup:true:go',
      'click:true:go',
    ]);
  } finally {
    raw?.close();
    await browser?.close();
    await screen.close();
    await site.close();
  }
});
