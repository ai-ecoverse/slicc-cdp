import assert from 'node:assert/strict';
import path from 'node:path';
import test from 'node:test';
import { fakeCdp } from './fake-cdp.mjs';
import { kernelRunner } from './runners.mjs';
import './watchdog.mjs';

test('in the kernel, a guessed stdin that stays open gets the --no-from hint before it is read', async () => {
  const backend = await fakeCdp();
  let runner;
  try {
    runner = await kernelRunner(
      path.resolve('target/wasm32-wasip1/debug/playwright-cli.wasm'),
      path.resolve('target/wasm32-wasip1/debug/curlwright.wasm'),
      backend.url
    );
    await runner.install('@ai-ecoverse/wasm-bash');
    await runner.install('@ai-ecoverse/wasm-coreutils');
    const cwd = await runner.fresh();
    const started = Date.now();
    const held = await runner.run(
      ['bash', '-c', `{ sleep 3; echo '{"url":"ftp://a.example/"}'; } | playwright-cli teleport`],
      cwd
    );
    assert.ok(Date.now() - started >= 3000);
    assert.equal(held.code, 1);
    assert.equal(held.stdout, '');
    assert.equal(
      held.stderr,
      'teleport: waiting for a tab on stdin; pass --no-from to capture this tab instead\nteleport: ftp://a.example/ is not an http or https page\n'
    );
    const quick = await runner.run(
      ['bash', '-c', `echo '{"url":"ftp://a.example/"}' | playwright-cli teleport`],
      cwd
    );
    assert.equal(quick.stderr, 'teleport: ftp://a.example/ is not an http or https page\n');
  } finally {
    runner?.close();
    await backend.close();
  }
});
