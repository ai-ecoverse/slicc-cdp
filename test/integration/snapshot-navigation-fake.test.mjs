import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdtemp, readdir, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { promisify } from 'node:util';
import { fakeCdp } from './fake-cdp.mjs';

const cli = path.resolve(
  process.env.CARGO_TARGET_DIR ?? 'target',
  'debug',
  process.platform === 'win32' ? 'playwright-cli.exe' : 'playwright-cli'
);
const run = promisify(execFile);
const url = 'https://example.test/article';
const frame = (id, href) => ({
  id,
  url: href,
  loaderId: 'L1',
  securityOrigin: new URL(href).origin,
});

async function snapshot(
  t,
  { child, twist, onRetry, failRetry = false, inChild = false, args = [] }
) {
  const home = await mkdtemp(path.join(tmpdir(), 'snapshot-navigation-'));
  t.after(() => rm(home, { recursive: true, force: true }));
  const root = frame('PAGE', url);
  const inner = { ...frame('CHILD', 'https://example.test/child'), parentId: 'PAGE' };
  const page = { targetId: 'PAGE', url, frame: root };
  const location = { href: url, title: 'Before' };
  if (child === 'local') page.childFrames = [{ frame: inner }];
  const captures = [];
  let last;
  let injected = 0;
  const fake = await fakeCdp({
    location,
    aria({ prefix }) {
      last = prefix ? 'child' : 'page';
      captures.push(last);
      if (failRetry && injected) return { error: 'Could not capture again' };
      const name = `${last}-${location.title}`;
      const button = { role: 'button', name, ref: `${prefix}e1` };
      const other =
        child && !prefix ? { role: 'iframe', ref: 'e2' } : { role: 'link', ref: `${prefix}e2` };
      return {
        json: [button, other],
        base: url,
        refs: [button, other].map(({ ref }) => ({ ref, selector: `#${ref}` })),
        nodes: [
          { backendNodeId: location.title === 'Before' ? 11 : 21 },
          { backendNodeId: 12, ...(other.role === 'iframe' ? { frameId: 'CHILD' } : {}) },
        ],
      };
    },
    intercept(message, send) {
      if (
        injected &&
        message.method === 'Target.attachToTarget' &&
        message.params.targetId === 'PAGE'
      )
        onRetry?.({ root, inner, location });
      if (
        message.method !== 'DOM.describeNode' ||
        last !== (inChild ? 'child' : 'page') ||
        injected
      )
        return false;
      injected++;
      const peers = [
        ...new Set(
          fake.calls
            .filter((c) => c.target === 'PAGE' && c.method === 'Page.enable')
            .map((c) => c.sessionId)
        ),
      ];
      const event = (method, params, sessions = peers) => {
        for (const sessionId of sessions) send({ sessionId, method, params });
      };
      const fail = () => {
        send({
          id: message.id,
          sessionId: message.sessionId,
          error: { code: -32000, message: 'Node went away' },
        });
        return true;
      };
      return twist({ root, inner, event, peers, message, fail, location });
    },
  });
  t.after(() => fake.close());
  assert.ok(fake.port < 9222 || fake.port > 9229);
  fake.targets.push(page);
  if (child === 'remote')
    fake.targets.push({
      targetId: 'CHILD',
      type: 'iframe',
      parentFrameId: 'PAGE',
      url: inner.url,
      tree: { frame: inner },
    });
  const result = await run(cli, ['--cdp', fake.url, 'snapshot', '--tab=PAGE', ...args], {
    cwd: home,
    env: { ...process.env, HOME: home, USERPROFILE: home, APPDATA: home, XDG_CONFIG_HOME: home },
    timeout: 30000,
  }).catch((error) => error);
  assert.equal(injected, 1, result.stderr);
  const files = await readdir(home, { recursive: true });
  const file = files.find(
    (file) => path.basename(path.dirname(file)) === 'sessions' && file.endsWith('.json')
  );
  const refs = file && JSON.parse(await readFile(path.join(home, file), 'utf8')).snapshots.PAGE;
  const fileBody =
    files.includes('tree.yml') && (await readFile(path.join(home, 'tree.yml'), 'utf8'));
  return { ...result, refs, captures, fileBody };
}

function moved({ root, location }) {
  root.loaderId = 'L2';
  location.title = 'After';
}

const start = (id) => ({ frameId: id, loaderId: 'L2', url, navigationType: 'differentDocument' });

