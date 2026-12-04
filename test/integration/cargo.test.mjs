import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../', import.meta.url));

test('the Rust workspace tests pass on the locked dependencies and dial only their own sockets', () => {
  const scratch = mkdtempSync(join(tmpdir(), 'slicc-dial-guard-'));
  const dials = join(scratch, 'dials.log');
  const result = spawnSync(
    'cargo',
    ['test', '--locked', '--workspace', '--features', 'slicc-cdp-client/dial-guard'],
    {
      cwd: root,
      encoding: 'utf8',
      maxBuffer: 256 * 1024 * 1024,
      env: { ...process.env, SLICC_DIAL_GUARD: dials },
    }
  );
  const dialed = existsSync(dials) ? readFileSync(dials, 'utf8') : '';
  rmSync(scratch, { recursive: true, force: true });
  assert.equal(dialed, '', `tests dialed a port this process does not hold:\n${dialed}`);
  const output = `${result.stdout ?? ''}${result.stderr ?? ''}`;
  assert.equal(result.status, 0, output.slice(-20000));
  const passed = [...output.matchAll(/^test result: ok\. (\d+) passed; 0 failed/gm)].reduce(
    (sum, match) => sum + Number(match[1]),
    0
  );
  assert.ok(passed > 0, 'no Rust test ran');
  assert.doesNotMatch(output, /^test result: FAILED/m);
});

test('shipped builds resolve slicc-cdp-client without the dial guard', () => {
  for (const target of [[], ['--target', 'wasm32-wasip1']]) {
    for (const crate of ['slicc-cdp', 'curlwright', 'slicc-cdp-client']) {
      const result = spawnSync(
        'cargo',
        [
          'tree',
          '--locked',
          '--prefix',
          'none',
          '-e',
          'no-dev',
          '-p',
          crate,
          '-f',
          '{p} [{f}]',
          ...target,
        ],
        { cwd: root, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 }
      );
      assert.equal(result.status, 0, result.stderr);
      assert.match(result.stdout, /^slicc-cdp-client v/m);
      assert.doesNotMatch(result.stdout, /dial-guard/, `${crate} ${target.join(' ')}`);
    }
    const tested = spawnSync(
      'cargo',
      ['tree', '--locked', '-p', 'slicc-cdp', '-f', '{p} [{f}]', ...target],
      { cwd: root, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 }
    );
    assert.equal(tested.status, 0, tested.stderr);
    assert.match(
      tested.stdout,
      /slicc-cdp-client v\S+ \(\S+\) \[dial-guard,playwright-tab-commands\]/
    );
  }
});

test('the Windows binaries type-check on the locked dependencies', () => {
  const result = spawnSync(
    'cargo',
    [
      'check',
      '--locked',
      '--target',
      'x86_64-pc-windows-msvc',
      '-p',
      'slicc-cdp',
      '-p',
      'curlwright',
    ],
    { cwd: root, encoding: 'utf8', maxBuffer: 256 * 1024 * 1024 }
  );
  const output = `${result.stdout ?? ''}${result.stderr ?? ''}`;
  assert.equal(result.status, 0, output.slice(-20000));
  assert.doesNotMatch(output, /^error/m);
});
