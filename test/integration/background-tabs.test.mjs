import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { fakeCdp } from './fake-cdp.mjs';
import { HARNESS_PORTS } from './ports.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const cli = path.join(
  root,
  'target/debug',
  process.platform === 'win32' ? 'playwright-cli.exe' : 'playwright-cli'
);

const foregrounding = [
  'Target.activateTarget',
  'Page.bringToFront',
  'Emulation.setFocusEmulationEnabled',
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

async function withFake(body, options) {
  const home = await mkdtemp(path.join(tmpdir(), 'slicc-cdp-background-'));
  const fake = await fakeCdp(options);
  try {
    const pw = async (args) => {
      const result = await run(['--cdp', fake.url, ...args], home);
      assert.equal(result.code, 0, `${args.join(' ')}: ${result.stderr}`);
      return result;
    };
    await body(fake, pw, (args, endpoint = fake.url) => run(['--cdp', endpoint, ...args], home));
  } finally {
    await fake.close();
    await rm(home, { recursive: true, force: true });
  }
}

function sent(calls, from, method) {
  return calls.slice(from).filter((call) => call.method === method);
}

function createsInBackground(calls, from) {
  for (const call of sent(calls, from, 'Target.createTarget')) {
    assert.equal(call.params?.background, true, JSON.stringify(call));
  }
}

test('tab-select keeps the browser foreground tab unless --foreground is given', {
  timeout: 60_000,
}, async () => {
  await withFake(async (fake, pw) => {
    await pw(['open', 'about:blank']);
    await pw(['tab-new', 'about:blank']);
    let from = fake.calls.length;
    const selected = await pw(['tab-select', '1']);
    assert.match(selected.stdout, /Selected tab 1 \[targetId: TAB1\]/);
    assert.deepEqual(sent(fake.calls, from, 'Target.activateTarget'), []);
    const current = await pw(['eval', 'document.title']);
    assert.match(current.stdout, /fake-eval/);
    const evaluated = fake.calls.filter(
      (call) => call.method === 'Runtime.evaluate' && call.params?.expression === 'document.title'
    );
    assert.equal(evaluated.at(-1)?.target, 'TAB1');
    for (const flag of ['--foreground', '--fg']) {
      from = fake.calls.length;
      await pw(['tab-select', '2', flag]);
      const activated = sent(fake.calls, from, 'Target.activateTarget');
      assert.equal(activated.length, 1, flag);
      assert.equal(activated[0].params.targetId, 'TAB2');
    }
    await pw(['tab-close', '--tab', 'TAB2']);
    assert.equal(
      fake.targets.some((t) => t.targetId === 'TAB2'),
      false
    );
  });
});

for (const [args, selected, method] of [
  [['close'], true, 'Target.closeTarget'],
  [['tab-close'], true, 'Target.closeTarget'],
  [['tab-close', '2'], false, 'Target.closeTarget'],
  [['tab-close', '--tab', 'EXISTING'], false, 'Target.closeTarget'],
  [['tab-select', '2', '--foreground'], false, 'Target.activateTarget'],
]) {
  test(`${args.join(' ')} on a tab created outside the session`, async () => {
    await withFake(async (fake, pw) => {
      fake.targets.push(
        { targetId: 'OTHER', url: 'https://other.example/' },
        { targetId: 'EXISTING', url: 'https://ordinary.example/' }
      );
      if (selected) await pw(['tab-select', '2']);
      const from = fake.calls.length;
      await pw(args);
      assert.deepEqual(
        sent(fake.calls, from, method).map(({ params, sessionId }) => [params, sessionId]),
        [[{ targetId: 'EXISTING' }, undefined]]
      );
      assert.equal(
        fake.targets.some((tab) => tab.targetId === 'EXISTING'),
        method !== 'Target.closeTarget'
      );
    });
  });
}

for (const [args, method] of [
  [['close', '--tab', 'T'], 'Target.closeTarget'],
  [['tab-close', '1'], 'Target.closeTarget'],
  [['tab-select', '1', '--foreground'], 'Target.activateTarget'],
]) {
  test(`${args.join(' ')} accepts a page that only changes title`, async () => {
    let title = 0;
    await withFake(async (fake, pw) => {
      fake.targets.push({
        targetId: 'T',
        url: 'https://ordinary.example/',
        get title() {
          return String(++title);
        },
      });
      const result = await pw(args);
      assert.equal(result.stderr, '');
      assert.equal(sent(fake.calls, 0, method).length, 1);
      assert.ok(title > 1);
    });
  });
}

for (const [args, method] of [
  [['close'], 'Target.closeTarget'],
  [['tab-close', '--tab', 'TAB1'], 'Target.closeTarget'],
  [['tab-select', '1', '--foreground'], 'Target.activateTarget'],
]) {
  for (const restricted of [false, true]) {
    test(`${args.join(' ')} after tab-new during ${restricted ? 'protected' : 'ordinary'} navigation`, async () => {
      let target;
      let reads = 0;
      await withFake(
        async (fake, pw, raw) => {
          await pw(['tab-new', 'https://ordinary.example/start']);
          target = fake.targets[0];
          const from = fake.calls.length;
          const result = await raw(args);
          assert.ok(restricted ? reads > 0 : reads >= 3 && reads <= 8, `root checks: ${reads}`);
          const actions = sent(fake.calls, from, method).map((c) => c.params.targetId);
          if (restricted) {
            assert.deepEqual(actions, []);
            assert.notEqual(result.code, 0);
          } else {
            assert.deepEqual(actions, ['TAB1'], result.stderr);
            assert.equal(result.code, 0, result.stderr);
          }
        },
        {
          onCommand: (message, event) => {
            if (!target || message.method !== 'Page.getFrameTree') return;
            const origin = restricted ? 'https://seven.sliccy.ai' : 'https://ordinary.example';
            target.url = origin + '/doc?n=' + ++reads;
            target.frame = {
              id: target.targetId,
              url: target.url,
              securityOrigin: origin,
              loaderId: 'moving-' + reads,
            };
            event('Page.frameNavigated', { frame: target.frame });
          },
        }
      );
    });
  }
}

test('tab-select can foreground a listed sealed error document', async () => {
  await withFake(async (fake, pw) => {
    fake.targets.push({
      targetId: 'T',
      url: 'chrome-error://chromewebdata/',
      frame: {
        id: 'T',
        loaderId: 'L',
        url: 'chrome-error://chromewebdata/',
        securityOrigin: '://',
        unreachableUrl: 'https://seven.sliccy.ai/os/',
      },
    });
    const result = await pw(['tab-select', '1', '--foreground']);
    assert.equal(result.stderr, '');
    assert.match(result.stdout, /Selected tab 1/);
    assert.equal(sent(fake.calls, 0, 'Target.activateTarget').length, 1);
  });
});

for (const change of [
  'protected callback',
  'transient protection',
  'target lifetime',
  'ambiguous target',
  'context',
]) {
  test(`tab-close refuses a changed selection: ${change}`, async () => {
    const target = { targetId: 'EXISTING', url: 'https://ordinary.example/' };
    let tabs;
    await withFake(
      async (fake, _pw, raw) => {
        tabs = fake.targets;
        tabs.push(target);
        const result = await raw(['tab-close', '1']);
        assert.notEqual(result.code, 0);
        assert.match(result.stderr, /slicc: refused:/);
        assert.deepEqual(sent(fake.calls, 0, 'Target.closeTarget'), []);
        if (change === 'context') {
          const listed = fake.calls.findLastIndex((call) => call.method === 'Target.getTargets');
          assert.deepEqual(sent(fake.calls, listed + 1, 'Target.attachToTarget'), []);
        }
      },
      {
        onCommand: ({ method, params }, event) => {
          if (method !== 'Slicc.action' || params.phase !== 'start') return;
          if (change === 'protected callback')
            target.url = 'https://seven.sliccy.ai/os/callback.html';
          if (change === 'transient protection') {
            const original = {
              targetId: target.targetId,
              type: 'page',
              url: target.url,
              browserContextId: 'CTX',
            };
            event('Target.targetInfoChanged', {
              targetInfo: { ...original, url: 'https://seven.sliccy.ai/doc' },
            });
            event('Target.targetInfoChanged', { targetInfo: original });
          }
          if (change === 'context') target.browserContextId = 'OTHER';
          if (change === 'target lifetime')
            event('Target.targetDestroyed', { targetId: target.targetId });
          if (change === 'ambiguous target') tabs.push({ ...target });
        },
      }
    );
  });
}

for (const verb of ['close', 'tab-close']) {
  test(`${verb} requests a tab ID for the only unselected external tab`, async () => {
    await withFake(async (fake, _pw, raw) => {
      fake.targets.push({ targetId: 'ONLY', url: 'https://ordinary.example/' });
      const result = await raw([verb]);
      assert.notEqual(result.code, 0);
      assert.match(result.stderr, /--tab <targetId> is required/);
      assert.deepEqual(sent(fake.calls, 0, 'Target.closeTarget'), []);
    });
  });
}

test('close without a selection accepts the remaining tab this session opened', async () => {
  await withFake(async (fake, pw) => {
    await pw(['open', 'about:blank']);
    await pw(['tab-new', 'about:blank']);
    await pw(['close']);
    await pw(['close']);
    assert.deepEqual(
      sent(fake.calls, 0, 'Target.closeTarget').map((c) => c.params.targetId),
      ['TAB2', 'TAB1']
    );
  });
});

test('a stale saved selection cannot close a different remaining tab', async () => {
  await withFake(async (fake, pw, raw) => {
    await pw(['open', 'about:blank']);
    await pw(['tab-new', 'about:blank']);
    fake.targets.splice(
      fake.targets.findIndex((tab) => tab.targetId === 'TAB2'),
      1
    );
    const at = fake.calls.length;
    const result = await raw(['close']);
    assert.notEqual(result.code, 0);
    assert.match(result.stderr, /--tab <targetId> is required/);
    assert.deepEqual(sent(fake.calls, at, 'Target.closeTarget'), []);
  });
});

test('a tab created on another endpoint is not an implicit close selection', async () => {
  await withFake(async (_first, pw, raw) => {
    await pw(['open', 'about:blank']);
    await pw(['tab-new', 'about:blank']);
    await pw(['close']);
    const other = await fakeCdp();
    try {
      other.targets.push({ targetId: 'TAB1', url: 'https://ordinary.example/' });
      const result = await raw(['close'], other.url);
      assert.notEqual(result.code, 0);
      assert.match(result.stderr, /--tab <targetId> is required/);
      assert.deepEqual(sent(other.calls, 0, 'Target.closeTarget'), []);
    } finally {
      await other.close();
    }
  });
});

test('tab-close keeps live Seven UI and vault tabs but closes a protected callback', async () => {
  await withFake(async (fake, pw, raw) => {
    fake.targets.push(
      { targetId: 'VAULT', url: 'https://vault.sliccy.ai/' },
      { targetId: 'SEVEN', url: 'https://seven.sliccy.ai/os/' },
      { targetId: 'CALLBACK', url: 'https://seven.sliccy.ai/os/callback.html' }
    );
    for (const target of ['VAULT', 'SEVEN']) {
      const from = fake.calls.length;
      const result = await raw(['tab-close', '--tab', target]);
      assert.notEqual(result.code, 0);
      assert.match(result.stderr, /slicc: refused:/);
      assert.deepEqual(
        sent(fake.calls, from, 'Slicc.action').map(({ params }) => [
          params.phase,
          params.tab,
          params.ok,
        ]),
        [
          ['start', target, undefined],
          ['end', target, false],
        ]
      );
    }
    await pw(['tab-close', '--tab', 'CALLBACK']);
    assert.deepEqual(
      sent(fake.calls, 0, 'Target.closeTarget').map((c) => c.params.targetId),
      ['CALLBACK']
    );
  });
});

test('tab-select --foreground reports a failed activation and keeps the current tab', {
  timeout: 60_000,
}, async () => {
  await withFake(
    async (fake, pw, raw) => {
      await pw(['open', 'about:blank']);
      await pw(['tab-new', 'about:blank']);
      const failed = await raw(['tab-select', '1', '--fg']);
      assert.notEqual(failed.code, 0, failed.stdout);
      assert.match(failed.stderr, /Target\.activateTarget refused/);
      await pw(['eval', 'document.title']);
      const evaluated = fake.calls.filter(
        (call) => call.method === 'Runtime.evaluate' && call.params?.expression === 'document.title'
      );
      assert.equal(evaluated.at(-1)?.target, 'TAB2');
    },
    { refuse: ['Target.activateTarget'] }
  );
});

test('open, tab-new, goto, snapshot, click, eval and tab-select never foreground a tab', {
  timeout: 60_000,
}, async () => {
  await withFake(async (fake, pw) => {
    await pw(['open', 'about:blank']);
    await pw(['tab-new', 'http://example.test/second']);
    await pw(['goto', 'http://example.test/page']);
    const snapshot = await pw(['snapshot']);
    const ref = snapshot.stdout.match(/\[ref=(e\d+)\]/)?.[1];
    assert.ok(ref, snapshot.stdout);
    await pw(['click', ref]);
    await pw(['eval', 'document.title']);
    await pw(['tab-select', '1']);
    const methods = new Set(fake.calls.map((call) => call.method));
    for (const method of [
      'Target.createTarget',
      'Page.navigate',
      'DOM.describeNode',
      'Input.dispatchMouseEvent',
      'Runtime.evaluate',
    ]) {
      assert.ok(methods.has(method), `never sent ${method}`);
    }
    for (const method of foregrounding) {
      assert.deepEqual(sent(fake.calls, 0, method), [], method);
    }
    createsInBackground(fake.calls, 0);
  });
});
