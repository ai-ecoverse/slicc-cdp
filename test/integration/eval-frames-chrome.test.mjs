import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { launchBrowser, rawSocket } from './browser.mjs';
import { cdpProxy } from './cdp-proxy.mjs';
import { chromeTest as test } from './chrome-policy.mjs';
import { evalFrameWire } from './eval-frame-wire.mjs';
import { evalCommand as command, evalHolder as holder } from './eval-support.mjs';
import './watchdog.mjs';

for (const world of ['main', 'isolated']) {
  test(`eval frames Chrome ${world}: requested OOPIF, nested, calls, navigation and protected ancestors`, {
    timeout: 180000,
  }, async () => {
    const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-frames-chrome-'));
    const server = createServer((req, res) => {
      const port = server.address().port;
      res.setHeader('Content-Type', 'text/html');
      res.setHeader('Permissions-Policy', 'tools=*');
      const body =
        req.url === '/top'
          ? `<iframe id="same" src="/same" allow="tools *"></iframe><iframe id="foreign" src="http://foreign.test:${port}/cross" allow="tools *"></iframe><iframe src="http://miss.test:${port}/miss"></iframe>`
          : req.url === '/same'
            ? '<iframe src="/nested" allow="tools *"></iframe>'
            : req.url === '/protected'
              ? `<iframe src="http://foreign.test:${port}/descendant" allow="tools *"></iframe>`
              : '';
      res.end(
        `<!doctype html><html><head><script>globalThis.headRan = true;</script></head><body>${body}</body></html>`
      );
    });
    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
    const origin = `http://127.0.0.1:${server.address().port}`;
    const foreign = `http://foreign.test:${server.address().port}`;
    let browser;
    let raw;
    let held;
    let wire;
    try {
      browser = await launchBrowser([
        '--site-per-process',
        '--host-resolver-rules=MAP *.test 127.0.0.1, MAP vault.sliccy.ai 127.0.0.1',
        '--no-proxy-server',
      ]);
      raw = await rawSocket(browser.wsUrl);
      const { targetId: tab } = await raw.send('Target.createTarget', {
        url: 'about:blank',
        background: true,
      });
      const { sessionId } = await raw.send('Target.attachToTarget', {
        targetId: tab,
        flatten: true,
      });
      await raw.send('Page.enable', {}, sessionId);
      const loaded = raw.event('Page.loadEventFired', sessionId);
      await raw.send('Page.navigate', { url: `${origin}/top` }, sessionId);
      await loaded.seen;
      await writeFile(
        path.join(home, 'shim.js'),
        'globalThis.frameCall = () => { send({called: true}); return location.href; }; send({href: location.href, headRan: !!globalThis.headRan});'
      );
      await writeFile(path.join(home, 'call.js'), '() => globalThis.frameCall()');
      wire = await evalFrameWire(browser.wsUrl);
      held = holder(
        wire.url,
        [
          'eval-attach',
          'shim.js',
          '--tab',
          tab,
          '--world',
          world,
          ...(world === 'isolated' ? ['--early'] : []),
          '--frames',
          'same-origin',
          '--frames',
          foreign,
        ],
        home
      );
      const ready = await held.event('ready');
      for (const suffix of ['/same', '/nested', '/cross']) {
        const installed = await held.event('document-ready', (event) => event.url.endsWith(suffix));
        assert.equal(installed.early, false);
        assert.equal(installed.origin, suffix === '/cross' ? foreign : origin);
        assert.equal(installed.ancestors[0].origin, origin);
        assert.equal(installed.ancestors.length, suffix === '/nested' ? 2 : 1);
        assert.equal(installed.allow, 'tools *', `${suffix}: ${held.output().stderr}`);
        assert.equal(installed.srcOrigin, suffix === '/cross' ? foreign : origin);
        const message = await held.event('message', (event) => event.frameId === installed.frameId);
        assert.equal(message.payload.href, installed.url);
        assert.equal(message.payload.headRan, world === 'main');
        const called = await command(
          browser.wsUrl,
          [
            'eval-file',
            'call.js',
            '--tab',
            tab,
            '--frame',
            installed.frameId,
            '--attachment',
            ready.attachmentId,
            '--loader',
            installed.loaderId,
          ],
          home
        );
        assert.equal(called.code, 0, `${suffix}: ${called.stderr}`);
        assert.ok(called.stdout.includes(installed.url), called.stdout);
        await held.event(
          'message',
          (event) => event.frameId === installed.frameId && event.payload.called === true
        );
      }
      const first = await held.event('document-ready', (event) => event.url.endsWith('/cross'));
      const frameFlags = [
        '--tab',
        tab,
        '--frame',
        first.frameId,
        '--attachment',
        ready.attachmentId,
        '--loader',
        first.loaderId,
      ];
      for (const [source, expected] of [
        ['function helper() { return 7; }; helper()', '7'],
        ['function () { return 8; }', '8'],
        ['async function () { return 9; }', '9'],
      ]) {
        const result = await command(browser.wsUrl, ['eval', source, ...frameFlags], home);
        assert.equal(result.code, 0, result.stderr);
        assert.equal(result.stdout.trim(), expected, source);
      }
      await writeFile(
        path.join(home, 'declaration.js'),
        'function helper() { return 10; }; helper()'
      );
      const declaration = await command(
        browser.wsUrl,
        ['eval-file', 'declaration.js', ...frameFlags],
        home
      );
      assert.equal(declaration.code, 0, declaration.stderr);
      assert.equal(declaration.stdout.trim(), '10');
      assert.ok(
        (await raw.send('Target.getTargets')).targetInfos.some(
          (info) => info.type === 'iframe' && info.targetId === first.frameId
        )
      );
      await held.event('refused', (event) => event.reason === 'origin-not-requested');
      await raw.send(
        'Runtime.evaluate',
        {
          expression: `document.querySelector('#foreign').src = ${JSON.stringify(`${foreign}/next`)}`,
        },
        sessionId
      );
      const next = await held.event('document-ready', (event) => event.url === `${foreign}/next`);
      assert.notEqual(next.loaderId, first.loaderId);
      assert.equal(next.early, false);
      assert.equal(next.permissionsPolicy, 'tools=*');
      const stale = await command(
        browser.wsUrl,
        [
          'eval',
          '() => globalThis.frameCall()',
          '--tab',
          tab,
          '--frame',
          first.frameId,
          '--attachment',
          ready.attachmentId,
          '--loader',
          first.loaderId,
        ],
        home
      );
      assert.equal(stale.code, 1);
      await raw.send(
        'Runtime.evaluate',
        {
          expression: `document.querySelector('#foreign').src = ${JSON.stringify(`http://vault.sliccy.ai:${server.address().port}/protected`)}`,
        },
        sessionId
      );
      await held.event('refused', (event) => ['guard', 'relay'].includes(event.reason));
      assert.ok(
        !held
          .events()
          .some(
            (event) => event.event === 'document-ready' && /protected|descendant/.test(event.url)
          )
      );
      const recovered = raw.event('Page.loadEventFired', sessionId);
      await raw.send('Page.navigate', { url: `${origin}/recovered` }, sessionId);
      await recovered.seen;
      await held.event('document-ready', (event) => event.url === `${origin}/recovered`);
      assert.equal(held.events().filter((event) => event.event === 'ready').length, 1);
      held.child.stdin.end();
      assert.equal((await held.ended).code, 0);
    } catch (error) {
      throw wire ? wire.failure(error) : error;
    } finally {
      held?.child.kill('SIGKILL');
      await wire?.close();
      raw?.close();
      await browser?.close();
      await new Promise((resolve) => server.close(resolve));
      await rm(home, { recursive: true, force: true });
    }
  });
}

