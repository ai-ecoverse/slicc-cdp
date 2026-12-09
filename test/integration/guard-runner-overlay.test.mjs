import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { outcome } from '@ai-ecoverse/slicc-browsers/guard-driver.mjs';
import {
  hunks,
  overlay,
  patchedRunner,
  published,
  replacedUnparseable,
  runnerModule,
  unparseableModule,
  upstream,
} from './runner-overlay.mjs';

const digest = (bytes) => createHash('sha256').update(bytes).digest('hex');
const runnerSource = readFileSync(new URL(runnerModule), 'utf8');
const unparseableSource = readFileSync(new URL(unparseableModule), 'utf8');
const overlayModule = new URL('./runner-overlay.mjs', import.meta.url).href;

test('the installed engine is the published 1.60.2 runner and unparseable probe', () => {
  const pkg = JSON.parse(
    readFileSync(new URL(import.meta.resolve('@ai-ecoverse/slicc-browsers/package.json')), 'utf8')
  );
  assert.equal(pkg.version, published.version);
  assert.equal(digest(runnerSource), published.guardRunner);
  assert.equal(digest(unparseableSource), published.unparseableUrl);
});

test('unparseable-url.mjs is replaced by the whole file from the upstream pull request', () => {
  const replaced = replacedUnparseable(unparseableSource);
  assert.equal(digest(replaced), upstream.unparseableUrl);
  assert.equal(replaced, readFileSync(new URL('./unparseable-url.mjs', import.meta.url), 'utf8'));
  for (const changed of [`${unparseableSource}\n`, unparseableSource.replace('const ', 'let ')])
    assert.throws(
      () => replacedUnparseable(changed),
      /unparseable-url\.mjs is not the published slicc-browsers 1\.60\.2 file/
    );
});

test('guard-runner.mjs gets exactly the two browser_ui hunks and nothing else', () => {
  const patched = patchedRunner(runnerSource);
  assert.equal(digest(patched), overlay.guardRunner);
  assert.equal(
    patched.length - runnerSource.length,
    hunks.reduce((n, [a, b]) => n + b.length - a.length, 0)
  );
  assert.equal(patched.split('async browserUiTarget()').length, 2);
  assert.equal(patched.includes('ContextPremise'), false);
  assert.ok(
    patched.includes(`JSON.stringify(this.vector.observe ?? {}).includes('"type":"browser_ui"')`)
  );
  assert.equal(
    patched.includes("if (!ui) throw new Error('no browser_ui target to use as {browserUi}');"),
    false
  );
  for (const changed of [
    `${runnerSource}\n`,
    runnerSource.replace('const browserUiMs = 5000;', 'const browserUiMs = 5001;'),
  ])
    assert.throws(
      () => patchedRunner(changed),
      /guard-runner\.mjs is not the published slicc-browsers 1\.60\.2 file/
    );
});

const method = hunks[1][1].slice(0, hunks[1][1].indexOf('\n  async replacementUi('));
const Execution = new Function('outcome', 'browserUiMs', `return class { ${method} }`)(
  outcome,
  5000
);

function execution(answers) {
  const sent = [];
  const notes = [];
  const reader = {
    send(cdp, params) {
      sent.push([cdp, params]);
      const next = answers.shift();
      if (!next) return Promise.reject(new Error(`unscripted ${cdp}`));
      assert.equal(cdp, next[0]);
      return next[1] instanceof Error ? Promise.reject(next[1]) : Promise.resolve(next[1]);
    },
  };
  const run = new Execution();
  run.reader = reader;
  run.note = (message) => notes.push(message);
  run.poll = async (predicate, ms) => {
    assert.equal(ms, 5000);
    for (let i = 0; i < 5; i++) if (await predicate()) return true;
    return false;
  };
  return { run, sent, notes };
}

const ui = { targetId: 'ui-1', type: 'browser_ui', url: 'chrome://tab-search.top-chrome/' };
const page = { targetId: 'page-1', type: 'page', url: 'about:blank' };

test('a listed browser_ui target is used without opening anything', async () => {
  const { run, sent, notes } = execution([['Target.getTargets', { targetInfos: [page, ui] }]]);
  assert.deepEqual(await run.browserUiTarget(), ui);
  assert.deepEqual(
    sent.map(([cdp]) => cdp),
    ['Target.getTargets']
  );
  assert.deepEqual(notes, []);
});

test('without a listed browser_ui target the runner opens tab search and uses it', async () => {
  const { run, sent, notes } = execution([
    ['Target.getTargets', { targetInfos: [page] }],
    ['Browser.executeBrowserCommand', {}],
    ['Target.getTargets', { targetInfos: [page] }],
    ['Target.getTargets', { targetInfos: [page, ui] }],
  ]);
  assert.deepEqual(await run.browserUiTarget(), ui);
  assert.deepEqual(sent[1], ['Browser.executeBrowserCommand', { commandId: 'openTabSearch' }]);
  assert.deepEqual(notes, [
    "{browserUi}: none was listed, so the runner opened Chrome's tab search: chrome://tab-search.top-chrome/",
  ]);
});

test('no browser_ui target even after tab search is an error naming the command outcome', async () => {
  const { run } = execution([
    ['Target.getTargets', { targetInfos: [page] }],
    ['Browser.executeBrowserCommand', new Error('Browser command not supported')],
    ...Array.from({ length: 5 }, () => ['Target.getTargets', { targetInfos: [page] }]),
  ]);
  await assert.rejects(run.browserUiTarget(), (error) => {
    assert.equal(error.constructor, Error);
    assert.equal(
      error.message,
      'no browser_ui target to use as {browserUi}, even after Browser.executeBrowserCommand openTabSearch failed: Browser command not supported'
    );
    return true;
  });
});

test('a guard runner cached before the overlay is refused, and one loaded through it is shared', () => {
  const runner = import.meta.resolve('@ai-ecoverse/slicc-browsers/guard-runner');
  const fresh = (body) => {
    const env = { ...process.env };
    delete env.NODE_TEST_CONTEXT;
    const ran = spawnSync(
      process.execPath,
      [
        '--input-type=module',
        '-e',
        `const o = await import(${JSON.stringify(overlayModule)});${body}`,
      ],
      { encoding: 'utf8', env, timeout: 60000 }
    );
    assert.equal(ran.status, 0, ran.stderr);
    return ran.stdout.trim();
  };
  assert.equal(
    fresh(
      `await import(${JSON.stringify(runner)});await o.withRunnerOverlay(() => import(${JSON.stringify(runner)}));try { o.requireOverlay(); console.log('accepted'); } catch (e) { console.log(e.message.includes('without the ${upstream.pull} runner overlay') ? 'refused' : e.message); }`
    ),
    'refused'
  );
  assert.equal(
    fresh(
      `const wrapped = await o.withRunnerOverlay(() => import(${JSON.stringify(runner)}));const plain = await import(${JSON.stringify(runner)});o.requireOverlay();console.log(plain.run === wrapped.run && [...o.overlaidModules].sort().join(' ') === ${JSON.stringify([runnerModule, unparseableModule].sort().join(' '))} ? 'shared' : 'split');`
    ),
    'shared'
  );
});
