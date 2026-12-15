import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, truncateSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { DEFAULT_FILES, LIMIT } from '../../scripts/check-wasm-size.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const script = path.join(root, 'scripts/check-wasm-size.mjs');
const read = (file) => readFileSync(path.join(root, file), 'utf8');
const pkg = JSON.parse(read('package.json'));
const ci = read('.github/workflows/ci.yml');

function sized(dir, name, size) {
  const file = path.join(dir, name);
  writeFileSync(file, '');
  truncateSync(file, size);
  return file;
}

function run(args, cwd = root) {
  return spawnSync(process.execPath, [script, ...args], { cwd, encoding: 'utf8' });
}

test('the limit is the 8 MiB the kernel accepts for a WASI image, and the defaults are the two shipped images', () => {
  assert.equal(LIMIT, 8 * 1024 * 1024);
  assert.deepEqual(DEFAULT_FILES, ['bin/playwright-cli.wasm', 'bin/curlwright.wasm']);
  assert.deepEqual(DEFAULT_FILES, [
    pkg.slicc.commands['playwright-cli'].wasm,
    pkg.slicc.commands.curlwright.wasm,
  ]);
});

test('an image of exactly the limit passes, one byte more fails and names the file', (t) => {
  const dir = mkdtempSync(path.join(tmpdir(), 'slicc-cdp-wasm-size-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const at = sized(dir, 'at.wasm', LIMIT);
  const under = sized(dir, 'under.wasm', 1);
  const over = sized(dir, 'over.wasm', LIMIT + 1);
  const ok = run([at, under]);
  assert.equal(ok.status, 0, ok.stderr);
  assert.match(
    ok.stdout,
    new RegExp(`at\\.wasm is ${LIMIT} bytes, 0 under the ${LIMIT} byte limit`)
  );
  const bad = run([under, over]);
  assert.equal(bad.status, 1);
  assert.match(
    bad.stderr,
    new RegExp(`over\\.wasm is ${LIMIT + 1} bytes, 1 over the ${LIMIT} byte limit`)
  );
});

test('a missing image fails, and without arguments both shipped images are checked', (t) => {
  const dir = mkdtempSync(path.join(tmpdir(), 'slicc-cdp-wasm-size-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const result = run([], dir);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /bin\/playwright-cli\.wasm is missing/);
  assert.match(result.stderr, /bin\/curlwright\.wasm is missing/);
  const help = run(['--help']);
  assert.equal(help.status, 0);
  assert.match(help.stdout, new RegExp(`at most ${LIMIT} bytes`));
});

test('npm publish builds the wasm with the wasm-release profile and checks its size before it packs', () => {
  assert.equal(
    pkg.scripts['build:wasm'],
    'cargo build --locked --profile wasm-release --target wasm32-wasip1 -p slicc-cdp -p curlwright && mkdir -p bin && cp target/wasm32-wasip1/wasm-release/playwright-cli.wasm bin/playwright-cli.wasm && cp target/wasm32-wasip1/wasm-release/curlwright.wasm bin/curlwright.wasm'
  );
  assert.equal(pkg.scripts['check:wasm-size'], 'node scripts/check-wasm-size.mjs');
  assert.equal(pkg.scripts.prepublishOnly, 'npm run build:wasm && npm run check:wasm-size');
});

test('CI lint, which the release job needs, builds the wasm the same way and checks its size', () => {
  const lint = ci.match(/\n {6}lint: \|\n((?: {8}.*\n)+)/)?.[1] ?? '';
  const build = lint.indexOf('\n        npm run build:wasm\n');
  const check = lint.indexOf('\n        npm run check:wasm-size\n');
  assert.ok(build > 0, lint);
  assert.ok(check > build, lint);
});

test('only the wasm build uses the wasm-release profile: native release builds keep the default release profile', () => {
  const manifest = read('Cargo.toml');
  assert.match(
    manifest,
    /\n\[profile\.wasm-release\]\ninherits = "release"\nopt-level = 3\nlto = "fat"\ncodegen-units = 1\nstrip = "symbols"\n$/
  );
  assert.equal(manifest.match(/^\[profile\./gm).length, 1);
  assert.match(ci, /build --locked --release --target "\$TARGET" -p slicc-cdp -p curlwright/);
  assert.match(ci, /cp "target\/\$TARGET\/release\/playwright-cli\$ext"/);
  assert.doesNotMatch(ci, /wasm-release|wasm32-wasip1\/release/);
});
