import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';

const root = path.resolve(import.meta.dirname, '../..');
const script = path.join(root, '.bb-env-setup.sh');
const lock = '{"name":"x","lockfileVersion":3,"packages":{}}\n';

function which(tool) {
  return execFileSync('sh', ['-c', `command -v ${tool}`], { encoding: 'utf8' }).trim();
}

const stubs = {
  mktemp: `[ -z "\${STUB_MKTEMP_FAIL:-}" ] || exit 1; exec ${which('mktemp')} "$@"`,
  rm: `echo "rm $*" >>"$STUB_LOG"; exec ${which('rm')} "$@"`,
  uname: 'echo "${STUB_UNAME:-Darwin}"',
  stat: 'case "$3" in ${STUB_OTHER_DEV:-/nowhere/}) echo 2 ;; *) echo 1 ;; esac',
  df: 'echo "Filesystem 512-blocks Used Available Capacity Mounted on"; echo "/dev/disk1 1 1 1 1% /stub volume"',
  mount: [
    'echo "/dev/disk2 on /stub (apfs, local, journaled)"',
    'echo "/dev/disk1 on /stub volume (${STUB_FS:-apfs}, local, journaled)"',
  ].join('\n'),
  cp: [
    'echo "cp $*" >>"$STUB_LOG"',
    'if [ -n "${STUB_CP_FAIL:-}" ]; then mkdir -p "$4"; touch "$4/partial"; echo "cp: clonefile failed" >&2; exit 1; fi',
    `exec ${which('cp')} -R "$3" "$4"`,
  ].join('\n'),
  npm: [
    'echo "npm $*" >>"$STUB_LOG"',
    'case "$1" in',
    '  install) echo "rewritten" >>package-lock.json; touch node_modules/.installed ;;',
    '  ci) mkdir -p node_modules; touch node_modules/.from-ci ;;',
    'esac',
    'case " ${STUB_NPM_FAIL:-} " in *" $1 "*) echo "npm error lifecycle script failed"; exit 1 ;; esac',
  ].join('\n'),
};

function cleanEnv(extra = {}) {
  const env = {};
  for (const [key, value] of Object.entries(process.env)) {
    if (
      key === 'CI' ||
      key === 'NODE_ENV' ||
      key.startsWith('BB_') ||
      key.startsWith('GIT_') ||
      key.startsWith('STUB_')
    )
      continue;
    env[key] = value;
  }
  return { ...env, ...extra };
}

function git(cwd, ...args) {
  return execFileSync(
    'git',
    ['-c', 'user.name=t', '-c', 'user.email=t@t', '-c', 'init.defaultBranch=main', ...args],
    { cwd, encoding: 'utf8', env: cleanEnv() }
  );
}

function install(checkout, tag, { finished = true } = {}) {
  mkdirSync(path.join(checkout, 'node_modules/dep'), { recursive: true });
  writeFileSync(path.join(checkout, 'node_modules/dep/index.js'), `${tag}\n`);
  if (finished) writeFileSync(path.join(checkout, 'node_modules/.package-lock.json'), lock);
}

function setup(
  t,
  {
    mainModules = true,
    mainUnfinished = false,
    mainLock = lock,
    worktreeLock = lock,
    others = [],
    from = 'wt',
  } = {}
) {
  const dir = realpathSync(mkdtempSync(path.join(tmpdir(), 'bb env setup-')));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const main = path.join(dir, 'main');
  const worktree = path.join(dir, 'wt');
  const bin = path.join(dir, 'bin');
  mkdirSync(main);
  writeFileSync(path.join(main, 'package-lock.json'), lock);
  git(main, 'init', '-q');
  git(main, 'add', 'package-lock.json');
  git(main, 'commit', '-q', '-m', 'init');
  git(main, 'worktree', 'add', '-q', '--detach', worktree);
  if (mainModules || mainUnfinished) install(main, 'main', { finished: !mainUnfinished });
  if (mainLock !== lock) writeFileSync(path.join(main, 'package-lock.json'), mainLock);
  if (worktreeLock !== lock) writeFileSync(path.join(worktree, 'package-lock.json'), worktreeLock);
  const paths = {};
  for (const { name, lock: otherLock = lock, finished = true } of others) {
    const other = path.join(dir, `other ${name}`);
    git(main, 'worktree', 'add', '-q', '--detach', other);
    install(other, name, { finished });
    if (otherLock !== lock) writeFileSync(path.join(other, 'package-lock.json'), otherLock);
    paths[name] = other;
  }
  mkdirSync(bin);
  for (const [name, body] of Object.entries(stubs)) {
    writeFileSync(path.join(bin, name), `#!/bin/sh\n${body}\n`);
    chmodSync(path.join(bin, name), 0o755);
  }
  const log = path.join(dir, 'calls.log');
  writeFileSync(log, '');
  const cwd = from === 'main' ? main : worktree;
  const run = (extra = {}) => {
    const result = spawnSync('bash', [script], {
      cwd,
      encoding: 'utf8',
      env: cleanEnv({
        PATH: `${bin}${path.delimiter}${process.env.PATH}`,
        STUB_LOG: log,
        ...extra,
      }),
    });
    const lines = readFileSync(log, 'utf8').trim().split('\n').filter(Boolean);
    return {
      ...result,
      calls: lines.filter((line) => !line.startsWith('rm ')),
      removals: lines.filter((line) => line.startsWith('rm ')),
    };
  };
  return { dir, main, worktree, paths, run };
}

