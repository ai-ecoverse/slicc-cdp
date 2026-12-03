import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { EventEmitter } from 'node:events';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, open, readFile, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import net from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, test } from 'node:test';
import tls from 'node:tls';

const blocked = [];
const realConnect = net.Socket.prototype.connect;
const realNetConnect = net.connect;
const realTlsConnect = tls.connect;
globalThis.fetch = async (url) => {
  blocked.push(`fetch ${url}`);
  throw new Error(`blocked fetch ${url}`);
};
net.Socket.prototype.connect = function blockedConnect(...args) {
  blocked.push(`connect ${JSON.stringify(args[0])}`);
  throw new Error('blocked socket connect');
};
net.connect = net.createConnection = (...args) => {
  blocked.push(`net.connect ${JSON.stringify(args[0])}`);
  throw new Error('blocked net connect');
};
tls.connect = (...args) => {
  blocked.push(`tls.connect ${JSON.stringify(args[0])}`);
  throw new Error('blocked tls connect');
};
delete process.env.SLICC_CDP_URL;

const { resolveCdpEndpoint, resolveSliccCommand, sliccSearchDirs } = await import(
  '../../packages/sliccy-browser/src/discover.js'
);
await import('./watchdog.mjs');

const scratch = await mkdtemp(path.join(tmpdir(), 'sliccy-npm-shim-'));
after(async () => {
  net.Socket.prototype.connect = realConnect;
  net.connect = net.createConnection = realNetConnect;
  tls.connect = realTlsConnect;
  await rm(scratch, { recursive: true, force: true });
  process.stderr.write(
    `blocked fetch, socket, fallback and child attempts: ${blocked.length}${blocked.map((line) => `\n  ${line}`).join('')}\n`
  );
  assert.deepEqual(blocked, []);
});

const DISCOVER = new URL('../../packages/sliccy-browser/src/discover.js', import.meta.url).href;
const WINDOWS = process.platform === 'win32';
const GLOBAL_SHIM =
  '@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST "%dp0%\\node.exe" (\r\n  SET "_prog=%dp0%\\node.exe"\r\n) ELSE (\r\n  SET "_prog=node"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\\node_modules\\@ai-ecoverse\\slicc\\bin\\slicc.js" %*\r\n';
const BIN_SHIM = GLOBAL_SHIM.replace(
  '"%dp0%\\node_modules\\@ai-ecoverse',
  '"%dp0%\\..\\@ai-ecoverse'
);
const PNPM_SHIM =
  '@SETLOCAL\r\n@IF EXIST "%~dp0\\node.exe" (\r\n  "%~dp0\\node.exe"  "%~dp0\\node_modules\\@ai-ecoverse\\slicc\\bin\\slicc.js" %*\r\n) ELSE (\r\n  @SET PATHEXT=%PATHEXT:;.JS;=;%\r\n  node  "%~dp0\\node_modules\\@ai-ecoverse\\slicc\\bin\\slicc.js" %*\r\n)\r\n';
const NOT_THE_SHIM = { ok: false, reason: 'slicc.cmd is not the npm shim of @ai-ecoverse/slicc' };
const NOT_ON_PATH = { ok: false, reason: 'slicc not on PATH' };

async function dir(...parts) {
  const target = path.join(scratch, ...parts);
  await mkdir(target, { recursive: true });
  return target;
}

async function file(target, body = '') {
  await mkdir(path.dirname(target), { recursive: true });
  await writeFile(target, body);
  return target;
}

function script(root, name = 'slicc') {
  return path.join(root, 'node_modules', '@ai-ecoverse', name, 'bin', 'slicc.js');
}

async function prefix(name, shim = GLOBAL_SHIM) {
  const root = await dir(name);
  await file(path.join(root, 'slicc.cmd'), shim);
  await file(script(root));
  return root;
}

function windows(...dirs) {
  return { env: { PATH: dirs.join(path.delimiter) }, platform: 'win32' };
}

