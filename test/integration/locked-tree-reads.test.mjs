import assert from 'node:assert/strict';
import test from 'node:test';
import { fakeCdp } from './fake-cdp.mjs';
import { guarded } from './guard-client.mjs';
import './watchdog.mjs';

const TOKEN = 'VAULTTOKEN';
const VAULT = `https://vault.sliccy.ai/private/${TOKEN}?k=${TOKEN}`;
const UNSCHEMED = `//vault.sliccy.ai/private/${TOKEN}?k=${TOKEN}`;
const BACKSLASHED = `\\\\vault.sliccy.ai\\private\\${TOKEN}?k=${TOKEN}`;
const node = (frame, resources, childFrames) => ({
  frame: { mimeType: 'text/html', ...frame },
  resources,
  ...(childFrames ? { childFrames } : {}),
});
const script = (url) => ({ url, type: 'Script', mimeType: 'text/javascript' });

function mixedPage() {
  const root = {
    id: 'TAB',
    loaderId: 'L0',
    url: `https://example.test/page?next=${VAULT}`,
    securityOrigin: 'https://example.test',
    name: `root ${VAULT}`,
  };
  return node(
    root,
    [script('https://example.test/app.js'), script(VAULT)],
    [
      node(
        {
          id: 'PLAIN',
          parentId: 'TAB',
          loaderId: 'L1',
          url: 'https://example.test/embed',
          securityOrigin: 'https://example.test',
          name: 'plain-frame',
        },
        []
      ),
      node(
        {
          id: 'VAULT',
          parentId: 'TAB',
          loaderId: 'L2',
          url: VAULT,
          securityOrigin: 'https://vault.sliccy.ai',
          name: `vault-${TOKEN}`,
        },
        [script(VAULT)],
        [
          node(
            {
              id: 'INNER',
              parentId: 'VAULT',
              loaderId: 'L3',
              url: 'https://example.test/inner',
              securityOrigin: 'https://example.test',
              name: `inner ${VAULT}`,
            },
            []
          ),
        ]
      ),
    ]
  );
}

const rootOnly = (url, securityOrigin, name = '') =>
  node({ id: 'TAB', loaderId: 'L0', url, securityOrigin, name }, []);

async function page(t, initial) {
  let tree = initial;
  const senders = new Map();
  const resources = (value) => ({
    frame: value.frame,
    resources: value.resources,
    ...(value.childFrames ? { childFrames: value.childFrames.map(resources) } : {}),
  });
  const frames = (value) => ({
    frame: value.frame,
    ...(value.childFrames ? { childFrames: value.childFrames.map(frames) } : {}),
  });
  const fake = await fakeCdp({
    tabSessions: true,
    intercept({ id, method, sessionId }, send) {
      if (sessionId) senders.set(sessionId, send);
      const answer = (result) => {
        send({ id, result, ...(sessionId ? { sessionId } : {}) });
        return true;
      };
      if (method === 'Page.getFrameTree') return answer({ frameTree: frames(tree) });
      if (method === 'Page.getResourceTree') return answer({ frameTree: resources(tree) });
      return false;
    },
  });
  fake.targets.push({ targetId: 'TAB', url: tree.frame.url, frame: tree.frame });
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
  const navigate = async (next) => {
    tree = next;
    Object.assign(
      fake.targets.find((target) => target.targetId === 'TAB'),
      {
        url: next.frame.url,
        frame: next.frame,
      }
    );
    for (const [session, send] of senders)
      send({
        method: 'Page.frameNavigated',
        sessionId: session,
        params: { frame: next.frame, type: 'Navigation' },
      });
    await client.send('Runtime.evaluate', { expression: '1' }, sessionId).catch(() => {});
  };
  return { client, sessionId, navigate };
}

const ORDINARY = rootOnly('https://example.test/start', 'https://example.test');

test('a page holding a protected frame shows its own frame, names and resources, and only the protected frame’s origin', async (t) => {
  const { client, sessionId } = await page(t, mixedPage());
  const { frameTree } = await client.send('Page.getFrameTree', {}, sessionId);
  assert.deepEqual(frameTree.frame, {
    id: 'TAB',
    loaderId: 'L0',
    url: 'https://example.test/page?next=https://vault.sliccy.ai',
    securityOrigin: 'https://example.test',
    mimeType: 'text/html',
    name: 'root https://vault.sliccy.ai',
  });
  const [plain, vault] = frameTree.childFrames;
  assert.equal(plain.frame.name, 'plain-frame');
  assert.equal(plain.frame.url, 'https://example.test/embed');
  assert.deepEqual(vault.frame, {
    id: 'VAULT',
    parentId: 'TAB',
    loaderId: 'L2',
    url: 'https://vault.sliccy.ai',
    securityOrigin: 'https://vault.sliccy.ai',
  });
  assert.equal(vault.childFrames[0].frame.url, 'https://example.test/inner');
  assert.equal(vault.childFrames[0].frame.name, 'inner https://vault.sliccy.ai');
  const { frameTree: withResources } = await client.send('Page.getResourceTree', {}, sessionId);
  assert.deepEqual(withResources.resources, [script('https://example.test/app.js')]);
  assert.deepEqual(withResources.childFrames[1].resources, []);
  assert.ok(!JSON.stringify([frameTree, withResources]).includes(TOKEN));
});