const rootContent = /^(Runtime\.|DOM\.|Page\.createIsolatedWorld|Page\.getPermissionsPolicyState)/;

async function framebusterChrome(child, frames, run, { local = false } = {}) {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-eval-framebuster-chrome-'));
  const server = createServer((req, res) => {
    const port = server.address().port;
    const route = new URL(req.url ?? '/', 'http://127.0.0.1').pathname;
    res.setHeader('Content-Type', 'text/html');
    res.end(
      route === '/7/'
        ? `<!doctype html><title>slicc-root-secret</title><p>slicc-root-secret</p><iframe id="buster" src="${child(port)}"></iframe>`
        : `<!doctype html><title>${route}</title><p>${route}</p>`
    );
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const port = server.address().port;
  const rootUrl = `http://www.sliccy.ai:${port}/7/`;
  const sessions = new Map();
  const attaches = new Map();
  const rootCalls = [];
  let rootId;
  let browser;
  let raw;
  let wire;
  let held;
  try {
    browser = await launchBrowser([
      '--site-per-process',
      '--host-resolver-rules=MAP *.test 127.0.0.1, MAP *.sliccy.ai 127.0.0.1',
      '--disable-features=HttpsUpgrades,HttpsFirstBalancedModeAutoEnable',
      '--no-proxy-server',
    ]);
    raw = await rawSocket(browser.wsUrl);
    rootId = await raw.open(rootUrl);
    const expected = new URL(child(port));
    const placed = async () => {
      const { sessionId } = await raw.send('Target.attachToTarget', {
        targetId: rootId,
        flatten: true,
      });
      try {
        const { frameTree } = await raw.send('Page.getFrameTree', {}, sessionId);
        const frame = (frameTree.childFrames ?? [])
          .map((node) => node.frame)
          .find((item) => String(item.url).startsWith(`${expected.protocol}//${expected.host}`));
        return frame && { targetId: frame.id, local: true };
      } finally {
        await raw.send('Target.detachFromTarget', { sessionId });
      }
    };
    const listed = async () =>
      local
        ? await placed()
        : (await raw.send('Target.getTargets')).targetInfos.find(
            (info) =>
              info.type === 'iframe' &&
              info.parentFrameId === rootId &&
              String(info.url).startsWith(`${expected.protocol}//${expected.host}`)
          );
    const deadline = Date.now() + 20000;
    let childInfo;
    while (!(childInfo = await listed())) {
      if (Date.now() > deadline) throw new Error('framebuster child never placed');
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    wire = await cdpProxy(browser.wsUrl, {
      transform: null,
      observe(direction, message, connection) {
        if (direction === 'client' && message.method === 'Target.attachToTarget')
          attaches.set(`${connection}:${message.id}`, message.params?.targetId);
        if (direction === 'browser' && message.result?.sessionId) {
          const target = attaches.get(`${connection}:${message.id}`);
          if (target) sessions.set(message.result.sessionId, target);
        }
        if (direction === 'browser' && message.method === 'Target.attachedToTarget')
          sessions.set(message.params.sessionId, message.params.targetInfo?.targetId);
        if (
          direction === 'client' &&
          message.sessionId &&
          sessions.get(message.sessionId) === rootId &&
          rootContent.test(message.method ?? '')
        )
          rootCalls.push(message.method);
      },
    });
    await writeFile(
      path.join(home, 'shim.js'),
      'globalThis.marker = location.href; send({href: location.href});'
    );
    held = holder(
      wire.url,
      [
        'eval-attach',
        'shim.js',
        '--tab',
        rootId,
        ...frames(port).flatMap((value) => ['--frames', value]),
      ],
      home
    );
    const ready = await held.event('ready');
    const call = (loaderId) =>
      command(
        wire.url,
        [
          'eval',
          'globalThis.marker',
          '--tab',
          rootId,
          '--frame',
          childInfo.targetId,
          '--attachment',
          ready.attachmentId,
          '--loader',
          loaderId,
        ],
        home
      );
    await run({ held, ready, raw, port, rootId, child: childInfo, call });
    held.child.stdin.end();
    assert.equal((await held.ended).code, 0);
    const rootEvents = held.events().filter((event) => event.frameId === rootId);
    assert.deepEqual(rootEvents, [
      {
        event: 'refused',
        attachmentId: ready.attachmentId,
        tab: rootId,
        frameId: rootId,
        reason: 'guard',
      },
    ]);
    assert.doesNotMatch(held.output().stdout, /sliccy|slicc-root-secret|\/7\//);
    for (const event of held.events().filter((item) => item.ancestors))
      assert.deepEqual(event.ancestors, [
        {
          frameId: rootId,
          loaderId: null,
          origin: null,
          permissionsPolicy: null,
          toolsAllowed: null,
          allow: null,
          srcOrigin: null,
        },
      ]);
    assert.deepEqual(rootCalls, []);
  } finally {
    held?.child.kill('SIGKILL');
    await wire?.close();
    raw?.close();
    await browser?.close();
    await new Promise((resolve) => server.close(resolve));
    await rm(home, { recursive: true, force: true });
  }
}

const settleChrome = () => new Promise((resolve) => setTimeout(resolve, 3000));

test('eval frames Chrome: an explicit origin child of a protected root installs under a withheld root', {
  timeout: 180000,
}, async () => {
  await framebusterChrome(
    (port) => `http://framebuster.test:${port}/frame`,
    (port) => [`http://framebuster.test:${port}`],
    async ({ held, port, rootId, child, call }) => {
      const installed = await held.event(
        'document-ready',
        (event) => event.frameId === child.targetId
      );
      assert.equal(installed.parentFrameId, rootId);
      assert.equal(installed.origin, `http://framebuster.test:${port}`);
      const message = await held.event('message', (event) => event.frameId === child.targetId);
      assert.equal(message.payload.href, `http://framebuster.test:${port}/frame`);
      const called = await call(installed.loaderId);
      assert.equal(called.code, 0, called.stderr);
      assert.equal(called.stdout.trim(), `http://framebuster.test:${port}/frame`);
    }
  );
});

test('eval frames Chrome: the protected root stays refused once and withheld, and same-origin installs nothing', {
  timeout: 180000,
}, async () => {
  await framebusterChrome(
    (port) => `http://framebuster.test:${port}/frame`,
    () => ['same-origin'],
    async ({ held }) => {
      await settleChrome();
      assert.ok(
        !held.events().some((event) => ['document-ready', 'message'].includes(event.event))
      );
    }
  );
});

test('eval frames Chrome: an unlisted child of a protected root gets nothing', {
  timeout: 180000,
}, async () => {
  await framebusterChrome(
    (port) => `http://other.test:${port}/frame`,
    (port) => [`http://framebuster.test:${port}`],
    async ({ held, child }) => {
      await held.event(
        'refused',
        (event) => event.frameId === child.targetId && event.reason === 'origin-not-requested'
      );
      await settleChrome();
      assert.ok(
        !held.events().some((event) => ['document-ready', 'message'].includes(event.event))
      );
    }
  );
});

test('eval frames Chrome: a protected-origin child of a protected root gets nothing', {
  timeout: 180000,
}, async () => {
  await framebusterChrome(
    (port) => `http://vault.sliccy.ai:${port}/frame`,
    (port) => [`http://vault.sliccy.ai:${port}`],
    async ({ held, raw, child }) => {
      assert.ok(
        !(await raw.send('Target.getTargets')).targetInfos.some(
          (info) => info.targetId === child.targetId
        )
      );
      await settleChrome();
      assert.ok(
        !held.events().some((event) => ['document-ready', 'message'].includes(event.event))
      );
      for (const event of held.events().filter((item) => item.frameId === child.targetId)) {
        assert.equal(event.reason, 'guard');
        assert.equal(event.origin, null);
      }
    },
    { local: true }
  );
});

test('eval frames Chrome: a framebuster child navigating to an unlisted origin drops its install', {
  timeout: 180000,
}, async () => {
  await framebusterChrome(
    (port) => `http://framebuster.test:${port}/frame`,
    (port) => [`http://framebuster.test:${port}`],
    async ({ held, raw, port, child, call }) => {
      const installed = await held.event(
        'document-ready',
        (event) => event.frameId === child.targetId
      );
      assert.equal((await call(installed.loaderId)).code, 0);
      const { sessionId } = await raw.send('Target.attachToTarget', {
        targetId: child.targetId,
        flatten: true,
      });
      await raw.send('Page.navigate', { url: `http://other.test:${port}/away` }, sessionId);
      const deadline = Date.now() + 20000;
      let stale;
      do {
        await new Promise((resolve) => setTimeout(resolve, 250));
        stale = await call(installed.loaderId);
      } while (stale.code === 0 && Date.now() < deadline);
      assert.equal(stale.code, 1, stale.stdout);
      await settleChrome();
      assert.equal(
        held.events().filter((event) => event.event === 'document-ready').length,
        1,
        held.output().stdout
      );
      assert.ok(!held.events().some((event) => String(event.url ?? '').includes('/away')));
    }
  );
});