function listing(port) {
  return JSON.stringify({
    schema: 1,
    entries: [
      {
        id: `cdp:127.0.0.1:${port}`,
        kind: 'endpoint',
        tier: 1,
        endpoint: {
          cdp: `http://127.0.0.1:${port}`,
          webSocketDebuggerUrl: `ws://127.0.0.1:${port}/devtools/browser/${port}`,
          sevenOpen: true,
        },
      },
    ],
  });
}

function recordingSpawn(stdout) {
  const calls = [];
  const spawn = (command, args, options) => {
    calls.push({ command, args, shell: options.shell, windowsHide: options.windowsHide });
    const child = new EventEmitter();
    child.stdout = new EventEmitter();
    child.kill = () => undefined;
    queueMicrotask(() => {
      child.stdout.emit('data', Buffer.from(stdout));
      child.emit('close', 0);
    });
    return child;
  };
  return { calls, spawn };
}

function refusingFetch() {
  const seen = [];
  const fetch = async (url) => {
    seen.push(String(url));
    blocked.push(`fallback fetch ${url}`);
    throw new Error(`unexpected fetch ${url}`);
  };
  return { seen, fetch };
}

const CHILD = [
  'const blocked = [];',
  'const { default: net } = await import("node:net");',
  'const { default: tls } = await import("node:tls");',
  'const { default: childProcess } = await import("node:child_process");',
  'const { syncBuiltinESMExports } = await import("node:module");',
  'const trap = (name) => (...args) => {',
  '  blocked.push(name + " " + JSON.stringify(args[0]));',
  '  throw new Error("blocked " + name);',
  '};',
  'globalThis.fetch = async (url) => trap("fetch")(String(url));',
  'net.Socket.prototype.connect = trap("connect");',
  'net.connect = net.createConnection = trap("net.connect");',
  'tls.connect = trap("tls.connect");',
  'for (const name of ["spawn", "spawnSync", "execFile", "execFileSync", "exec", "execSync", "fork"]) childProcess[name] = trap(name);',
  'syncBuiltinESMExports();',
  'delete process.env.SLICC_CDP_URL;',
  'const [url, value, probes] = process.argv.slice(1);',
  'const { existsSync } = await import("node:fs");',
  'const { resolveSliccCommand } = await import(url);',
  'const reachable = JSON.parse(probes).map((probe) => existsSync(probe));',
  'const result = await resolveSliccCommand({ env: { PATH: value }, platform: "win32" });',
  'process.stdout.write(JSON.stringify({ blocked, reachable, result }));',
].join('\n');

function resolvedIn(cwd, value, probes) {
  const run = spawnSync(
    process.execPath,
    ['--input-type=module', '-e', CHILD, DISCOVER, value, JSON.stringify(probes)],
    { cwd, encoding: 'utf8' }
  );
  assert.equal(run.status, 0, run.stderr);
  const { blocked: refused, ...seen } = JSON.parse(run.stdout);
  blocked.push(...refused.map((line) => `lookup child ${line}`));
  assert.deepEqual(refused, []);
  return seen;
}

function npmRoot() {
  const execDir = path.dirname(process.execPath);
  return [
    process.env.npm_execpath && path.resolve(process.env.npm_execpath, '..', '..'),
    path.join(execDir, 'node_modules', 'npm'),
    path.join(execDir, '..', 'lib', 'node_modules', 'npm'),
  ].find(
    (root) => root && existsSync(path.join(root, 'node_modules', 'bin-links', 'package.json'))
  );
}

