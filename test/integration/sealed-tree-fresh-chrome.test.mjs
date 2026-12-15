import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createServer } from 'node:http';
import path from 'node:path';
import { before } from 'node:test';
import { fileURLToPath } from 'node:url';
import { launchBrowser } from './browser.mjs';
import { chromeSkipReason, chromeTest as test } from './chrome-policy.mjs';
import { guarded, observer } from './guard-client.mjs';
import { kernelRunner, nativeRunner } from './runners.mjs';
import './watchdog.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const nativeDir = path.join(root, 'target/debug');
const wasmDir = path.join(root, 'target/wasm32-wasip1/debug');
const exe = (name) => path.join(nativeDir, process.platform === 'win32' ? `${name}.exe` : name);
const ERROR_PAGE = 'chrome-error://chromewebdata/';
const MARKS = /SEALEDPATH|SEALEDTOKEN|SEALEDQUERY|SEALEDFRAGMENT/;
const failures = [
  [
    'http://seven.sliccy.ai/os/SEALEDPATH?token=SEALEDTOKEN&q=SEALEDQUERY#SEALEDFRAGMENT',
    'http://seven.sliccy.ai',
  ],
  [
    'http://vault.sliccy.ai/SEALEDPATH/?SEALEDQUERY=SEALEDTOKEN#SEALEDFRAGMENT',
    'http://vault.sliccy.ai',
  ],
];

before(() => {
  if (chromeSkipReason()) return;
  for (const target of [[], ['--target', 'wasm32-wasip1']])
    execFileSync(
      'cargo',
      ['build', '-p', 'slicc-cdp-client', '--example', 'guard_bridge', ...target],
      { stdio: 'inherit' }
    );
});

function site() {
  const server = createServer((req, res) => {
    const url = new URL(req.url ?? '/', 'http://127.0.0.1');
    const failed = url.searchParams.get('to');
    res.writeHead(200, { 'content-type': 'text/html' });
    res.end(
      failed
        ? `<!doctype html><title>leave</title><script>setTimeout(() => { location.href = ${JSON.stringify(failed)}; }, 1500);</script>`
        : '<!doctype html><title>ordinary</title><p>ordinary</p>'
    );
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () =>
      resolve({
        origin: `http://127.0.0.1:${server.address().port}`,
        close: () =>
          new Promise((done) => {
            server.closeAllConnections();
            server.close(() => done());
          }),
      })
    );
  });
}

async function settle(value) {
  try {
    await value;
  } catch {
    return undefined;
  }
}

