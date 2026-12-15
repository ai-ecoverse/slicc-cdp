import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  CRATE,
  changeRange,
  commitsBetween,
  INDEX,
  latestVersion,
  releaseType,
} from '../../scripts/public-api.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const script = path.join(root, 'scripts/public-api.mjs');
const ci = readFileSync(path.join(root, '.github/workflows/ci.yml'), 'utf8');
const lint = ci.match(/\n {6}lint: \|\n((?: {8}.*\n)+)/)?.[1] ?? '';
const commits = (...messages) => messages.map((message, at) => ({ hash: `${at}`, message }));

test('the lint input runs the repo lint, the public API check at a pinned cargo-semver-checks, then the wasm build and its size check', () => {
  assert.equal(
    lint,
    [
      '        npm run lint',
      '        # renovate: datasource=crate depName=cargo-semver-checks',
      '        SEMVER_CHECKS=0.52.0 node scripts/public-api.mjs',
      '        export PATH="$HOME/.cargo/bin:$PATH"',
      '        rustup toolchain install',
      '        npm run build:wasm',
      '        npm run check:wasm-size',
      '',
    ].join('\n')
  );
  assert.equal(ci.match(/\n {6}lint: /g).length, 1);
  const preset = JSON.parse(
    readFileSync(path.join(root, 'node_modules/@ai-ecoverse/slicc-shared-web/default.json'), 'utf8')
  );
  const manager = preset.customManagers.find((entry) =>
    entry.managerFilePatterns.some((pattern) => pattern.includes('workflows'))
  );
  const found = new RegExp(manager.matchStrings[0]).exec(lint);
  assert.equal(found?.groups.datasource, 'crate');
  assert.equal(found?.groups.depName, 'cargo-semver-checks');
  assert.equal(found?.groups.currentValue, '0.52.0');
});

test('the check covers the commits of a pull request or a merge group, and skips anything else', () => {
  const base = 'a'.repeat(40);
  const head = 'b'.repeat(40);
  assert.deepEqual(
    changeRange('pull_request', { pull_request: { base: { sha: base }, head: { sha: head } } }),
    { base, head }
  );
  assert.deepEqual(
    changeRange('merge_group', { merge_group: { base_sha: base, head_sha: head } }),
    {
      base,
      head,
    }
  );
  assert.equal(changeRange('push', { after: head }), undefined);
  assert.equal(changeRange('', undefined), undefined);
  assert.throws(
    () => changeRange('merge_group', { merge_group: { base_sha: base } }),
    /no base and head/
  );
  assert.throws(
    () =>
      changeRange('pull_request', { pull_request: { base: { sha: 'main' }, head: { sha: head } } }),
    /no base and head/
  );
});

test('the release type is major only for a commit semantic-release reads as breaking: a BREAKING CHANGE: footer, not ! or BREAKING CHANGES:', async () => {
  assert.equal(await releaseType(commits()), 'minor');
  assert.equal(await releaseType(commits('fix(cdp-client): restore an item')), 'minor');
  assert.equal(await releaseType(commits('feat: add an item', 'chore: tidy')), 'minor');
  assert.equal(await releaseType(commits('feat!: drop an item')), 'minor');
  assert.equal(
    await releaseType(
      commits('refactor: drop an item\n\nBREAKING CHANGE: describe takes one argument')
    ),
    'major'
  );
  assert.equal(
    await releaseType(
      commits('fix(sliccy-browser): x\n\nBREAKING CHANGE: the browser package changed')
    ),
    'minor'
  );
  assert.equal(
    await releaseType(
      commits('docs: say so', 'fix: drop an item\n\nBREAKING CHANGE: describe takes one argument')
    ),
    'major'
  );
  assert.equal(
    await releaseType(
      commits('feat: drop an item\n\nBREAKING CHANGES: announce takes one argument')
    ),
    'minor'
  );
});

test('the commits come from git log between the two commits, with their whole messages', () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'slicc-public-api-'));
  try {
    const git = (...args) => {
      const result = spawnSync(
        'git',
        [
          '-c',
          'user.name=t',
          '-c',
          'user.email=t@example.com',
          '-c',
          'commit.gpgsign=false',
          ...args,
        ],
        { cwd: dir, encoding: 'utf8', input: '' }
      );
      assert.equal(result.status, 0, result.stderr);
      return result.stdout.trim();
    };
    git('init', '-q');
    const tree = git('mktree');
    const make = (message, parent) =>
      git('commit-tree', tree, ...(parent ? ['-p', parent] : []), '-m', message);
    const base = make('chore: base');
    const middle = make('fix: one\n\nBREAKING CHANGE: two\n\nthree', base);
    const head = make('feat: four', middle);
    const found = commitsBetween(base, head, dir);
    assert.deepEqual(
      found.map((commit) => commit.message.trim()),
      ['feat: four', 'fix: one\n\nBREAKING CHANGE: two\n\nthree']
    );
    assert.deepEqual(
      found.map((commit) => commit.hash),
      [head, middle]
    );
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('the baseline is the highest release of the crate on crates.io that is not yanked', () => {
  assert.equal(INDEX, `https://index.crates.io/sl/ic/${CRATE}`);
  const line = (vers, yanked = false, name = CRATE) => JSON.stringify({ name, vers, yanked });
  assert.equal(
    latestVersion(
      [
        line('2.9.1'),
        line('2.16.0'),
        line('2.10.0'),
        line('2.17.0', true),
        line('3.0.0-rc.1'),
        line('9.0.0', false, 'other'),
        '',
      ].join('\n')
    ),
    '2.16.0'
  );
  assert.throws(() => latestVersion(line('1.0.0', true)), /no release/);
});

test('on a push, or without a GitHub event, the check skips before it fetches or builds anything', () => {
  for (const name of ['push', '']) {
    const env = { ...process.env, GITHUB_EVENT_NAME: name, SEMVER_CHECKS: '' };
    delete env.GITHUB_EVENT_PATH;
    const result = spawnSync(process.execPath, [script], { cwd: root, encoding: 'utf8', env });
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /^public-api: SKIP slicc-cdp-client on /);
  }
});
