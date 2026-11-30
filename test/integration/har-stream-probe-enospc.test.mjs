import { execFileSync, spawnSync } from 'node:child_process';
import { rmdirSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';

const prefix = 'HAR-STREAM-PROBE probe=enospc';

async function inNamespace(dir) {
  const { spawnSync } = await import('node:child_process');
  const prefix = 'HAR-STREAM-PROBE probe=enospc';
  const elevated = (cmd, ...args) => {
    const command = process.getuid() === 0 ? [cmd, ...args] : ['sudo', '-n', cmd, ...args];
    return spawnSync(command[0], command.slice(1), { timeout: 5000, stdio: 'ignore' });
  };
  let mounted = false;
  try {
    const mount = elevated('mount', '-t', 'tmpfs', '-o', 'size=8m', 'tmpfs', dir);
    mounted = mount.status === 0;
    if (!mounted) {
      console.log(
        `${prefix} skipped reason=mount-unavailable status=${mount.status} signal=${mount.signal} code=${mount.error?.code ?? 'none'}`
      );
      return;
    }
    const run = spawnSync(
      'timeout',
      [
        '--kill-after=3s',
        '100s',
        'cargo',
        'test',
        '--locked',
        '-p',
        'slicc-cdp',
        '--test',
        'har_enospc_probe',
        '--',
        '--nocapture',
        '--test-threads=2',
      ],
      {
        env: { ...process.env, HAR_ENOSPC_PROBE_DIR: dir },
        encoding: 'utf8',
        maxBuffer: 4 * 1024 * 1024,
      }
    );
    const lines = (run.stdout ?? '')
      .split('\n')
      .filter((line) => line.startsWith('HAR-STREAM-PROBE '));
    for (const line of lines) console.log(line);
    if (!lines.length && run.status === 0) console.log(`${prefix} error="no Rust probe output"`);
    if (run.status !== 0)
      console.log(`${prefix} error="cargo exit ${run.status ?? run.signal ?? 'unavailable'}"`);
  } catch {
    console.log(`${prefix} error="tmpfs probe failed"`);
  } finally {
    if (
      mounted &&
      elevated('umount', dir).status !== 0 &&
      elevated('umount', '-l', dir).status !== 0
    )
      console.log(`${prefix} error="unmount deferred to namespace exit"`);
  }
}

test('observe a Rust writer on a private size-limited tmpfs', () => {
  let dir;
  try {
    if (!process.env.CI || process.platform !== 'linux') {
      console.log(`${prefix} skipped reason=requires-linux-ci`);
      return;
    }
    const root = process.getuid() === 0;
    if (!root) {
      const check = spawnSync('sudo', ['-n', 'true'], { stdio: 'ignore', timeout: 3000 });
      if (check.status !== 0) {
        console.log(
          `${prefix} skipped reason=no-passwordless-sudo status=${check.status} signal=${check.signal} code=${check.error?.code ?? 'none'}`
        );
        return;
      }
    }
    dir = execFileSync('mktemp', ['-d', path.join(tmpdir(), 'har-enospc-XXXXXXXX')], {
      encoding: 'utf8',
      timeout: 3000,
    }).trimEnd();
    const env = ['HOME', 'PATH', 'CARGO_HOME', 'RUSTUP_HOME', 'CARGO_TARGET_DIR']
      .filter((k) => process.env[k])
      .map((k) => `${k}=${process.env[k]}`);
    const run = spawnSync(
      root ? 'timeout' : 'sudo',
      [
        ...(root ? [] : ['-n', 'timeout']),
        '--kill-after=3s',
        '120s',
        'unshare',
        '--mount',
        '--propagation',
        'private',
        '--fork',
        '--kill-child',
        ...(root
          ? []
          : [
              'setpriv',
              `--reuid=${process.getuid()}`,
              `--regid=${process.getgid()}`,
              '--init-groups',
            ]),
        'env',
        ...env,
        process.execPath,
        '--input-type=module',
        '-e',
        `await (${inNamespace.toString()})(${JSON.stringify(dir)})`,
      ],
      { encoding: 'utf8', timeout: 130000, maxBuffer: 4 * 1024 * 1024 }
    );
    const lines = (run.stdout ?? '')
      .split('\n')
      .filter((line) => line.startsWith('HAR-STREAM-PROBE '));
    for (const line of lines) console.log(line);
    if (run.status !== 0 || !lines.length)
      console.log(
        `${prefix} ${lines.length || run.status === 124 ? 'error="namespace helper interrupted"' : 'skipped reason=namespace-helper-produced-no-probe-lines'} status=${run.status} signal=${run.signal} code=${run.error?.code ?? 'none'}`
      );
  } catch {
    console.log(`${prefix} error="tmpfs setup failed"`);
  } finally {
    if (dir) {
      try {
        rmdirSync(dir);
      } catch {
        console.log(`${prefix} error="temporary directory cleanup failed"`);
      }
    }
  }
});