async function failedRoot(raw, targetId, failed) {
  const deadline = Date.now() + 20000;
  for (;;) {
    const { sessionId } = await raw.send('Target.attachToTarget', { targetId, flatten: true });
    let frame;
    try {
      ({ frame } = (await raw.send('Page.getFrameTree', {}, sessionId)).frameTree);
    } finally {
      await raw.send('Target.detachFromTarget', { sessionId });
    }
    if (
      frame.url === ERROR_PAGE &&
      (frame.unreachableUrl === failed || frame.unreachableUrl === failed.split('#')[0])
    ) {
      assert.ok(typeof frame.id === 'string' && frame.id !== '', 'the failed root has a frame id');
      assert.ok(
        typeof frame.loaderId === 'string' && frame.loaderId !== '',
        'the failed root has a loader id'
      );
      return frame;
    }
    assert.ok(Date.now() < deadline, `the tab never reached the failed navigation: ${frame.url}`);
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
}

function assertTreeShape(frameTree, method, label) {
  const allowed =
    method === 'Page.getResourceTree'
      ? ['frame', 'resources', 'childFrames']
      : ['frame', 'childFrames'];
  assert.deepEqual(
    Object.keys(frameTree).filter((key) => !allowed.includes(key)),
    [],
    label
  );
  assert.ok(
    frameTree.childFrames === undefined ||
      (Array.isArray(frameTree.childFrames) && frameTree.childFrames.length === 0),
    label
  );
  if (method === 'Page.getResourceTree') assert.deepEqual(frameTree.resources, [], label);
  else assert.equal('resources' in frameTree, false, label);
}

function assertTree(result, method, label, frame, origin) {
  assert.deepEqual(Object.keys(result), ['frameTree'], label);
  const { frameTree } = result;
  assert.ok(typeof frameTree.frame.id === 'string' && frameTree.frame.id !== '', label);
  assert.ok(typeof frameTree.frame.loaderId === 'string' && frameTree.frame.loaderId !== '', label);
  assert.deepEqual(
    frameTree.frame,
    {
      id: frame.id,
      loaderId: frame.loaderId,
      url: ERROR_PAGE,
      securityOrigin: '://',
      unreachableUrl: origin,
    },
    label
  );
  assertTreeShape(frameTree, method, label);
  assert.doesNotMatch(JSON.stringify(result), MARKS, label);
}

test('Chrome: fresh readers list frames and read both trees of a tab left on a failed protected navigation', {
  timeout: 300000,
}, async () => {
  const server = await site();
  let browser;
  let raw;
  let kernel;
  try {
    browser = await launchBrowser([
      '--host-resolver-rules=MAP seven.sliccy.ai ~NOTFOUND, MAP vault.sliccy.ai ~NOTFOUND',
      '--disable-features=HttpsUpgrades,HttpsFirstBalancedModeAutoEnable',
    ]);
    raw = await observer(browser.wsUrl);
    const native = nativeRunner(exe('playwright-cli'), exe('curlwright'), browser.wsUrl);
    kernel = await kernelRunner(
      path.join(wasmDir, 'playwright-cli.wasm'),
      path.join(wasmDir, 'curlwright.wasm'),
      browser.wsUrl
    );
    for (const [failed, origin] of failures) {
      const first = await native.fresh();
      const leave = `${server.origin}/leave?to=${encodeURIComponent(failed)}`;
      const opened = await native.playwright(['open', leave], first);
      assert.equal(opened.code, 0, opened.stderr);
      const targetId = opened.stdout.match(/\[targetId: ([^\]]+)\]/)?.[1];
      assert.ok(targetId, opened.stdout);
      const frame = await failedRoot(raw, targetId, failed);
      for (const [name, runner] of [
        ['native', native],
        ['kernel', kernel],
      ]) {
        const frames = await runner.playwright(['frames', '--tab', targetId], await runner.fresh());
        assert.equal(frames.code, 0, `${name}: ${frames.stderr}`);
        assert.equal(
          frames.stdout,
          `Frame IDs (use with --frame, never --tab):\n  [main] frameId=${frame.id} - ${origin}\n`,
          name
        );
        assert.doesNotMatch(frames.stdout + frames.stderr, MARKS, name);
        const content = await runner.playwright(
          ['eval', 'document.documentElement.outerHTML', '--tab', targetId],
          await runner.fresh()
        );
        assert.notEqual(content.code, 0, name);
        assert.match(content.stderr, /slicc: refused:/, name);
        assert.doesNotMatch(content.stdout + content.stderr, MARKS, name);
      }
      for (const transport of ['native', 'wasi'])
        for (const method of ['Page.getFrameTree', 'Page.getResourceTree']) {
          const client = await guarded(browser.wsUrl, 'http://localhost:1', {
            variant: 'prompt',
            detachDelay: 0,
            transport,
          });
          try {
            const { sessionId } = await client.send('Target.attachToTarget', {
              targetId,
              flatten: true,
            });
            assertTree(
              await client.send(method, {}, sessionId),
              method,
              `${transport} ${method}`,
              frame,
              origin
            );
            await assert.rejects(
              client.send(method, { depth: 1 }, sessionId),
              (error) => /slicc: refused:/.test(error.message) && !MARKS.test(error.message)
            );
            assert.doesNotMatch(JSON.stringify(client.events), MARKS, `${transport} ${method}`);
          } finally {
            await client.close();
          }
        }
      const after = await failedRoot(raw, targetId, failed);
      assert.deepEqual(
        [after.id, after.loaderId, after.unreachableUrl],
        [frame.id, frame.loaderId, frame.unreachableUrl],
        'the readers left the tab on the same failed document'
      );
      await raw.send('Target.closeTarget', { targetId });
    }
  } finally {
    await settle(raw?.close());
    await settle(kernel?.close());
    await settle(browser?.close());
    await settle(server.close());
  }
});
