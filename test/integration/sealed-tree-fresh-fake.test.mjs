import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { fakeCdp } from './fake-cdp.mjs';
import { guarded } from './guard-client.mjs';
import { HARNESS_PORTS } from './ports.mjs';
import { kernelRunner } from './runners.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const cli = path.join(
  root,
  'target/debug',
  process.platform === 'win32' ? 'playwright-cli.exe' : 'playwright-cli'
);
const wasm = path.join(root, 'target/wasm32-wasip1/debug');
const ERROR_PAGE = 'chrome-error://chromewebdata/';
const MARKS = /FRESHPATH|FRESHTOKEN|FRESHQUERY|FRESHFRAGMENT/;
const failures = [
  [
    'https://seven.sliccy.ai/os/FRESHPATH?token=FRESHTOKEN&q=FRESHQUERY#FRESHFRAGMENT',
    'https://seven.sliccy.ai',
  ],
  [
    'https://user:FRESHTOKEN@vault.sliccy.ai/FRESHPATH/?FRESHQUERY#FRESHFRAGMENT',
    'https://vault.sliccy.ai',
  ],
  ['http://[FRESHPATH?FRESHTOKEN#FRESHFRAGMENT', ''],
];

function run(args, home) {
  return new Promise((resolve, reject) => {
    const env = {
      ...process.env,
      HOME: home,
      USERPROFILE: home,
      APPDATA: home,
      XDG_CONFIG_HOME: home,
      XDG_STATE_HOME: home,
      SLICC_CDP_PORTS: HARNESS_PORTS,
    };
    delete env.SLICC_CDP_URL;
    delete env.PLAYWRIGHT_CLI_SESSION;
    const child = spawn(cli, args, { cwd: home, env, stdio: ['ignore', 'pipe', 'pipe'] });
    const out = [];
    const err = [];
    child.stdout.on('data', (chunk) => out.push(chunk));
    child.stderr.on('data', (chunk) => err.push(chunk));
    const timer = setTimeout(() => {
      child.kill('SIGKILL');
      reject(new Error(`timed out: ${args.join(' ')}`));
    }, 30000);
    child.on('error', (error) => {
      clearTimeout(timer);
      reject(error);
    });
    child.on('close', (code) => {
      clearTimeout(timer);
      resolve({
        code: code ?? 1,
        stdout: Buffer.concat(out).toString('utf8'),
        stderr: Buffer.concat(err).toString('utf8'),
      });
    });
  });
}

function exactTree(method, frame) {
  return method === 'Page.getResourceTree' ? { frame, resources: [] } : { frame, childFrames: [] };
}

function errorFrame(tab, failed) {
  return {
    id: tab.targetId,
    loaderId: 'LERR',
    url: ERROR_PAGE,
    securityOrigin: '://',
    securityOriginDetails: { isLocalhost: false },
    mimeType: 'text/html',
    adFrameStatus: { adFrameType: 'none', explanations: ['FRESHTOKEN'] },
    domainAndRegistry: 'FRESHPATH.sliccy.ai',
    unreachableUrl: failed,
  };
}

for (const [failed, origin] of failures) {
  test(`fresh readers list frames and read both trees of a tab left on a failed navigation to ${origin || 'an unparseable address'}`, {
    timeout: 120_000,
  }, async () => {
    const homes = [];
    const fresh = async () => {
      const home = await mkdtemp(path.join(tmpdir(), 'slicc-cdp-sealed-tree-'));
      homes.push(home);
      return home;
    };
    const answers = {};
    const fake = await fakeCdp({ answers });
    let kernel;
    try {
      const first = await fresh();
      const opened = await run(['--cdp', fake.url, 'open', 'http://ordinary.example/doc'], first);
      assert.equal(opened.code, 0, opened.stderr);
      const [tab] = fake.targets;
      tab.url = failed;
      tab.frame = errorFrame(tab, failed);
      tab.history = {
        currentIndex: 1,
        entries: [
          {
            id: 1,
            url: 'http://ordinary.example/doc',
            userTypedURL: '',
            title: '',
            transitionType: 'typed',
          },
          { id: 2, url: failed, userTypedURL: '', title: '', transitionType: 'link' },
        ],
      };
      answers['Page.getResourceTree'] = {
        frameTree: {
          frame: tab.frame,
          resources: [
            { url: failed, type: 'Document', mimeType: 'text/html' },
            {
              url: 'https://seven.sliccy.ai/FRESHPATH.png?token=FRESHTOKEN',
              type: 'Image',
              mimeType: 'image/png',
            },
          ],
        },
      };
      const expected = {
        id: tab.targetId,
        loaderId: 'LERR',
        url: ERROR_PAGE,
        securityOrigin: '://',
        unreachableUrl: origin,
      };

      const listing = `Frame IDs (use with --frame, never --tab):\n  [main] frameId=${tab.targetId} - ${origin || '(navigating)'}\n`;
      const native = await run(['--cdp', fake.url, 'frames', '--tab', tab.targetId], await fresh());
      assert.equal(native.code, 0, native.stderr);
      assert.equal(native.stdout, listing);
      assert.doesNotMatch(native.stdout + native.stderr, MARKS);
      kernel = await kernelRunner(
        path.join(wasm, 'playwright-cli.wasm'),
        path.join(wasm, 'curlwright.wasm'),
        fake.url
      );
      const wasi = await kernel.playwright(['frames', '--tab', tab.targetId], await kernel.fresh());
      assert.equal(wasi.code, 0, wasi.stderr);
      assert.equal(wasi.stdout, listing);
      assert.doesNotMatch(wasi.stdout + wasi.stderr, MARKS);

      for (const transport of ['native', 'wasi'])
        for (const method of ['Page.getFrameTree', 'Page.getResourceTree']) {
          const client = await guarded(fake.url, 'https://protected.test', {
            variant: 'prompt',
            detachDelay: 0,
            transport,
          });
          try {
            const { sessionId } = await client.send('Target.attachToTarget', {
              targetId: tab.targetId,
              flatten: true,
            });
            const label = `${transport} ${method}`;
            const result = await client.send(method, {}, sessionId);
            const { frameTree } = result;
            assert.deepEqual(Object.keys(result), ['frameTree'], label);
            assert.ok(typeof frameTree.frame.id === 'string' && frameTree.frame.id !== '', label);
            assert.ok(
              typeof frameTree.frame.loaderId === 'string' && frameTree.frame.loaderId !== '',
              label
            );
            assert.deepEqual(frameTree.frame, expected, label);
            assert.deepEqual(frameTree, exactTree(method, expected), label);
            assert.doesNotMatch(JSON.stringify(result), MARKS, label);
            await assert.rejects(
              client.send('Runtime.evaluate', { expression: 'document.body.innerHTML' }, sessionId),
              (error) => /slicc: refused:/.test(error.message) && !MARKS.test(error.message)
            );
            assert.doesNotMatch(JSON.stringify(client.events), MARKS);
          } finally {
            await client.close();
          }
        }
    } finally {
      await kernel?.close();
      await fake.close();
      for (const home of homes) await rm(home, { recursive: true, force: true });
    }
  });
}

