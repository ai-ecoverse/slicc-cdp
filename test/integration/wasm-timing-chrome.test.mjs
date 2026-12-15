import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { appendFile, mkdir, mkdtemp, readdir, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import os, { tmpdir } from 'node:os';
import path from 'node:path';
import test, { after, before } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { launchBrowser, rawSocket } from './browser.mjs';
import { chromeSkipReason, chromeTest } from './chrome-policy.mjs';
import { kernelRunner } from './runners.mjs';
import { elementCount, FRAMES, framePage, stats, timingPage, timingTable } from './wasm-timing.mjs';
import { progress } from './watchdog.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const run = promisify(execFile);
const PACKED = { A: '2.16.1', B: '2.16.3' };
const ARMS = ['A', 'B', 'C', 'D', 'E'];
const BUILT = {
  C: { profile: 'release', overrides: [], label: 'cargo --release (opt-level 3)' },
  D: {
    profile: 'wasm-release',
    overrides: ['profile.wasm-release.opt-level=3', 'profile.wasm-release.lto=false'],
    label: 'wasm-release with opt-level 3, no LTO, codegen-units 1, strip symbols',
  },
  E: {
    profile: 'wasm-release',
    overrides: ['profile.wasm-release.opt-level=3', 'profile.wasm-release.lto="fat"'],
    label: 'wasm-release with opt-level 3, fat LTO, codegen-units 1, strip symbols',
  },
};
const WARMUP = 2;
const ROUNDS = 7;
const COMMANDS = {
  snapshot: ['snapshot'],
  'eval innerText.length': ['eval', 'document.body.innerText.length'],
  'eval innerText': ['eval', 'document.body.innerText'],
};
const scratch = { dir: undefined, error: undefined };
const images = {};

async function image(arm, playwright, curlwright, source) {
  const bytes = await readFile(playwright);
  return {
    arm,
    playwright,
    curlwright,
    source,
    size: bytes.length,
    sha: createHash('sha256').update(bytes).digest('hex').slice(0, 12),
  };
}

async function packed(arm, version) {
  const dir = path.join(scratch.dir, arm);
  await mkdir(dir);
  await run('npm', ['pack', `@ai-ecoverse/slicc-cdp@${version}`, '--pack-destination', dir], {
    cwd: dir,
    timeout: 300000,
    maxBuffer: 16 * 1024 * 1024,
  });
  const tarballs = (await readdir(dir)).filter((name) => name.endsWith('.tgz'));
  assert.equal(tarballs.length, 1, `npm pack ${version} wrote ${tarballs.join(', ')}`);
  await run('tar', ['-xzf', path.join(dir, tarballs[0]), '-C', dir], { timeout: 120000 });
  const pkg = JSON.parse(await readFile(path.join(dir, 'package/package.json'), 'utf8'));
  assert.equal(pkg.version, version);
  return image(
    arm,
    path.join(dir, 'package/bin/playwright-cli.wasm'),
    path.join(dir, 'package/bin/curlwright.wasm'),
    `npm @ai-ecoverse/slicc-cdp@${version}`
  );
}

async function built(arm, curlwright) {
  const { profile, overrides, label } = BUILT[arm];
  const target = path.join(scratch.dir, `target-${arm}`);
  const started = Date.now();
  await run(
    'cargo',
    [
      'build',
      '--locked',
      '--profile',
      profile,
      ...overrides.flatMap((value) => ['--config', value]),
      '--target',
      'wasm32-wasip1',
      '-p',
      'slicc-cdp',
      '--bin',
      'playwright-cli',
      '--target-dir',
      target,
    ],
    { cwd: root, timeout: 900000, maxBuffer: 64 * 1024 * 1024 }
  );
  const seconds = ((Date.now() - started) / 1000).toFixed(0);
  const { stdout } = await run('git', ['rev-parse', '--short=12', 'HEAD'], { cwd: root });
  return image(
    arm,
    path.join(target, `wasm32-wasip1/${profile}/playwright-cli.wasm`),
    curlwright,
    `tree ${stdout.trim()}, ${label}, built in ${seconds}s`
  );
}

before(
  async () => {
    if (chromeSkipReason()) return;
    scratch.dir = await mkdtemp(path.join(tmpdir(), 'slicc-cdp-wasm-timing-'));
    try {
      for (const [arm, version] of Object.entries(PACKED)) {
        progress(`packing ${version} for arm ${arm}`);
        images[arm] = await packed(arm, version);
      }
      for (const arm of Object.keys(BUILT)) {
        progress(`building arm ${arm}: ${BUILT[arm].label}`);
        images[arm] = await built(arm, images.B.curlwright);
      }
    } catch (error) {
      scratch.error = error;
    }
  },
  { timeout: 1500000 }
);

after(async () => {
  if (scratch.dir) await rm(scratch.dir, { recursive: true, force: true });
});

function site() {
  const main = timingPage();
  const frames = Array.from({ length: FRAMES }, (_, i) => framePage(i + 1));
  const server = createServer((req, res) => {
    const url = new URL(req.url || '/', 'http://127.0.0.1');
    const frame = /^\/frame\/(\d+)$/.exec(url.pathname);
    const body = url.pathname === '/' ? main : frame ? frames[Number(frame[1]) - 1] : undefined;
    if (!body) {
      res.writeHead(404, { 'content-type': 'text/plain' });
      res.end('not found');
      return;
    }
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
    res.end(body);
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      resolve({
        origin: `http://127.0.0.1:${server.address().port}`,
        bytes: Buffer.byteLength(main) + frames.reduce((sum, f) => sum + Buffer.byteLength(f), 0),
        elements: elementCount(main) + frames.reduce((sum, f) => sum + elementCount(f), 0),
        close: () =>
          new Promise((done) => {
            server.closeAllConnections();
            server.close(() => done());
          }),
      });
    });
  });
}