for (const [name, options] of [
  ['a new root loader without an event', { twist: moved }],
  [
    'the root starts navigating',
    {
      twist(ctx) {
        ctx.event('Page.frameStartedNavigating', start('PAGE'));
      },
      onRetry: moved,
    },
  ],
  [
    'a same-process child starts navigating',
    {
      child: 'local',
      inChild: true,
      twist(ctx) {
        ctx.event('Page.frameStartedNavigating', start('CHILD'));
      },
      onRetry(ctx) {
        ctx.inner.loaderId = 'L2';
        ctx.location.title = 'After';
      },
    },
  ],
  [
    'a child describe fails during a root commit',
    {
      child: 'local',
      inChild: true,
      twist(ctx) {
        moved(ctx);
        ctx.event('Page.frameNavigated', { frame: ctx.root });
        return ctx.fail();
      },
    },
  ],
  [
    'the parent reloads during a remote child batch',
    { child: 'remote', inChild: true, twist: moved },
  ],
  [
    'only a peer session reports the root commit',
    {
      twist(ctx) {
        moved(ctx);
        const other = ctx.peers.filter((id) => id !== ctx.message.sessionId);
        assert.ok(other.length);
        ctx.event('Page.frameNavigated', { frame: ctx.root }, other);
        return ctx.fail();
      },
    },
  ],
]) {
  test(`snapshot retakes the whole page when ${name}`, async (t) => {
    const result = await snapshot(t, options);
    assert.equal(result.code ?? 0, 0, result.stderr);
    assert.doesNotMatch(result.stdout, /Before/);
    assert.match(result.stdout, /Page Title: After/);
    assert.match(result.stdout, /button "page-After"/);
    assert.equal(result.refs.e1.backendNodeId, 21);
    if (options.child) {
      assert.match(result.stdout, /button "child-After"/);
      assert.equal(result.refs.f1e1.backendNodeId, 21);
    }
    assert.equal(result.stderr, '');
    const attempts = result.captures.filter((name) => name === 'page').length;
    assert.ok(attempts >= 2 && attempts <= 3, result.captures);
  });
}

test('an unchanged peer frame announcement keeps the existing root describe diagnostic', async (t) => {
  const result = await snapshot(t, {
    twist(ctx) {
      ctx.event(
        'Page.frameNavigated',
        { frame: ctx.root },
        ctx.peers.filter((id) => id !== ctx.message.sessionId)
      );
      return ctx.fail();
    },
  });
  assert.equal(result.code, 1);
  assert.equal(result.stderr, 'DOM.describeNode: CDP error\n');
  assert.deepEqual(result.captures, ['page']);
});

test('an unchanged page still prints its parent when the child describe fails', async (t) => {
  const result = await snapshot(t, { child: 'local', inChild: true, twist: ({ fail }) => fail() });
  assert.equal(result.code ?? 0, 0, result.stderr);
  assert.deepEqual(result.captures, ['page', 'child']);
  assert.deepEqual(Object.keys(result.refs), ['e1', 'e2']);
  assert.match(result.stdout, /button "page-Before"/);
  assert.doesNotMatch(result.stdout, /child-Before/);
  assert.equal(result.stderr, '');
});

test('a failed recapture keeps the completed snapshot and its matching refs', async (t) => {
  const result = await snapshot(t, { twist: moved, failRetry: true });
  assert.equal(result.code ?? 0, 0, result.stderr);
  assert.deepEqual(result.captures, ['page', 'page']);
  assert.match(result.stderr, /snapshot and its refs may be out of date/);
  assert.match(result.stdout, /button "page-Before"/);
  assert.equal(result.refs.e1.backendNodeId, 11);
});

test('a start that never commits keeps the snapshot file and refs and warns after three attempts', async (t) => {
  const result = await snapshot(t, {
    args: ['--filename=tree.yml'],
    twist({ event }) {
      event('Page.frameStartedNavigating', start('PAGE'));
    },
  });
  assert.equal(result.code ?? 0, 0, result.stderr);
  assert.deepEqual(result.captures, ['page', 'page', 'page']);
  assert.match(result.stderr, /snapshot and its refs may be out of date/);
  assert.match(result.stdout, /\[Snapshot\]\(tree\.yml\)/);
  assert.match(result.fileBody, /button "page-Before"/);
  assert.equal(result.refs.e1.backendNodeId, 11);
});