test('a data: page and an ordinary page with an opaque origin show their own URL, with protected URLs in it cut', async (t) => {
  for (const [url, shown] of [
    [
      `data:text/html,<a href="${VAULT}">vault</a>`,
      'data:text/html,<a href="https://vault.sliccy.ai">vault</a>',
    ],
    [
      `https://example.test/sandboxed?next=${VAULT}`,
      'https://example.test/sandboxed?next=https://vault.sliccy.ai',
    ],
  ]) {
    const { client, sessionId, navigate } = await page(t, ORDINARY);
    await navigate(rootOnly(url, 'null'));
    for (const method of ['Page.getFrameTree', 'Page.getResourceTree']) {
      const { frameTree } = await client.send(method, {}, sessionId);
      assert.equal(frameTree.frame.url, shown, `${method} ${url}`);
      assert.equal(frameTree.frame.securityOrigin, 'null', `${method} ${url}`);
      assert.ok(!JSON.stringify(frameTree).includes(TOKEN), `${method} ${url}`);
    }
  }
});

test('protected URLs written without a scheme are cut in a shown page’s URL, name and frames', async (t) => {
  for (const [url, shown] of [
    [
      `data:text/html,<a href="${UNSCHEMED}">vault</a>`,
      'data:text/html,<a href="//vault.sliccy.ai">vault</a>',
    ],
    [
      `https://example.test/sandboxed?next=${UNSCHEMED}`,
      'https://example.test/sandboxed?next=//vault.sliccy.ai',
    ],
  ]) {
    const { client, sessionId, navigate } = await page(t, ORDINARY);
    await navigate(rootOnly(url, 'null', `see ${UNSCHEMED} and ${BACKSLASHED} now`));
    for (const method of ['Page.getFrameTree', 'Page.getResourceTree']) {
      const { frameTree } = await client.send(method, {}, sessionId);
      assert.equal(frameTree.frame.url, shown, `${method} ${url}`);
      assert.equal(
        frameTree.frame.name,
        'see //vault.sliccy.ai and //vault.sliccy.ai now',
        `${method} ${url}`
      );
      assert.ok(!JSON.stringify(frameTree).includes(TOKEN), `${method} ${url}`);
    }
  }
  const mixed = mixedPage();
  mixed.frame.url = `https://example.test/page?next=${UNSCHEMED}`;
  mixed.childFrames[0].frame.name = `plain ${UNSCHEMED}`;
  mixed.childFrames[1].childFrames[0].frame.name = `inner ${BACKSLASHED}`;
  mixed.resources.push(script(`https://example.test/app.js?from=${UNSCHEMED}`));
  const { client, sessionId } = await page(t, mixed);
  const { frameTree } = await client.send('Page.getResourceTree', {}, sessionId);
  assert.equal(frameTree.frame.url, 'https://example.test/page?next=//vault.sliccy.ai');
  assert.equal(frameTree.childFrames[0].frame.name, 'plain //vault.sliccy.ai');
  assert.equal(frameTree.childFrames[1].childFrames[0].frame.name, 'inner //vault.sliccy.ai');
  assert.deepEqual(frameTree.resources, [
    script('https://example.test/app.js'),
    script('https://example.test/app.js?from=//vault.sliccy.ai'),
  ]);
  assert.ok(!JSON.stringify(frameTree).includes(TOKEN));
});

test('a sandboxed page on a protected site stays refused', async (t) => {
  for (const origin of ['null', '']) {
    const { client, sessionId, navigate } = await page(t, ORDINARY);
    await navigate(rootOnly(VAULT, origin));
    for (const method of ['Page.getFrameTree', 'Page.getResourceTree']) {
      const read = client.send(method, {}, sessionId).then(
        (reply) => JSON.stringify(reply),
        (error) => error.message
      );
      const shown = await read;
      assert.match(shown, /slicc: refused/, `${method} ${origin}`);
      assert.ok(!shown.includes(TOKEN), `${method} ${origin}`);
    }
  }
});