function checked(arm, name, result) {
  assert.equal(result.code, 0, `${arm} ${name}: ${result.stderr}\n${result.stdout.slice(0, 2000)}`);
  return result;
}

async function iteration(arm, raw, expected, samples) {
  await raw.send('Target.activateTarget', { targetId: arm.targetId });
  for (const [name, args] of Object.entries(COMMANDS)) {
    const started = performance.now();
    const result = await arm.runner.playwright(args, arm.cwd);
    const elapsed = performance.now() - started;
    checked(arm.arm, name, result);
    if (name === 'snapshot') {
      assert.match(result.stdout, /timing-fixture-end/, `${arm.arm} snapshot`);
      assert.match(result.stdout, new RegExp(`frame-${FRAMES}-end`), `${arm.arm} snapshot`);
      arm.snapshotLines = result.stdout.split('\n').length;
    }
    if (name === 'eval innerText.length') assert.equal(result.stdout, `${expected}\n`, arm.arm);
    if (name === 'eval innerText') assert.ok(result.stdout.length >= expected, arm.arm);
    samples?.[arm.arm][name].push(elapsed);
  }
}

function header(chrome, page, arms, rounds) {
  const cpus = os.cpus();
  return [
    '## wasm timing: shipped images against a plain release build',
    '',
    `- runner: ${process.env.RUNNER_NAME || os.hostname()} (${process.env.RUNNER_OS || os.platform()} ${os.arch()}, ${cpus.length} x ${cpus[0]?.model ?? 'cpu'}, ${(os.totalmem() / 2 ** 30).toFixed(1)} GiB)`,
    `- Chrome: ${chrome.product} (${chrome.revision}), node ${process.version}, kernel @ai-ecoverse/slicc-kernel ${rounds.kernel}`,
    `- page: ${page.origin}/ with ${FRAMES} same-origin iframes, ${page.bytes} bytes, ${page.elements} elements in the markup, ${rounds.live} elements live in the top document, innerText ${rounds.text} characters`,
    ...arms.map(
      (arm) =>
        `- ${arm.arm}: ${arm.source}; playwright-cli.wasm ${arm.size} bytes, sha256 ${arm.sha}…, snapshot ${arm.snapshotLines} lines`
    ),
    `- method: one Chrome, one kernel per arm, one tab per arm activated before its turn; ${WARMUP} warm-up rounds discarded, then ${ROUNDS} rounds in the order ${ARMS.join(',')}; wall time of each kernel run in ms`,
    '',
  ].join('\n');
}

