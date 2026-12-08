import assert from 'node:assert/strict';
import test from 'node:test';
import { LAUNCH_FLAGS, launchArgs } from '../../src/browser.js';

test('launchArgs accepts input before the first frame in every mode', () => {
  assert.ok(LAUNCH_FLAGS.includes('--allow-pre-commit-input'));
  for (const headless of [true, false]) {
    for (const sandbox of [true, false]) {
      const args = launchArgs({ userDataDir: '/tmp/profile', headless, sandbox });
      assert.equal(args.filter((arg) => arg === '--allow-pre-commit-input').length, 1);
      assert.equal(args.includes('--headless'), headless);
      assert.equal(args.at(-1), 'about:blank');
    }
  }
});