test('on Windows the npm shim of @ai-ecoverse/slicc runs its bin/slicc.js with node.exe and fixed args, without a shell', async () => {
  const empty = await dir('t1-empty');
  const root = await prefix('t1-prefix');
  const nodes = await dir('t1-nodes');
  const node = await file(path.join(nodes, 'node.exe'));
  const { calls, spawn } = recordingSpawn(listing(9401));
  const { seen, fetch } = refusingFetch();
  const result = await resolveCdpEndpoint({
    ...windows(empty, root, nodes),
    spawn,
    fetch,
    profileRoots: [],
  });
  assert.equal(result.url, 'ws://127.0.0.1:9401/devtools/browser/9401');
  assert.deepEqual(result.tried, [
    'SLICC_CDP_URL: not set',
    'slicc browsers --json: chose a loopback endpoint',
  ]);
  assert.deepEqual(calls, [
    {
      command: node,
      args: [script(root), 'browsers', '--json'],
      shell: false,
      windowsHide: true,
    },
  ]);
  assert.deepEqual(seen, []);

  assert.deepEqual(
    await resolveSliccCommand({
      env: { Path: empty, PATH: [root, nodes].join(path.delimiter) },
      platform: 'win32',
    }),
    { ok: true, command: node, args: [script(root)] }
  );
  assert.deepEqual(
    await resolveSliccCommand({
      env: { Path: [root, nodes].join(path.delimiter) },
      platform: 'win32',
    }),
    { ok: true, command: node, args: [script(root)] }
  );
  const beside = await file(path.join(root, 'node.exe'));
  assert.deepEqual(await resolveSliccCommand(windows(root, nodes)), {
    ok: true,
    command: beside,
    args: [script(root)],
  });
  assert.deepEqual(await resolveSliccCommand(windows(nodes, empty, root)), {
    ok: true,
    command: beside,
    args: [script(root)],
  });

  const project = await dir('t1-project');
  const bin = await dir('t1-project', 'node_modules', '.bin');
  await file(path.join(bin, 'slicc.cmd'), BIN_SHIM);
  await file(script(project));
  assert.deepEqual(await resolveSliccCommand(windows(bin, empty, nodes)), {
    ok: true,
    command: node,
    args: [script(project)],
  });
});

test('on Windows slicc.exe runs by its absolute path, and the first PATH directory holding slicc.exe or slicc.cmd decides', async () => {
  const both = await prefix('t2-both');
  const exe = await file(path.join(both, 'slicc.exe'));
  await file(path.join(both, 'node.exe'));
  assert.deepEqual(await resolveSliccCommand(windows(both)), { ok: true, command: exe, args: [] });

  const shim = await prefix('t2-shim');
  const node = await file(path.join(shim, 'node.exe'));
  const native = await dir('t2-native');
  const later = await file(path.join(native, 'slicc.exe'));
  assert.deepEqual(await resolveSliccCommand(windows(shim, native)), {
    ok: true,
    command: node,
    args: [script(shim)],
  });
  assert.deepEqual(await resolveSliccCommand(windows(native, shim)), {
    ok: true,
    command: later,
    args: [],
  });

  const other = await dir('t2-other');
  for (const name of ['slicc.ps1', 'slicc.bat', 'slicc.com', 'slicc']) {
    await file(path.join(other, name), GLOBAL_SHIM);
  }
  await dir('t2-other', 'slicc.exe');
  await dir('t2-other', 'slicc.cmd');
  assert.deepEqual(await resolveSliccCommand(windows(other)), NOT_ON_PATH);
  assert.deepEqual(await resolveSliccCommand({ env: {}, platform: 'win32' }), NOT_ON_PATH);

  const { calls, spawn } = recordingSpawn(listing(9402));
  const result = await resolveCdpEndpoint({
    ...windows(other, native),
    spawn,
    fetch: refusingFetch().fetch,
    profileRoots: [],
  });
  assert.equal(result.url, 'ws://127.0.0.1:9402/devtools/browser/9402');
  assert.deepEqual(calls, [
    { command: later, args: ['browsers', '--json'], shell: false, windowsHide: true },
  ]);
});

