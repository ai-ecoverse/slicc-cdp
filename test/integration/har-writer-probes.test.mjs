import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';
import test from 'node:test';
import { killTree } from './watchdog.mjs';

const root = path.resolve(import.meta.dirname, '../..');
const skip = process.platform !== 'linux' || process.env.GITHUB_ACTIONS !== 'true';
const prefix = 'HAR-WRITER-PROBE wrapper';
const unresolved = (key, reason) =>
  console.log(`${prefix} unresolved ${key}=${encodeURIComponent(reason?.code ?? reason)}`);

test('observe the native archive writer filesystems on Linux CI', { skip }, async () => {
  const dirs = [];
  let timer;
  try {
    const env = { ...process.env };
    for (const [site, base] of Object.entries({ temp: tmpdir(), workspace: root })) {
      const key = `HAR_WRITER_PROBE_${site}`;
      delete env[key];
      try {
        env[key] = await mkdtemp(path.join(base, '.har-writer-probe-'));
        dirs.push(env[key]);
      } catch (err) {
        unresolved(site, err);
      }
    }
    const child = spawn(
      'cargo',
      ['test', '--locked', '-p', 'slicc-cdp', '--lib', '--', 'har::writer_probe', '--nocapture'],
      { cwd: root, env, detached: true, stdio: ['ignore', 'pipe', 'pipe'] }
    );
    let lines = 0;
    for (const stream of [child.stdout, child.stderr]) {
      const reader = createInterface({ input: stream, crlfDelay: Infinity });
      reader.on('error', (err) => unresolved('output', err));
      reader.on('line', (line) => {
        if (line.startsWith('HAR-WRITER-PROBE ')) {
          console.log(line);
          lines++;
        }
      });
    }
    const budget = Number(process.env.SLICC_ROW_TIMEOUT_MS) || 605000;
    timer = setTimeout(
      () => {
        unresolved('cargo', 'timeout');
        killTree(child);
      },
      Math.max(1, Math.min(480000, budget - 10000))
    );
    const [status, signal] = await once(child, 'close');
    if (status !== 0) unresolved('cargo', signal ?? `exit_${status}`);
    else if (!lines) unresolved('cargo', 'no_probe_lines');
  } catch (err) {
    if (err.code === 'ENOENT') console.log(`${prefix} absent cargo`);
    unresolved('cargo', err);
  } finally {
    clearTimeout(timer);
    for (const dir of dirs) {
      try {
        await rm(dir, { recursive: true, force: true });
      } catch (err) {
        unresolved('cleanup', err);
      }
    }
  }
});
