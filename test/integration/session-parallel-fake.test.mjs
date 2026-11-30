import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdir, mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { fakeCdp } from './fake-cdp.mjs';

const cli = fileURLToPath(
  new URL(
    process.platform === 'win32'
      ? '../../target/debug/playwright-cli.exe'
      : '../../target/debug/playwright-cli',
    import.meta.url
  )
);

function run(url, home, cwd, args) {
  return new Promise((resolve, reject) => {
    const child = spawn(cli, ['--cdp', url, ...args], {
      cwd,
      env: {
        ...process.env,
        HOME: home,
        USERPROFILE: home,
        APPDATA: home,
        XDG_CONFIG_HOME: home,
        PLAYWRIGHT_CLI_SESSION: '',
      },
      stdio: ['ignore', 'pipe', 'pipe'],
      timeout: 5000,
      killSignal: 'SIGKILL',
    });
    let out = '';
    let err = '';
    child.stdout.on('data', (data) => {
      out += data;
    });
    child.stderr.on('data', (data) => {
      err += data;
    });
    child.on('error', reject);
    child.on('close', (code, signal) => {
      if (code === 0) resolve(out.trim());
      else reject(new Error(args[0] + ': ' + (signal ?? err)));
    });
  });
}

for (const delay of [300, 1500]) {
  test(
    'own blank announced before create reply keeps its tab with attach delay ' + delay,
    async () => {
      const home = await mkdtemp(path.join(tmpdir(), 'own-blank-'));
      let ownAttaches = 0;
      let foreignAt;
      let resumedAt;
      const fake = await fakeCdp({
        attachEvents: true,
        attachReplyDelay: (target) => (target === 'OWN' && ++ownAttaches === 1 ? delay : 0),
        intercept({ id, method, params }, send) {
          if (method === 'Target.createTarget') {
            fake.targets.push({ targetId: 'OWN', url: 'about:blank', loaderId: 'L' });
            for (const targetId of ['OWN', 'FOREIGN']) {
              const targetInfo = { targetId, type: 'page', url: 'about:blank', attached: false };
              send({ method: 'Target.targetCreated', params: { targetInfo } });
            }
            send({ id, result: { targetId: 'OWN' } });
            return true;
          }
          if (method === 'Target.attachToTarget' && params.targetId === 'FOREIGN') {
            assert.equal(foreignAt, undefined);
            foreignAt = performance.now();
            return true;
          }
          if (foreignAt !== undefined) resumedAt ??= performance.now();
          return false;
        },
      });
      try {
        await run(fake.url, home, home, ['open', 'about:blank']);
        assert.ok(ownAttaches > 0);
        assert.deepEqual(
          fake.targets.map((tab) => tab.targetId),
          ['OWN']
        );
        assert.ok(!fake.calls.some((call) => call.method === 'Target.closeTarget'));
        assert.ok(
          resumedAt - foreignAt < 1750,
          'silent foreign attach has its own one-second budget'
        );
      } finally {
        await fake.close();
        await rm(home, { recursive: true, force: true });
      }
    }
  );
}

for (const outcome of ['answered', 'gone', 'silent', 'destroyed']) {
  test('parallel native opens keep their tabs across foreign discovery: ' + outcome, async () => {
    const home = await mkdtemp(path.join(tmpdir(), 'parallel-opens-'));
    const cwds = ['a', 'b'].map((name) => path.join(home, name));
    const creation = new Map();
    const titles = new Map();
    const announced = new Set();
    const announce = (peer) => {
      announced.add(peer);
      const tab = [...creation].find(([owner]) => owner !== peer)[1];
      const targetId = ['gone', 'destroyed'].includes(outcome)
        ? 'retired-' + tab.targetId
        : tab.targetId;
      const targetInfo = { type: 'page', targetId, url: 'about:blank', attached: false };
      peer({ method: 'Target.targetCreated', params: { targetInfo } });
      const attached = { ...targetInfo, attached: true };
      peer({ method: 'Target.targetInfoChanged', params: { targetInfo: attached } });
      peer({
        method: 'Target.attachedToTarget',
        params: { sessionId: 'OTHER', targetInfo: attached },
      });
      peer({ method: 'Target.detachedFromTarget', params: { sessionId: 'OTHER', targetId } });
    };
    let foreign = 0;
    const fake = await fakeCdp({
      attachEvents: true,
      intercept(call, send) {
        const { id, method, params, sessionId } = call;
        if (method === 'Target.createTarget') {
          const targetId = 'TAB' + creation.size;
          fake.targets.push({ targetId, url: 'about:blank', loaderId: 'L' + targetId });
          creation.set(send, { id, targetId });
          if (creation.size === 2) {
            for (const [peer, own] of creation) {
              if (outcome === 'silent')
                peer({
                  method: 'Target.targetCreated',
                  params: {
                    targetInfo: {
                      type: 'page',
                      targetId: own.targetId,
                      url: 'about:blank',
                      attached: false,
                    },
                  },
                });
              if (outcome === 'gone') announce(peer);
              peer({ id: own.id, result: { targetId: own.targetId } });
            }
          }
          return true;
        }
        const own = creation.get(send);
        if (
          own &&
          !announced.has(send) &&
          ((outcome === 'answered' && method === 'Target.setDiscoverTargets') ||
            (outcome === 'silent' &&
              method === 'Target.attachToTarget' &&
              params.targetId === own.targetId) ||
            (outcome === 'destroyed' && method === 'Page.enable'))
        )
          announce(send);
        if (method === 'Target.attachToTarget' && own && params.targetId !== own.targetId) {
          foreign++;
          if (outcome === 'answered') return false;
          if (outcome === 'destroyed')
            send({ method: 'Target.targetDestroyed', params: { targetId: params.targetId } });
          if (outcome === 'gone')
            send({ id, error: { code: -32000, message: 'No target with given id' } });
          return true;
        }
        if (method === 'Runtime.evaluate') {
          const set = /^document\.title = "(cwd-[ab])"; document\.title$/.exec(params.expression);
          if (!set && params.expression !== 'document.title') return false;
          const target = fake.calls.at(-1).target;
          if (set) titles.set(target, set[1]);
          send({
            id,
            sessionId,
            result: { result: { type: 'string', value: titles.get(target) } },
          });
          return true;
        }
        return false;
      },
    });
    const pair = async (args) => {
      const results = await Promise.allSettled(
        cwds.map((cwd, i) => run(fake.url, home, cwd, args(i)))
      );
      return results.map((result) => {
        if (result.status === 'rejected') throw result.reason;
        return result.value;
      });
    };
    try {
      await Promise.all(cwds.map((cwd) => mkdir(cwd)));
      await pair(() => ['open', 'about:blank']);
      assert.equal(announced.size, 2);
      assert.ok(foreign >= 2);
      const labels = ['cwd-a', 'cwd-b'];
      assert.deepEqual(
        await pair((i) => ['eval', 'document.title = "' + labels[i] + '"; document.title']),
        labels
      );
      assert.deepEqual(await pair(() => ['eval', 'document.title']), labels);
      assert.equal(titles.size, 2);
    } finally {
      await fake.close();
      await rm(home, { recursive: true, force: true });
    }
  });
}