test('on Windows any slicc.cmd but the npm shim of slicc fails closed, even with a usable slicc later on PATH, and discovery falls through', async () => {
  const native = await dir('t3-native');
  await file(path.join(native, 'slicc.exe'));
  const variants = {
    lf: GLOBAL_SHIM.replaceAll('\r\n', '\n'),
    appended: `${GLOBAL_SHIM}calc\r\n`,
    prefixed: `@calc\r\n${GLOBAL_SHIM}`,
    unterminated: GLOBAL_SHIM.trimEnd(),
    lowercase: GLOBAL_SHIM.replace('@ECHO off', '@echo off'),
    other: GLOBAL_SHIM.replace('@ai-ecoverse\\slicc\\bin', '@ai-ecoverse\\other\\bin'),
    upward: GLOBAL_SHIM.replace('%dp0%\\node_modules\\', '%dp0%\\..\\..\\node_modules\\'),
    direct: GLOBAL_SHIM.replace('"%_prog%"  "%dp0%', '"%dp0%'),
    pnpm: PNPM_SHIM,
    bom: Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf]), Buffer.from(GLOBAL_SHIM)]),
    utf16: Buffer.from(GLOBAL_SHIM, 'utf16le'),
    padded: `${GLOBAL_SHIM}${' '.repeat(4096)}`,
    empty: '',
  };
  for (const [name, body] of Object.entries(variants)) {
    const root = await prefix(`t3-${name}`, body);
    await file(path.join(root, 'node.exe'));
    await file(script(root, 'other'));
    assert.deepEqual(await resolveSliccCommand(windows(root, native)), NOT_THE_SHIM, name);
  }

  const profiles = await dir('t3-profiles');
  await file(path.join(profiles, 'chrome', 'DevToolsActivePort'), '9555\n/devtools/browser/fall\n');
  const { calls, spawn } = recordingSpawn(listing(9403));
  const unexpected = [];
  const result = await resolveCdpEndpoint({
    ...windows(path.join(scratch, 't3-appended'), native),
    spawn,
    profileRoots: [profiles],
    fetch: async (url) => {
      if (String(url) !== 'http://127.0.0.1:9555/json/version') {
        unexpected.push(String(url));
        blocked.push(`fallback fetch ${url}`);
        throw new Error(`unexpected fetch ${url}`);
      }
      return {
        ok: true,
        async text() {
          return JSON.stringify({
            webSocketDebuggerUrl: 'ws://127.0.0.1:9555/devtools/browser/fall',
          });
        },
      };
    },
  });
  assert.equal(result.url, 'ws://127.0.0.1:9555/devtools/browser/fall');
  assert.deepEqual(result.tried, [
    'SLICC_CDP_URL: not set',
    'slicc browsers --json: slicc.cmd is not the npm shim of @ai-ecoverse/slicc',
    'DevToolsActivePort: chose a live loopback port',
  ]);
  assert.deepEqual(calls, []);
  assert.deepEqual(unexpected, []);
});

test('on Windows a recognised shim without its script or any node.exe fails closed', async () => {
  const native = await dir('t4-native');
  await file(path.join(native, 'slicc.exe'));
  const scriptless = await dir('t4-scriptless');
  await file(path.join(scriptless, 'slicc.cmd'), GLOBAL_SHIM);
  await file(path.join(scriptless, 'node.exe'));
  const missing = {
    ok: false,
    reason: 'slicc.cmd names a missing @ai-ecoverse/slicc bin/slicc.js',
  };
  assert.deepEqual(await resolveSliccCommand(windows(scriptless, native)), missing);
  const hollow = await dir('t4-hollow');
  await file(path.join(hollow, 'slicc.cmd'), GLOBAL_SHIM);
  await file(path.join(hollow, 'node.exe'));
  await mkdir(script(hollow), { recursive: true });
  assert.deepEqual(await resolveSliccCommand(windows(hollow, native)), missing);
  const nodeless = await prefix('t4-nodeless');
  await dir('t4-nodeless', 'node.exe');
  assert.deepEqual(await resolveSliccCommand(windows(nodeless, native)), {
    ok: false,
    reason: 'slicc.cmd needs node.exe, and none is on PATH',
  });
});

