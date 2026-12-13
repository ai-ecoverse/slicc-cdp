import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, realpathSync, rmSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

export const CRATE = 'slicc-cdp-client';
export const INDEX = 'https://index.crates.io/sl/ic/slicc-cdp-client';

const root = path.resolve(import.meta.dirname, '..');
const sha = /^[0-9a-f]{40}$/;

export function changeRange(name, event) {
  const range =
    name === 'pull_request'
      ? { base: event?.pull_request?.base?.sha, head: event?.pull_request?.head?.sha }
      : name === 'merge_group'
        ? { base: event?.merge_group?.base_sha, head: event?.merge_group?.head_sha }
        : undefined;
  if (range && !(sha.test(range.base ?? '') && sha.test(range.head ?? '')))
    throw new Error(`public-api: the ${name} event has no base and head commit`);
  return range;
}

function run(command, args, options = {}) {
  const result = spawnSync(command, args, {
    encoding: 'utf8',
    maxBuffer: 256 * 1024 * 1024,
    ...options,
  });
  if (result.error) throw result.error;
  if (result.status !== 0)
    throw new Error(`${command} ${args.join(' ')} exited ${result.status}\n${result.stderr ?? ''}`);
  return result.stdout ?? '';
}

export function commitsBetween(base, head, cwd = root) {
  return run('git', ['log', '--format=%H%x00%B%x1e', `${base}..${head}`], { cwd })
    .split('\x1e')
    .map((entry) => entry.replace(/^\n+/, ''))
    .filter(Boolean)
    .map((entry) => {
      const at = entry.indexOf('\0');
      return { hash: entry.slice(0, at), message: entry.slice(at + 1) };
    });
}

export async function releaseType(commits, cwd = root) {
  const config = JSON.parse(readFileSync(path.join(cwd, '.releaserc.json'), 'utf8'));
  const plugin = config.plugins.find(
    (entry) => (Array.isArray(entry) ? entry[0] : entry) === '@semantic-release/commit-analyzer'
  );
  if (!plugin)
    throw new Error('public-api: .releaserc.json has no @semantic-release/commit-analyzer');
  const require = createRequire(path.join(cwd, 'package.json'));
  const release = path.dirname(require.resolve('semantic-release/package.json'));
  const analyzer = createRequire(path.join(release, 'package.json')).resolve(
    '@semantic-release/commit-analyzer'
  );
  const { analyzeCommits } = await import(pathToFileURL(analyzer).href);
  const quiet = { log() {}, warn() {}, error() {}, success() {} };
  const type = await analyzeCommits(Array.isArray(plugin) ? (plugin[1] ?? {}) : {}, {
    commits,
    cwd,
    logger: quiet,
    options: {},
  });
  return type === 'major' ? 'major' : 'minor';
}

export function latestVersion(index) {
  const versions = index
    .split('\n')
    .filter((line) => line.trim())
    .map((line) => JSON.parse(line))
    .filter((entry) => entry.name === CRATE && !entry.yanked && /^\d+\.\d+\.\d+$/.test(entry.vers))
    .map((entry) => entry.vers.split('.').map(Number));
  versions.sort((a, b) => a[0] - b[0] || a[1] - b[1] || a[2] - b[2]);
  const latest = versions.at(-1);
  if (!latest) throw new Error(`public-api: crates.io lists no release of ${CRATE}`);
  return latest.join('.');
}

async function published() {
  let failure;
  for (let attempt = 0; attempt < 3; attempt += 1) {
    try {
      const response = await fetch(INDEX, {
        headers: { 'user-agent': 'slicc-cdp public-api check' },
      });
      if (response.ok) return latestVersion(await response.text());
      failure = new Error(`public-api: ${INDEX} answered ${response.status}`);
    } catch (error) {
      failure = error;
    }
    await new Promise((resolve) => setTimeout(resolve, 2000 * (attempt + 1)));
  }
  throw failure;
}

function fetchRange({ base, head }, env) {
  const shallow = run('git', ['rev-parse', '--is-shallow-repository'], { cwd: root, env }).trim();
  run(
    'git',
    [
      'fetch',
      '--no-tags',
      '--quiet',
      '--filter=tree:0',
      ...(shallow === 'true' ? ['--unshallow'] : []),
      'origin',
      base,
      head,
    ],
    { cwd: root, env }
  );
}

async function main() {
  const name = process.env.GITHUB_EVENT_NAME ?? '';
  const event = process.env.GITHUB_EVENT_PATH
    ? JSON.parse(readFileSync(process.env.GITHUB_EVENT_PATH, 'utf8'))
    : undefined;
  const range = changeRange(name, event);
  if (!range) {
    console.log(
      `public-api: SKIP ${CRATE} on ${name || 'no GitHub event'}: the check runs on pull requests and in the merge queue`
    );
    return 0;
  }
  const version = process.env.SEMVER_CHECKS ?? '';
  if (!/^\d+\.\d+\.\d+$/.test(version))
    throw new Error('public-api: set SEMVER_CHECKS to the cargo-semver-checks version');
  const env = {
    ...process.env,
    PATH: `${process.env.HOME}/.cargo/bin${path.delimiter}${process.env.PATH}`,
  };
  fetchRange(range, env);
  const commits = commitsBetween(range.base, range.head);
  const type = await releaseType(commits);
  const baseline = await published();
  const toolchain = readFileSync(path.join(root, 'rust-toolchain.toml'), 'utf8').match(
    /^channel = "([^"]+)"$/m
  )?.[1];
  if (!toolchain) throw new Error('public-api: rust-toolchain.toml has no channel');
  run('rustup', ['toolchain', 'install', toolchain, '--profile', 'minimal'], { cwd: root, env });
  const tools = mkdtempSync(path.join(process.env.RUNNER_TEMP || tmpdir(), 'cargo-semver-checks-'));
  try {
    const install = spawnSync(
      'cargo',
      [
        'install',
        '--locked',
        '--quiet',
        'cargo-semver-checks',
        '--version',
        version,
        '--root',
        tools,
      ],
      { cwd: root, env, stdio: 'inherit' }
    );
    if (install.status !== 0)
      throw new Error(`public-api: cargo install cargo-semver-checks ${version} failed`);
    console.log(
      `public-api: checking ${CRATE} against ${baseline} on crates.io as a ${type} release, from ${commits.length} commits in ${range.base.slice(0, 12)}..${range.head.slice(0, 12)}`
    );
    const checked = spawnSync(
      path.join(tools, 'bin', 'cargo-semver-checks'),
      ['semver-checks', '-p', CRATE, '--baseline-version', baseline, '--release-type', type],
      { cwd: root, env, stdio: 'inherit' }
    );
    if (checked.status === 0) {
      console.log(
        `public-api: PASS ${CRATE} keeps the public API of ${baseline} for a ${type} release`
      );
      return 0;
    }
    console.log(
      `::error title=Public API::${CRATE} breaks the public API of ${baseline}. Keep the old items, or declare the break with a BREAKING CHANGE: footer so the release is a major one`
    );
    console.log(`public-api: FAIL ${CRATE} against ${baseline} as a ${type} release`);
    return 1;
  } finally {
    rmSync(tools, { recursive: true, force: true });
  }
}

const invoked = (() => {
  try {
    return realpathSync(process.argv[1]) === realpathSync(import.meta.filename);
  } catch {
    return false;
  }
})();

if (invoked) process.exitCode = await main();