const cloned = (source) => [
  `cp -c -R ${source}/node_modules node_modules`,
  'npm install --prefer-offline --no-audit --no-fund',
];

test('.bb-env-setup.sh clones the main checkout node_modules on APFS and keeps the tracked lockfile', (t) => {
  const { main, worktree, run } = setup(t);
  const result = run();
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stderr, `.bb-env-setup.sh: cloned node_modules from ${main}\n`);
  assert.equal(result.stdout, '');
  assert.deepEqual(result.calls, cloned(main));
  assert.equal(readFileSync(path.join(worktree, 'node_modules/dep/index.js'), 'utf8'), 'main\n');
  assert.ok(existsSync(path.join(worktree, 'node_modules/.installed')));
  assert.equal(readFileSync(path.join(worktree, 'package-lock.json'), 'utf8'), lock);
  assert.equal(git(worktree, 'status', '--porcelain', '--', 'package-lock.json'), '');
});

for (const [what, options, env] of [
  ['off macOS', {}, { STUB_UNAME: 'Linux' }],
  ['on a volume that is not APFS', {}, { STUB_FS: 'hfs' }],
  ['when the main checkout is on another volume', {}, { STUB_OTHER_DEV: '*/main' }],
  ['when the lockfiles differ', { worktreeLock: `${lock} ` }, {}],
  ['when the main checkout has no node_modules', { mainModules: false }, {}],
  [
    'when the main checkout install is unfinished',
    { mainModules: false, mainUnfinished: true },
    {},
  ],
  [
    'when no checkout has a matching lockfile',
    { mainLock: `${lock} `, others: [{ name: 'b', lock: `${lock}  ` }] },
    {},
  ],
]) {
  test(`.bb-env-setup.sh runs npm ci and does not clone ${what}`, (t) => {
    const { worktree, run } = setup(t, options);
    const result = run(env);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stderr, '');
    assert.deepEqual(result.calls, ['npm ci --no-audit --no-fund']);
    assert.ok(existsSync(path.join(worktree, 'node_modules/.from-ci')));
  });
}

test('.bb-env-setup.sh clones from another worktree when the main checkout lockfile differs', (t) => {
  const { worktree, paths, run } = setup(t, {
    mainLock: `${lock} `,
    others: [{ name: 'a', lock: `${lock} ` }, { name: 'b' }, { name: 'c' }],
  });
  const result = run();
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stderr, `.bb-env-setup.sh: cloned node_modules from ${paths.b}\n`);
  assert.deepEqual(result.calls, cloned(paths.b));
  assert.equal(readFileSync(path.join(worktree, 'node_modules/dep/index.js'), 'utf8'), 'b\n');
  assert.equal(readFileSync(path.join(worktree, 'package-lock.json'), 'utf8'), lock);
});

test('.bb-env-setup.sh skips a matching worktree whose install is unfinished', (t) => {
  const { paths, run } = setup(t, {
    mainModules: false,
    others: [{ name: 'a', finished: false }, { name: 'b' }],
  });
  const result = run();
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.calls, cloned(paths.b));
});

test('.bb-env-setup.sh skips a matching worktree on another device', (t) => {
  const { paths, run } = setup(t, { mainModules: false, others: [{ name: 'a' }, { name: 'b' }] });
  const result = run({ STUB_OTHER_DEV: '*/other a' });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.calls, cloned(paths.b));
});

test('.bb-env-setup.sh never uses the current checkout as its own source', (t) => {
  const { main, paths, run } = setup(t, {
    mainModules: false,
    from: 'main',
    others: [{ name: 'a' }],
  });
  const result = run();
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.calls, cloned(paths.a));
  assert.ok(!result.calls.some((call) => call.includes(`${main}/node_modules`)));
  rmSync(path.join(main, 'node_modules'), { recursive: true, force: true });
  rmSync(path.join(paths.a, 'node_modules'), { recursive: true, force: true });
  const alone = run();
  assert.equal(alone.status, 0, alone.stderr);
  assert.deepEqual(alone.calls.slice(2), ['npm ci --no-audit --no-fund']);
});

test('.bb-env-setup.sh does not clone over an existing node_modules', (t) => {
  const { worktree, run } = setup(t);
  mkdirSync(path.join(worktree, 'node_modules'));
  writeFileSync(path.join(worktree, 'node_modules/own'), '');
  const result = run();
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.calls, ['npm ci --no-audit --no-fund']);
  assert.ok(existsSync(path.join(worktree, 'node_modules/own')));
});