test('on Windows only absolute PATH entries are searched, so the working directory is never searched implicitly', async () => {
  const cwd = await dir('t5-cwd');
  const exe = await file(path.join(cwd, 'slicc.exe'));
  await file(path.join(cwd, 'sub', 'slicc.exe'));
  await file(path.join(cwd, 'slicc.cmd'), GLOBAL_SHIM);
  await file(path.join(cwd, 'node.exe'));
  await file(script(cwd));
  const relative = ['.', '', 'sub', `.${path.sep}sub`, '..'];
  assert.deepEqual(
    resolvedIn(
      cwd,
      relative.join(path.delimiter),
      relative.map((entry) => path.join(entry, 'slicc.exe'))
    ),
    { reachable: [true, true, true, true, false], result: NOT_ON_PATH }
  );
  assert.deepEqual(resolvedIn(cwd, cwd, [exe]), {
    reachable: [true],
    result: { ok: true, command: exe, args: [] },
  });
});

test('on Windows root-relative and drive-relative PATH entries are never searched', {
  skip: !WINDOWS && 'Windows paths only',
}, async () => {
  const cwd = await dir('t6-cwd');
  const exe = await file(path.join(cwd, 'slicc.exe'));
  await file(path.join(cwd, 'sub', 'slicc.exe'));
  const drive = cwd.slice(0, 2);
  assert.match(drive, /^[A-Za-z]:$/u);
  const entries = [cwd.slice(2), `${drive}sub`, drive];
  const probes = [`${cwd.slice(2)}\\slicc.exe`, `${drive}sub\\slicc.exe`, `${drive}slicc.exe`];
  assert.deepEqual(resolvedIn(cwd, entries.join(';'), probes), {
    reachable: [true, true, true],
    result: NOT_ON_PATH,
  });
  assert.deepEqual(resolvedIn(cwd, drive, [`${drive}slicc.exe`]), {
    reachable: [true],
    result: NOT_ON_PATH,
  });
  assert.deepEqual(resolvedIn(cwd, cwd, [exe]), {
    reachable: [true],
    result: { ok: true, command: exe, args: [] },
  });
});

test('PATH entries split only outside double quotes, and a UNC entry needs a server and a share, as in Rust', async () => {
  const rows = [
    ['"C:\\dir;one";C:\\two', ['C:\\dir;one', 'C:\\two']],
    ['C:\\di"r;o"ne;D:\\x', ['C:\\dir;one', 'D:\\x']],
    ['"C:\\open;C:\\rest', ['C:\\open;C:\\rest']],
    [
      '\\\\server;\\\\server\\;\\\\server\\share;//server/share/bin;\\\\\\server\\share;\\\\server\\\\share;\\\\;\\\\\\\\',
      ['\\\\server\\share', '//server/share/bin'],
    ],
    [
      '"\\\\server\\share;x";"\\\\server";\\\\server\\"share"',
      ['\\\\server\\share;x', '\\\\server\\share'],
    ],
    ['C:;C:dir;\\dir;dir;.;;C:\\;c:/x', ['C:\\', 'c:/x']],
    ['', []],
  ];
  for (const [value, expected] of rows) {
    assert.deepEqual(sliccSearchDirs(value, path.win32), expected, value);
    if (WINDOWS) assert.deepEqual(sliccSearchDirs(value), expected, value);
  }
  assert.deepEqual(sliccSearchDirs('"/a:b":/c::relative:/d/', path.posix), ['/c', '/d/']);
  assert.deepEqual(sliccSearchDirs(undefined, path.win32), []);
});