test('the timing fixture is deterministic, under 500 kB, with thousands of elements and same-origin frames', () => {
  const main = timingPage();
  assert.equal(main, timingPage());
  const frames = Array.from({ length: FRAMES }, (_, i) => framePage(i + 1));
  const bytes = Buffer.byteLength(main) + frames.reduce((sum, f) => sum + Buffer.byteLength(f), 0);
  const elements = elementCount(main) + frames.reduce((sum, f) => sum + elementCount(f), 0);
  assert.ok(bytes < 500 * 1024, `${bytes} bytes`);
  assert.ok(elements >= 3000, `${elements} elements`);
  for (let i = 1; i <= FRAMES; i++) assert.match(main, new RegExp(`src="/frame/${i}"`));
  assert.doesNotMatch(main + frames.join(''), /(?:src|href)="(?:https?:)?\/\//);
});

test('the timing table reports min, median and max per arm and the ratios of the medians', () => {
  assert.deepEqual(stats([5, 1, 3]), { n: 3, min: 1, median: 3, max: 5 });
  assert.deepEqual(stats([4, 1, 3, 2]), { n: 4, min: 1, median: 2.5, max: 4 });
  const table = timingTable(['snapshot'], ['A', 'B', 'C'], {
    A: { snapshot: [10, 20, 30] },
    B: { snapshot: [20, 40, 60] },
    C: { snapshot: [16, 32, 48] },
  });
  const five = timingTable(['snapshot'], ARMS, {
    A: { snapshot: [10] },
    B: { snapshot: [20] },
    C: { snapshot: [16] },
    D: { snapshot: [16] },
    E: { snapshot: [8] },
  });
  assert.match(
    five,
    /\| command \| B\/A median \| B\/C median \| C\/A median \| D\/C median \| D\/B median \| E\/C median \| E\/B median \| E\/D median \|/
  );
  assert.match(
    five,
    /\| snapshot \| 2\.000 \| 1\.250 \| 1\.600 \| 1\.000 \| 0\.800 \| 0\.500 \| 0\.400 \| 0\.500 \|/
  );
  assert.match(table, /\| snapshot \| A \| 3 \| 10\.0 \| 20\.0 \| 30\.0 \|/);
  assert.match(table, /\| snapshot \| B \| 3 \| 20\.0 \| 40\.0 \| 60\.0 \|/);
  assert.match(table, /\| snapshot \| 2\.000 \| 1\.250 \| 1\.600 \|/);
});

chromeTest(
  'Chrome: the shipped wasm images against a plain release build, timed through the kernel on a large page',
  { timeout: 590000 },
  async (t) => {
    if (scratch.error) throw scratch.error;
    for (const arm of ARMS) assert.ok(images[arm], `arm ${arm} has no image`);
    const page = await site();
    t.after(() => page.close());
    const browser = await launchBrowser();
    t.after(() => browser.close());
    const raw = await rawSocket(browser.wsUrl);
    t.after(() => raw.close());
    const chrome = await raw.send('Browser.getVersion');
    const arms = [];
    for (const name of ARMS) {
      const runner = await kernelRunner(
        images[name].playwright,
        images[name].curlwright,
        browser.wsUrl
      );
      t.after(() => runner.close());
      const cwd = await runner.fresh();
      const opened = checked(
        name,
        'open',
        await runner.playwright(['open', `${page.origin}/`], cwd)
      );
      const targetId = /\[targetId: ([^\]]+)\]/.exec(opened.stdout)?.[1];
      assert.ok(targetId, opened.stdout);
      arms.push({ ...images[name], runner, cwd, targetId });
    }
    const facts = {};
    for (const arm of arms) {
      await raw.send('Target.activateTarget', { targetId: arm.targetId });
      const live = checked(
        arm.arm,
        'count',
        await arm.runner.playwright(['eval', "document.querySelectorAll('*').length"], arm.cwd)
      );
      const text = checked(
        arm.arm,
        'length',
        await arm.runner.playwright(['eval', 'document.body.innerText.length'], arm.cwd)
      );
      facts.live ??= live.stdout.trim();
      facts.text ??= Number(text.stdout.trim());
      assert.equal(live.stdout.trim(), facts.live, arm.arm);
      assert.equal(Number(text.stdout.trim()), facts.text, arm.arm);
    }
    assert.ok(facts.text > 10000, `innerText ${facts.text}`);
    const samples = Object.fromEntries(
      ARMS.map((arm) => [arm, Object.fromEntries(Object.keys(COMMANDS).map((c) => [c, []]))])
    );
    for (let round = 0; round < WARMUP + ROUNDS; round++) {
      progress(
        `${round < WARMUP ? 'warm-up' : 'round'} ${round < WARMUP ? round + 1 : round - WARMUP + 1}`
      );
      for (const arm of arms)
        await iteration(arm, raw, facts.text, round < WARMUP ? undefined : samples);
    }
    for (const arm of ARMS)
      for (const name of Object.keys(COMMANDS)) assert.equal(samples[arm][name].length, ROUNDS);
    const kernel = JSON.parse(
      await readFile(path.join(root, 'node_modules/@ai-ecoverse/slicc-kernel/package.json'), 'utf8')
    ).version;
    const report = `${header(chrome, page, arms, { ...facts, kernel })}${timingTable(Object.keys(COMMANDS), ARMS, samples)}\n`;
    for (const line of report.split('\n')) t.diagnostic(`wasm-timing ${line}`);
    process.stdout.write(`\n${report}\n`);
    if (process.env.GITHUB_STEP_SUMMARY)
      await appendFile(process.env.GITHUB_STEP_SUMMARY, `${report}\n`);
    for (const name of Object.keys(COMMANDS))
      assert.match(report, new RegExp(`\\| ${name} \\| [\\d.]+ \\| [\\d.]+ \\| [\\d.]+ \\|`));
  }
);
