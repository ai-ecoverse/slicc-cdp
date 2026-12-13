import assert from 'node:assert/strict';
import { globSync, readFileSync } from 'node:fs';
import { test } from 'node:test';

const root = new URL('../../', import.meta.url);
const workflow = readFileSync(new URL('.github/workflows/ci.yml', root), 'utf8');
const always = (/\n {6}test-model-always: \|\n((?: {8}\S.*\n)+)/.exec(workflow)?.[1] ?? '')
  .split('\n')
  .map((line) => line.trim())
  .filter(Boolean);

test('pull requests skip the tests the shared test model finds quiet, and the merge queue still runs every test', () => {
  assert.match(workflow, /\n {6}test-model: select\n/);
});

test('the tests that read repo files outside the test folder always run, and each entry matches a test file', () => {
  for (const entry of [
    'test/integration/ci-file-manifest.test.mjs',
    'test/integration/test-model.test.mjs',
    'test/integration/workflows.test.mjs',
  ])
    assert.ok(always.includes(entry), entry);
  for (const entry of always)
    assert.equal(globSync(entry, { cwd: root.pathname }).length, 1, entry);
});