test('on Windows a semicolon inside a quoted PATH entry stays part of that directory', {
  skip: !WINDOWS && 'Windows PATH quoting only',
}, async () => {
  const parent = await dir('t10');
  await file(path.join(parent, 'one', 'slicc.exe'));
  const exe = await file(path.join(parent, 'one;two', 'slicc.exe'));
  const found = { ok: true, command: exe, args: [] };
  assert.deepEqual(await resolveSliccCommand(windows(`"${path.join(parent, 'one;two')}"`)), found);
  assert.deepEqual(await resolveSliccCommand(windows(`${parent}\\"one;"two`)), found);
  assert.deepEqual(await resolveSliccCommand(windows(path.join(parent, 'one;two'))), {
    ok: true,
    command: path.join(parent, 'one', 'slicc.exe'),
    args: [],
  });
});

test('the slicc.cmd bytes are compared through EOF even when a read returns early', async () => {
  const native = await dir('t11-native');
  await file(path.join(native, 'slicc.exe'));
  const exact = await prefix('t11-exact');
  const node = await file(path.join(exact, 'node.exe'));
  const trailing = await prefix('t11-trailing', `${GLOBAL_SHIM}calc\r\n`);
  await file(path.join(trailing, 'node.exe'));
  const opened = await open(path.join(exact, 'slicc.cmd'));
  const handles = Object.getPrototypeOf(opened);
  await opened.close();
  const read = handles.read;
  const boundary = Buffer.byteLength(GLOBAL_SHIM);
  const splits = {
    'at the end of the shim': (position, length) =>
      position < boundary ? boundary - position : length,
    'every 7 bytes': (_position, length) => Math.min(length, 7),
  };
  try {
    for (const [name, limit] of Object.entries(splits)) {
      let reads = 0;
      handles.read = function splitRead(buffer, offset, length, position) {
        reads += 1;
        return read.call(this, buffer, offset, Math.min(length, limit(position, length)), position);
      };
      assert.deepEqual(
        await resolveSliccCommand(windows(exact, native)),
        { ok: true, command: node, args: [script(exact)] },
        name
      );
      assert.deepEqual(await resolveSliccCommand(windows(trailing, native)), NOT_THE_SHIM, name);
      assert.ok(reads >= 4, `${name}: ${reads} reads`);
    }
  } finally {
    handles.read = read;
  }
});

test('on Windows a real npm global install of @ai-ecoverse/slicc is found through its slicc.cmd and run with node.exe, without a shell', {
  skip: !WINDOWS && 'needs Windows npm and node.exe',
}, async () => {
  const nodeDir = path.dirname(process.execPath);
  const npmCli = path.join(nodeDir, 'node_modules', 'npm', 'bin', 'npm-cli.js');
  assert.equal(existsSync(npmCli), true, npmCli);
  const pkg = await dir('t7-package');
  await file(
    path.join(pkg, 'package.json'),
    JSON.stringify({
      name: '@ai-ecoverse/slicc',
      version: '0.0.0-shim',
      bin: { slicc: 'bin/slicc.js' },
    })
  );
  await file(
    path.join(pkg, 'bin', 'slicc.js'),
    `#!/usr/bin/env node\nif (process.argv.slice(2).join(' ') !== 'browsers --json') process.exit(7);\nprocess.stdout.write(${JSON.stringify(listing(9404))});\n`
  );
  const packs = await dir('t7-packs');
  const root = await dir('t7-prefix');
  const npmEnv = {
    ...process.env,
    npm_config_cache: await dir('t7-cache'),
    npm_config_update_notifier: 'false',
    npm_config_audit: 'false',
    npm_config_fund: 'false',
  };
  const packed = JSON.parse(
    execFileSync(process.execPath, [npmCli, 'pack', pkg, '--pack-destination', packs, '--json'], {
      encoding: 'utf8',
      env: npmEnv,
    })
  );
  execFileSync(
    process.execPath,
    [npmCli, 'install', '--global', '--prefix', root, path.join(packs, packed[0].filename)],
    { env: npmEnv, stdio: ['ignore', 'ignore', 'inherit'] }
  );
  assert.equal(await readFile(path.join(root, 'slicc.cmd'), 'utf8'), GLOBAL_SHIM);
  assert.equal(existsSync(path.join(root, 'slicc.exe')), false);

  const env = Object.fromEntries(
    Object.entries(process.env).filter(
      ([name]) => name.toUpperCase() !== 'PATH' && name !== 'SLICC_CDP_URL'
    )
  );
  env.PATH = [root, nodeDir].join(';');
  assert.equal(
    spawnSync('slicc', ['browsers', '--json'], { env, shell: false }).error?.code,
    'ENOENT'
  );
  assert.equal(
    spawnSync(path.join(root, 'slicc.cmd'), ['browsers', '--json'], { env, shell: false }).error
      ?.code,
    'EINVAL'
  );
  assert.deepEqual(await resolveSliccCommand({ env }), {
    ok: true,
    command: process.execPath,
    args: [script(root)],
  });
  const { seen, fetch } = refusingFetch();
  const result = await resolveCdpEndpoint({ env, fetch, profileRoots: [], cliTimeoutMs: 60_000 });
  assert.equal(result.url, 'ws://127.0.0.1:9404/devtools/browser/9404');
  assert.deepEqual(result.tried, [
    'SLICC_CDP_URL: not set',
    'slicc browsers --json: chose a loopback endpoint',
  ]);
  assert.deepEqual(seen, []);
});