test('.bb-env-setup.sh does not clone through a node_modules symlink', (t) => {
  const { worktree, run } = setup(t);
  symlinkSync(path.join(worktree, 'missing'), path.join(worktree, 'node_modules'));
  const result = run();
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.calls, ['npm ci --no-audit --no-fund']);
});

test('.bb-env-setup.sh removes a failed clone and falls back to npm ci', (t) => {
  const { worktree, run } = setup(t);
  const result = run({ STUB_CP_FAIL: '1' });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stderr, /'cp -c -R .+ node_modules' failed:\ncp: clonefile failed\n/);
  assert.match(result.stderr, /clone failed, falling back to npm ci/);
  assert.equal(result.calls.length, 2);
  assert.match(result.calls[0], /^cp -c -R /);
  assert.equal(result.calls[1], 'npm ci --no-audit --no-fund');
  assert.ok(!existsSync(path.join(worktree, 'node_modules/partial')));
  assert.ok(existsSync(path.join(worktree, 'node_modules/.from-ci')));
});

test('.bb-env-setup.sh keeps the clone, restores the lockfile and exits 0 when npm install fails', (t) => {
  const { worktree, run } = setup(t);
  const result = run({ STUB_NPM_FAIL: 'install' });
  assert.equal(result.status, 0, result.stderr);
  assert.match(
    result.stderr,
    /'npm install --prefer-offline --no-audit --no-fund' failed:\nnpm error lifecycle script failed\n/
  );
  assert.match(
    result.stderr,
    /kept the node_modules cloned from .+\/main; run npm install by hand/
  );
  assert.equal(result.calls.filter((call) => call.startsWith('npm ci')).length, 0);
  assert.equal(readFileSync(path.join(worktree, 'node_modules/dep/index.js'), 'utf8'), 'main\n');
  assert.equal(readFileSync(path.join(worktree, 'package-lock.json'), 'utf8'), lock);
  assert.equal(git(worktree, 'status', '--porcelain', '--', 'package-lock.json'), '');
});

test('.bb-env-setup.sh exits 0 when npm ci fails', (t) => {
  const { run } = setup(t, { mainModules: false });
  const result = run({ STUB_NPM_FAIL: 'ci' });
  assert.equal(result.status, 0, result.stderr);
  assert.match(
    result.stderr,
    /'npm ci --no-audit --no-fund' failed:\nnpm error lifecycle script failed\n/
  );
  assert.match(result.stderr, /npm ci failed; run it by hand/);
});

test('.bb-env-setup.sh still installs, and removes no file it did not create, when mktemp fails', (t) => {
  const { worktree, run } = setup(t);
  const result = run({ STUB_MKTEMP_FAIL: '1', STUB_NPM_FAIL: 'install' });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stderr, /'npm install --prefer-offline --no-audit --no-fund' failed:\n/);
  assert.deepEqual(result.removals, []);
  assert.ok(existsSync(path.join(worktree, 'node_modules/.installed')));
});

test('.bb-env-setup.sh exits 0 without npm', (t) => {
  const { worktree } = setup(t);
  const empty = mkdtempSync(path.join(tmpdir(), 'bb-env-setup-path-'));
  t.after(() => rmSync(empty, { recursive: true, force: true }));
  const result = spawnSync(which('bash'), [script], {
    cwd: worktree,
    encoding: 'utf8',
    env: cleanEnv({ PATH: empty }),
  });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stderr, /npm not found, skipping install/);
  assert.ok(!existsSync(path.join(worktree, 'node_modules')));
});

test('.bb-env-setup.sh installs nothing under CI', (t) => {
  const { worktree, run } = setup(t);
  const result = run({ CI: 'true' });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stderr, '');
  assert.deepEqual(result.calls, []);
  assert.ok(!existsSync(path.join(worktree, 'node_modules')));
});

test('.bb-env-setup.sh is neither shipped in the package nor run by an npm script or workflow', () => {
  const pkg = JSON.parse(readFileSync(path.join(root, 'package.json'), 'utf8'));
  assert.ok(!pkg.files.some((entry) => entry.includes('bb-env') || entry === '.'));
  assert.ok(!Object.values(pkg.scripts).some((command) => command.includes('bb-env')));
  const workflow = readFileSync(path.join(root, '.github/workflows/ci.yml'), 'utf8');
  assert.ok(!workflow.includes('bb-env'));
  const packed = execFileSync('npm', ['pack', '--dry-run', '--json', '--ignore-scripts'], {
    cwd: root,
    encoding: 'utf8',
    env: cleanEnv(),
  });
  const parsed = JSON.parse(packed.slice(packed.search(/^[[{]/m)));
  const [{ files }] = Array.isArray(parsed) ? parsed : Object.values(parsed).flat();
  const shipped = files.map((file) => file.path);
  assert.ok(shipped.includes('src/index.js'), shipped.join('\n'));
  assert.ok(!shipped.some((file) => file.includes('bb-env')), shipped.join('\n'));
});
