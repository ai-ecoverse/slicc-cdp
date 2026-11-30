import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import './watchdog.mjs';

const prefix = 'HAR-WRITER-PROBE P4';
const ci = process.env.GITHUB_ACTIONS === 'true';
const fact = (key, value) => console.log(`${prefix} ${key}=${encodeURIComponent(value)}`);
const unresolved = (key, reason) =>
  fact(`unresolved ${key}`, reason?.code ?? reason?.name ?? reason);

async function observe() {
  const { fakeCdp } = await import('./fake-cdp.mjs');
  const { kernelRunner } = await import('./runners.mjs');
  let backend;
  let runner;
  let dir;
  async function run(key, argv, cwd = '/', options) {
    try {
      const { code, stdout } = await runner.run(argv, cwd, options);
      if (code === 0) return stdout.trim();
      if (code === 127) console.log(`${prefix} absent ${argv[0]}`);
      unresolved(key, `exit_${code}`);
    } catch (err) {
      if (err.code === 'ENOENT') console.log(`${prefix} absent ${argv[0]}`);
      unresolved(key, err);
    }
    return undefined;
  }
  async function metadata(key, file) {
    const stat = await run(key, ['stat', '-c', '%a,%u:%g', file]);
    if (stat !== undefined) {
      fact(`${key}_mode_uid_gid`, stat);
      return true;
    }
    const ls = await run(key, ['ls', '-ldn', file]);
    if (ls !== undefined) fact(`${key}_ls`, ls);
    return ls !== undefined;
  }
  try {
    backend = await fakeCdp({});
    if (!backend.url || (backend.port >= 9222 && backend.port <= 9229)) {
      unresolved('backend', 'not_an_ephemeral_fake');
      return;
    }
    runner = await kernelRunner(
      path.resolve('target/wasm32-wasip1/debug/playwright-cli.wasm'),
      path.resolve('target/wasm32-wasip1/debug/curlwright.wasm'),
      backend.url
    );
    for (const tool of ['coreutils', 'bash']) {
      try {
        await runner.install(`@ai-ecoverse/wasm-${tool}`);
      } catch (err) {
        if (err.code === 'ENOENT') console.log(`${prefix} absent ${tool}`);
        unresolved(`install_${tool}`, err);
      }
    }
    const made = await run('mktemp', ['mktemp', '-d', '/tmp/har-writer.XXXXXXXXXX']);
    if (!/^\/tmp\/har-writer\.[a-zA-Z0-9]{10}$/.test(made ?? '')) {
      unresolved('scratch', 'no_private_directory');
      return;
    }
    dir = made;
    const name = 'writer-probe';
    const key = createHash('sha256').update(`${dir}\0${name}`).digest('hex');
    const parent = `${dir}/slicc/playwright-cli/sessions`;
    const file = `${parent}/${key}.json`;
    const endpoint = await run('facade', ['printenv', 'SLICC_CDP_URL']);
    if (endpoint?.startsWith('ws://127.0.0.1:9222/devtools/browser/')) {
      const tabList = await run(
        'tab_list',
        ['playwright-cli', '--cdp', endpoint, '-s', name, 'tab-list'],
        dir,
        {
          env: { XDG_STATE_HOME: dir },
        }
      );
      if (tabList !== undefined) fact('tab_list', 'ok');
    } else unresolved('facade', 'no_kernel_websocket');
    await metadata('private', file);
    const comparisonDir = (await metadata('parent', parent)) ? parent : dir;
    const mask = await run('umask', ['bash', '-c', 'umask'], dir);
    if (mask !== undefined) fact('umask', mask);
    await run('redirect', ['bash', '-c', ': > comparison'], comparisonDir);
    await metadata('redirect', `${comparisonDir}/comparison`);
    await metadata('redirect_parent', comparisonDir);
    for (const mode of ['0644', '0600']) {
      const result = await run(`chmod_${mode}`, ['chmod', mode, file]);
      if (result !== undefined) fact(`chmod_${mode}`, 'ok');
      await metadata(`after_${mode}`, file);
    }
  } finally {
    if (dir) await run('cleanup', ['rm', '-r', '--', dir]);
    try {
      await runner?.close();
    } catch (err) {
      unresolved('kernel_close', err);
    }
    try {
      await backend?.close();
    } catch (err) {
      unresolved('backend_close', err);
    }
  }
}

if (ci && process.argv[2] === '--observe') {
  await observe().catch((err) => {
    if (err.code === 'ENOENT' && err.path?.endsWith('.wasm')) {
      console.log(`${prefix} absent ${encodeURIComponent(path.basename(err.path, '.wasm'))}`);
    }
    unresolved('kernel', err);
  });
} else {
  test('observe private file modes in the CI kernel with a fake CDP host', { skip: !ci }, () => {
    console.log(`${prefix} limit fd_chmod_return=not_observable`);
    try {
      const env = { ...process.env };
      delete env.NODE_TEST_CONTEXT;
      delete env.NODE_OPTIONS;
      const budget = Number(env.SLICC_ROW_TIMEOUT_MS) || 605000;
      const child = spawnSync(process.execPath, [fileURLToPath(import.meta.url), '--observe'], {
        env,
        encoding: 'utf8',
        timeout: Math.max(1, Math.min(180000, budget - 10000)),
        killSignal: 'SIGKILL',
      });
      let lines = 0;
      for (const line of (child.stdout ?? '').split(/\r?\n/)) {
        if (line.startsWith(`${prefix} `)) {
          console.log(line);
          lines++;
        }
      }
      if (child.error || child.status !== 0) {
        unresolved('child', child.error ?? child.signal ?? `exit_${child.status}`);
      } else if (!lines) unresolved('child', 'no_probe_lines');
    } catch (err) {
      unresolved('child', err);
    }
  });
}