const npm = npmRoot();

test("the shims this accepts are byte for byte what npm's cmd-shim writes for @ai-ecoverse/slicc", {
  skip: npm === undefined && "npm's bin-links is not beside this node",
}, async () => {
  const cmdShim = createRequire(path.join(npm, 'node_modules', 'bin-links', 'package.json'))(
    'cmd-shim'
  );
  const shebang = "#!/usr/bin/env node\n'use strict';\n";
  const root = await dir('t8-prefix');
  await file(script(root), shebang);
  await cmdShim(script(root), path.join(root, 'slicc'));
  const project = await dir('t8-project');
  const bin = await dir('t8-project', 'node_modules', '.bin');
  await file(script(project), shebang);
  await cmdShim(script(project), path.join(bin, 'slicc'));
  assert.equal(await readFile(path.join(root, 'slicc.cmd'), 'utf8'), GLOBAL_SHIM);
  assert.equal(await readFile(path.join(bin, 'slicc.cmd'), 'utf8'), BIN_SHIM);
  const nodes = await dir('t8-nodes');
  const node = await file(path.join(nodes, 'node.exe'));
  assert.deepEqual(await resolveSliccCommand(windows(root, nodes)), {
    ok: true,
    command: node,
    args: [script(root)],
  });
  assert.deepEqual(await resolveSliccCommand(windows(bin, nodes)), {
    ok: true,
    command: node,
    args: [script(project)],
  });
});

test('off Windows slicc is still spawned by name with fixed args and no shell', async () => {
  const { calls, spawn } = recordingSpawn(listing(9405));
  const root = await prefix('t9-prefix');
  await file(path.join(root, 'slicc.exe'));
  for (const platform of ['darwin', 'linux']) {
    const result = await resolveCdpEndpoint({
      env: { PATH: root },
      platform,
      spawn,
      fetch: refusingFetch().fetch,
      profileRoots: [],
    });
    assert.equal(result.url, 'ws://127.0.0.1:9405/devtools/browser/9405');
    assert.deepEqual(await resolveSliccCommand({ env: { PATH: root }, platform }), {
      ok: true,
      command: 'slicc',
      args: [],
    });
  }
  assert.deepEqual(
    calls.map(({ command, args, shell }) => ({ command, args, shell })),
    [
      { command: 'slicc', args: ['browsers', '--json'], shell: false },
      { command: 'slicc', args: ['browsers', '--json'], shell: false },
    ]
  );
});
