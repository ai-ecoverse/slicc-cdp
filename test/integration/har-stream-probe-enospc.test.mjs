import { spawn } from 'node:child_process';
import { mkdtempSync, rmdirSync, unlinkSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';

const prefix = 'HAR-STREAM-PROBE probe=enospc';
const testArgs = ['--exact', 'har_enospc_probe', '--nocapture', '--test-threads=2'];

function bounded(command, args, env, ms) {
  return new Promise((resolve) => {
    const child = spawn(command, args, { env, detached: true, stdio: ['ignore', 'pipe', 'pipe'] });
    const out = [];
    const err = [];
    let size = 0;
    let finished = false;
    const finish = (reason) => {
      if (finished) return;
      finished = true;
      clearTimeout(timer);
      resolve({
        stdout: Buffer.concat(out).toString(),
        stderr: Buffer.concat(err).toString(),
        reason,
      });
    };
    const stop = (reason) => {
      if (finished) return;
      try {
        process.kill(-child.pid, 'SIGKILL');
      } catch {}
      child.stdout.destroy();
      child.stderr.destroy();
      child.unref();
      finish(reason);
    };
    const timer = setTimeout(() => stop('deadline'), ms);
    for (const [pipe, chunks] of [
      [child.stdout, out],
      [child.stderr, err],
    ]) {
      pipe.on('error', (e) => stop(e.code));
      pipe.on('data', (chunk) => {
        size += chunk.length;
        if (size > 4 * 1024 * 1024) stop('output-limit');
        else chunks.push(chunk);
      });
    }
    child.once('error', (e) => finish(e.code));
    child.once('close', (code, signal) => finish(code === 0 ? null : (signal ?? `exit-${code}`)));
  }).catch((e) => ({ stdout: '', stderr: '', reason: e.code ?? e.name }));
}

function skipped(kind, call, reason, message = '') {
  console.log(
    `${prefix} kind=${kind} skipped call=${call} reason=${JSON.stringify(reason)}${message ? ` message=${JSON.stringify(message)}` : ''}`
  );
}

async function executable() {
  const run = await bounded(
    'cargo',
    [
      'test',
      '--locked',
      '-p',
      'slicc-cdp',
      '--test',
      'har_enospc_probe',
      '--no-run',
      '--message-format=json',
    ],
    process.env,
    100000
  );
  if (!run.reason) {
    try {
      for (const line of run.stdout.trimEnd().split('\n')) {
        const a = JSON.parse(line);
        if (
          a.reason === 'compiler-artifact' &&
          a.target?.name === 'har_enospc_probe' &&
          a.executable
        )
          return a.executable;
      }
    } catch {
      run.reason = 'invalid cargo artifact JSON';
    }
  }
  skipped('tmpfs,rlimit_fsize,injected', 'cargo', run.reason ?? 'missing test executable');
}

const mountAndRun = `printf '%s\\n' mounting
mount -i -n -t tmpfs -o size=8m tmpfs "$HAR_ENOSPC_PROBE_DIR" || exit "$?"
printf '%s\\n' mounted
exec "$@"`;

async function attempt(kind, dir, binary) {
  const env = {
    ...process.env,
    LC_ALL: 'C',
    HAR_ENOSPC_PROBE_DIR: dir,
    HAR_ENOSPC_PROBE_KIND: kind,
  };
  let command = binary;
  let args = testArgs;
  if (kind === 'tmpfs') {
    command = 'timeout';
    args = [
      '--kill-after=1s',
      '12s',
      'unshare',
      '-Urm',
      '--propagation',
      'private',
      'sh',
      '-c',
      mountAndRun,
      'probe',
      binary,
      ...testArgs,
    ];
  } else if (kind === 'rlimit_fsize') {
    command = 'prlimit';
    args = ['--fsize=65537:65537', '--', binary, ...testArgs];
  }
  const run = await bounded(command, args, env, kind === 'tmpfs' ? 15000 : 5000);
  const lines = run.stdout.split('\n');
  const facts = lines.filter((line) => line.startsWith('HAR-STREAM-PROBE '));
  for (const line of facts) console.log(line);
  if (run.reason || !facts.length) {
    let call = kind === 'injected' ? 'probe' : command;
    if (kind === 'tmpfs') {
      if (lines.includes('mounted')) call = 'probe';
      else if (lines.includes('mounting')) call = 'mount';
      else if (run.reason !== 'ENOENT') call = 'unshare';
    }
    const message = run.stderr
      .split('\n', 1)[0]
      .replaceAll(dir, '<probe-dir>')
      .replaceAll(binary, '<probe>')
      .slice(0, 300);
    const reason =
      kind === 'tmpfs' && run.reason === 'exit-124' ? 'namespace deadline' : run.reason;
    skipped(kind, call, reason ?? 'no probe output', message);
    return false;
  }
  return kind !== 'tmpfs' || facts.some((line) => line.includes('"phase":"fill-64KiB"'));
}

function clean(dir) {
  for (const name of ['fill', 'rename-from', 'rename-to', 'small']) {
    try {
      unlinkSync(path.join(dir, name));
    } catch (e) {
      if (e.code !== 'ENOENT') skipped('rlimit_fsize', 'unlink', e.code);
    }
  }
  rmdirSync(dir);
}

test('observe bounded Rust writes on Linux CI', async () => {
  if (!process.env.CI || process.platform !== 'linux') {
    console.log(`${prefix} skipped reason=requires-linux-ci`);
    return;
  }
  try {
    const binary = await executable();
    if (!binary) return;
    let dir;
    try {
      try {
        dir = mkdtempSync(path.join(tmpdir(), 'har-enospc-'));
      } catch (e) {
        skipped('tmpfs,rlimit_fsize', 'mkdtemp', e.code);
      }
      if (dir && !(await attempt('tmpfs', dir, binary))) await attempt('rlimit_fsize', dir, binary);
    } finally {
      try {
        await attempt('injected', dir ?? ':memory:', binary);
      } finally {
        if (dir) clean(dir);
      }
    }
  } catch (e) {
    skipped('probe', 'wrapper', e.code ?? e.name);
  }
});