async function listed(setup) {
  const homes = [];
  const fresh = async () => {
    const home = await mkdtemp(path.join(tmpdir(), 'slicc-cdp-sealed-tree-'));
    homes.push(home);
    return home;
  };
  const fake = await fakeCdp();
  try {
    const opened = await run(
      ['--cdp', fake.url, 'open', 'http://ordinary.example/doc'],
      await fresh()
    );
    assert.equal(opened.code, 0, opened.stderr);
    const [tab] = fake.targets;
    setup(tab);
    const frames = await run(['--cdp', fake.url, 'frames', '--tab', tab.targetId], await fresh());
    assert.equal(frames.code, 0, frames.stderr);
    assert.doesNotMatch(frames.stdout + frames.stderr, MARKS);
    return frames.stdout;
  } finally {
    await fake.close();
    for (const home of homes) await rm(home, { recursive: true, force: true });
  }
}

test('frames keeps the error page address for an ordinary failed navigation', async () => {
  const failed = 'http://ordinary.invalid/FRESHPATH?FRESHQUERY#FRESHFRAGMENT';
  const stdout = await listed((tab) => {
    tab.url = failed;
    tab.frame = { ...errorFrame(tab, failed), adFrameStatus: undefined, domainAndRegistry: '' };
  });
  assert.equal(
    stdout,
    `Frame IDs (use with --frame, never --tab):\n  [main] frameId=TAB1 - ${ERROR_PAGE}\n`
  );
});

test('frames keeps the error page address for a sealed error child of an ordinary page', async () => {
  const stdout = await listed((tab) => {
    tab.frame = {
      id: tab.targetId,
      loaderId: tab.loaderId,
      url: 'http://ordinary.example/doc',
      securityOrigin: 'http://ordinary.example',
    };
    tab.childFrames = [
      {
        frame: {
          id: 'CHILD',
          parentId: tab.targetId,
          loaderId: 'LC',
          url: ERROR_PAGE,
          securityOrigin: '://',
          unreachableUrl: failures[0][0],
        },
      },
    ];
  });
  assert.equal(
    stdout,
    `Frame IDs (use with --frame, never --tab):\n  [main] frameId=TAB1 - http://ordinary.example/doc\n  [child] frameId=CHILD parentFrameId=TAB1 - ${ERROR_PAGE}\n`
  );
});

test('frames lists an ordinary failed root under a sealed child as main did', async () => {
  const failed = 'http://ordinary.invalid/FRESHPATH?FRESHQUERY#FRESHFRAGMENT';
  const stdout = await listed((tab) => {
    tab.url = failed;
    tab.frame = {
      id: tab.targetId,
      loaderId: 'LERR',
      url: ERROR_PAGE,
      securityOrigin: '://',
      unreachableUrl: failed,
    };
    tab.childFrames = [
      {
        frame: {
          id: 'CHILD',
          parentId: tab.targetId,
          loaderId: 'LC',
          url: ERROR_PAGE,
          securityOrigin: '://',
          unreachableUrl: failures[0][0],
        },
      },
    ];
  });
  assert.equal(
    stdout,
    `Frame IDs (use with --frame, never --tab):\n  [main] frameId=TAB1 - chrome-error://chromewebdata\n  [child] frameId=CHILD parentFrameId=TAB1 - ${ERROR_PAGE}\n`
  );
});

for (const failed of [
  'file:///etc/FRESHPATH?FRESHTOKEN',
  'chrome://settings/passwords?FRESHTOKEN',
  'chrome-extension://abcdefghijklmnopabcdefghijklmnop/FRESHPATH.html?FRESHTOKEN',
]) {
  test(`frames lists a sealed ${new URL(failed).protocol} failure as main did`, async () => {
    const stdout = await listed((tab) => {
      tab.url = failed;
      tab.frame = {
        id: tab.targetId,
        loaderId: 'LERR',
        url: ERROR_PAGE,
        securityOrigin: '://',
        unreachableUrl: failed,
      };
    });
    assert.equal(
      stdout,
      'Frame IDs (use with --frame, never --tab):\n  [main] frameId=TAB1 - about:blank\n'
    );
  });
}
