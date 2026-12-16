import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launchBrowser, rawSocket } from './browser.mjs';
import { chromeTest as test } from './chrome-policy.mjs';
import { kernelRunner } from './runners.mjs';
import { killTree } from './watchdog.mjs';
import './watchdog.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const playwright = path.join(root, 'target/debug/playwright-cli');
const wasmDir = path.join(root, 'target/wasm32-wasip1/debug');
const APP = 'http://app.test';
const IDP = 'http://idp.test';

function cookiesOf(req) {
  return Object.fromEntries(
    (req.headers.cookie ?? '')
      .split(';')
      .map((part) => part.trim().split('='))
      .filter(([name]) => name)
  );
}

function sso() {
  const codes = new Map();
  const redeemed = [];
  const server = createServer((req, res) => {
    const url = new URL(req.url ?? '/', `http://${req.headers.host}`);
    const host = url.hostname;
    const jar = cookiesOf(req);
    const html = (body, headers = {}) => {
      res.writeHead(200, { 'content-type': 'text/html', ...headers });
      res.end(body);
    };
    const redirect = (location, headers = {}) => {
      res.writeHead(302, { location, ...headers });
      res.end();
    };
    if (host === 'app.test' && url.pathname === '/')
      return html('<title>App</title><a href="/login">Sign in</a>');
    if (host === 'app.test' && url.pathname === '/loop')
      return html(
        "<title>Loop</title><script>setTimeout(() => { location.href = '/loop?at=' + Date.now(); }, 300);</script>"
      );
    if (host === 'app.test' && url.pathname === '/login') {
      const state = randomBytes(6).toString('hex');
      const back = encodeURIComponent(`${APP}/callback`);
      return html(
        `<title>Redirecting</title><script>sessionStorage.setItem('verifier', 'V-${state}');localStorage.setItem('theme', 'dark');location.href = '${IDP}/authorize?state=${state}&redirect_uri=${back}';</script>`,
        { 'set-cookie': `app_state=${state}; Path=/; HttpOnly` }
      );
    }
    if (host === 'app.test' && url.pathname === '/callback') {
      const code = url.searchParams.get('code');
      const user = codes.get(code);
      if (!user || jar.app_state !== url.searchParams.get('state')) {
        res.writeHead(400, { 'content-type': 'text/plain' });
        return res.end('bad callback');
      }
      codes.delete(code);
      redeemed.push(code);
      return redirect('/dashboard', { 'set-cookie': `app_session=S-${user}; Path=/; HttpOnly` });
    }
    if (host === 'app.test' && url.pathname === '/dashboard') {
      if (!jar.app_session) return redirect('/login');
      return html(`<title>Dashboard</title><p id="user">${jar.app_session.slice(2)}</p>`);
    }
    if (host === 'idp.test' && url.pathname === '/authorize') {
      if (req.method === 'GET' && !jar.idp_session)
        return html(
          `<title>Sign in</title><form method="post" action="/authorize${url.search}"><input name="user" value="ada"><button>Sign in</button></form>`
        );
      const code = randomBytes(6).toString('hex');
      codes.set(code, 'ada');
      const back = new URL(url.searchParams.get('redirect_uri'));
      back.searchParams.set('code', code);
      back.searchParams.set('state', url.searchParams.get('state'));
      return redirect(back.toString(), { 'set-cookie': 'idp_session=ada; Path=/; HttpOnly' });
    }
    res.writeHead(404, { 'content-type': 'text/plain' });
    res.end('not found');
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      resolve({
        port,
        redeemed,
        close: () =>
          new Promise((done) => {
            server.closeAllConnections();
            server.close(() => done());
          }),
      });
    });
  });
}

const flags = (port) => [
  `--host-resolver-rules=MAP app.test 127.0.0.1:${port}, MAP idp.test 127.0.0.1:${port}, MAP other.test 127.0.0.1:${port}`,
  '--disable-features=HttpsUpgrades,HttpsFirstBalancedModeAutoEnable',
];

async function evaluate(raw, targetId, expression) {
  const { sessionId } = await raw.send('Target.attachToTarget', { targetId, flatten: true });
  try {
    const { result } = await raw.send(
      'Runtime.evaluate',
      { expression, returnByValue: true, awaitPromise: true },
      sessionId
    );
    return result.value;
  } finally {
    await raw.send('Target.detachFromTarget', { sessionId });
  }
}

async function until(what, probe, ms = 20000) {
  const end = Date.now() + ms;
  for (;;) {
    const value = await probe();
    if (value) return value;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

async function pageAt(raw, prefix) {
  const { targetInfos } = await raw.send('Target.getTargets');
  return targetInfos.find((info) => info.type === 'page' && info.url.startsWith(prefix));
}

async function jar(raw) {
  const { cookies } = await raw.send('Storage.getCookies');
  return Object.fromEntries(cookies.map((cookie) => [cookie.name, cookie.value]));
}

function shell(script, cwd, env) {
  const child = spawn('bash', ['-o', 'pipefail', '-c', script], {
    cwd,
    env: { ...process.env, ...env },
    stdio: ['ignore', 'pipe', 'pipe'],
    detached: true,
  });
  let stdout = '';
  let stderr = '';
  const waiters = [];
  child.stdout.on('data', (chunk) => {
    stdout += chunk;
  });
  child.stderr.on('data', (chunk) => {
    stderr += chunk;
    for (const waiter of [...waiters]) waiter();
  });
  const exited = new Promise((resolve) => child.on('close', (code) => resolve(code ?? 1)));
  return {
    exited: exited.then((code) => ({ code, stdout, stderr })),
    stderr: (pattern, ms = 30000) =>
      new Promise((resolve, reject) => {
        const timer = setTimeout(
          () => reject(new Error(`no ${pattern} on stderr:\n${stderr}`)),
          ms
        );
        const check = () => {
          const found = stderr.match(pattern);
          if (!found) return;
          clearTimeout(timer);
          waiters.splice(waiters.indexOf(check), 1);
          resolve(found);
        };
        waiters.push(check);
        check();
      }),
    kill: () => killTree(child),
  };
}

function run(args, cwd, input = '') {
  return new Promise((resolve, reject) => {
    const child = spawn(playwright, args, { cwd, stdio: ['pipe', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    const timer = setTimeout(() => {
      killTree(child);
      reject(new Error(`timed out: playwright-cli ${args.join(' ')}\n${stderr}`));
    }, 60000);
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
    });
    child.on('close', (code) => {
      clearTimeout(timer);
      resolve({ code, stdout, stderr });
    });
    child.stdin.end(input);
  });
}

async function launchedPair(port) {
  const a = await launchBrowser(flags(port));
  const b = await launchBrowser(flags(port));
  return { a, b, rawA: await rawSocket(a.wsUrl), rawB: await rawSocket(b.wsUrl) };
}

test('an SSO login teleports through a pipeline of ordinary unix commands', async (t) => {
  if (spawnSync('jq', ['--version']).status !== 0) return t.skip('jq is not installed');
  const site = await sso();
  const cwd = await mkdtemp(path.join(tmpdir(), 'slicc-cdp-teleport-'));
  let pair;
  let pipeline;
  try {
    pair = await launchedPair(site.port);
    const { a, b, rawA, rawB } = pair;
    const opened = await run(['--cdp', a.wsUrl, 'open', `${APP}/`], cwd);
    assert.equal(opened.code, 0, opened.stderr);
    const tab = opened.stdout.match(/\[targetId: ([^\]]+)\]/)[1];
    pipeline = shell(
      [
        `"$PW" --cdp "$A" teleport --tab "$TAB" --start '^http://idp\\.test/'`,
        'gzip',
        'gunzip',
        `"$PW" --cdp "$B" teleport --from - --return '^http://app\\.test/callback'`,
        'tee returned.tab',
        `jq '.cookies |= map(select(.name != "idp_session"))'`,
        `"$PW" --cdp "$A" teleport --from - --tab "$TAB"`,
      ].join(' | '),
      cwd,
      { PW: playwright, A: a.wsUrl, B: b.wsUrl, TAB: tab }
    );
    await pipeline.stderr(new RegExp(`armed on tab ${tab}`));
    await evaluate(rawA, tab, "location.href = '/login'");
    const [, human] = await pipeline.stderr(
      /armed on tab ([^;\s]+); waiting for a navigation matching \^http:\/\/app\\\.test/
    );
    assert.notEqual(human, tab);
    await until(
      'the sign-in form in B',
      async () =>
        (await pageAt(rawB, `${IDP}/authorize`)) &&
        (await evaluate(rawB, human, 'document.title')) === 'Sign in'
    );
    await evaluate(rawB, human, 'document.forms[0].submit()');
    const result = await pipeline.exited;
    assert.equal(result.code, 0, result.stderr);
    assert.match(
      result.stdout,
      new RegExp(`^Teleported http://app\\.test/callback.* into tab \\[targetId: ${tab}\\]\\n$`)
    );

    const returned = JSON.parse(await readFile(path.join(cwd, 'returned.tab'), 'utf8'));
    assert.equal(returned.teleport, 1);
    assert.match(returned.url, /^http:\/\/app\.test\/callback\?code=\w+&state=\w+$/);
    assert.ok(returned.cookies.some((cookie) => cookie.name === 'idp_session'));

    await until(
      'the dashboard in A',
      async () => (await evaluate(rawA, tab, 'document.title')) === 'Dashboard'
    );
    assert.equal(await evaluate(rawA, tab, "document.getElementById('user').textContent"), 'ada');
    assert.equal(
      await evaluate(rawA, tab, "sessionStorage.getItem('verifier')"),
      `V-${returned.url.split('state=')[1]}`
    );
    const inA = await jar(rawA);
    assert.equal(inA.app_session, 'S-ada');
    assert.equal(inA.idp_session, undefined, 'jq dropped the IdP session on the way back');

    const inB = await jar(rawB);
    assert.equal(inB.idp_session, 'ada');
    assert.equal(inB.app_session, undefined, 'B never redeemed the code');
    assert.equal(site.redeemed.length, 1, 'the code was redeemed once, by A');
    assert.equal(await evaluate(rawB, human, 'document.title'), 'Teleport completed');
    assert.ok(await pageAt(rawA, `${APP}/dashboard`));
  } finally {
    pipeline?.kill();
    for (const raw of [pair?.rawA, pair?.rawB]) raw?.close();
    await pair?.a.close();
    await pair?.b.close();
    await site.close();
    await rm(cwd, { recursive: true, force: true });
  }
});

test('a tab saved to a file is guessed back from stdin, with only the cookies asked for', async () => {
  const site = await sso();
  const cwd = await mkdtemp(path.join(tmpdir(), 'slicc-cdp-teleport-'));
  let pair;
  let kernel;
  try {
    pair = await launchedPair(site.port);
    const { a, b, rawA, rawB } = pair;
    await rawA.send('Storage.setCookies', {
      cookies: [
        { name: 'host', value: 'h', domain: 'app.test', path: '/' },
        { name: 'wide', value: 'w', domain: '.app.test', path: '/' },
        { name: 'deep', value: 'd', domain: 'secret.app.test', path: '/' },
        { name: 'elsewhere', value: 'e', domain: 'other.test', path: '/' },
      ],
    });
    const opened = await run(['--cdp', a.wsUrl, 'open', `${APP}/`], cwd);
    assert.equal(opened.code, 0, opened.stderr);
    const tab = opened.stdout.match(/\[targetId: ([^\]]+)\]/)[1];
    await evaluate(
      rawA,
      tab,
      "localStorage.setItem('theme', 'dark'); sessionStorage.setItem('step', '2')"
    );

    const saved = await shell(`"$PW" --cdp "$A" teleport --tab "$TAB" > tab1.tab`, cwd, {
      PW: playwright,
      A: a.wsUrl,
      TAB: tab,
    }).exited;
    assert.equal(saved.code, 0, saved.stderr);
    const tab1 = JSON.parse(await readFile(path.join(cwd, 'tab1.tab'), 'utf8'));
    assert.deepEqual(Object.keys(tab1), ['teleport', 'url', 'cookies', 'origins']);
    assert.equal(tab1.url, `${APP}/`);
    assert.deepEqual(tab1.cookies.map((cookie) => cookie.name).sort(), ['host', 'wide']);
    assert.deepEqual(tab1.origins, [
      {
        origin: APP,
        localStorage: [{ name: 'theme', value: 'dark' }],
        sessionStorage: [{ name: 'step', value: '2' }],
      },
    ]);

    const wide = await run(
      [
        '--cdp',
        a.wsUrl,
        'teleport',
        '--tab',
        tab,
        '--no-from',
        '--cookies',
        '*',
        '--no-cookies',
        'secret.app.test',
        '--no-cookies',
        'other.test',
      ],
      cwd
    );
    assert.equal(wide.code, 0, wide.stderr);
    assert.deepEqual(
      JSON.parse(wide.stdout)
        .cookies.map((cookie) => cookie.name)
        .sort(),
      ['host', 'wide']
    );
    const every = await run(
      [
        '--cdp',
        a.wsUrl,
        'teleport',
        '--tab',
        tab,
        '--no-from',
        '--cookies',
        '*.app.test',
        '--cookies',
        'other.test',
      ],
      cwd
    );
    assert.deepEqual(
      JSON.parse(every.stdout)
        .cookies.map((cookie) => cookie.name)
        .sort(),
      ['deep', 'elsewhere', 'host', 'wide']
    );

    const loaded = await shell(`cat tab1.tab | "$PW" --cdp "$B" teleport`, cwd, {
      PW: playwright,
      B: b.wsUrl,
    }).exited;
    assert.equal(loaded.code, 0, loaded.stderr);
    const [, into] = loaded.stdout.match(
      /^Teleported http:\/\/app\.test\/ into tab \[targetId: (\S+)\]\n$/
    );
    assert.equal(await evaluate(rawB, into, 'document.title'), 'App');
    assert.equal(
      await evaluate(rawB, into, "localStorage.getItem('theme') + sessionStorage.getItem('step')"),
      'dark2'
    );
    const inB = await jar(rawB);
    assert.deepEqual(
      [inB.host, inB.wide, inB.deep, inB.elsewhere],
      ['h', 'w', undefined, undefined]
    );

    const waiting = spawn(playwright, ['--cdp', b.wsUrl, 'teleport'], {
      cwd,
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    let hint = '';
    let later = '';
    waiting.stdout.on('data', (chunk) => {
      later += chunk;
    });
    const hinted = new Promise((resolve) =>
      waiting.stderr.on('data', (chunk) => {
        hint += chunk;
        if (hint.includes('pass --no-from')) resolve();
      })
    );
    await hinted;
    assert.equal(
      hint,
      'teleport: waiting for a tab on stdin; pass --no-from to capture this tab instead\n'
    );
    waiting.stdin.end(JSON.stringify(tab1));
    assert.equal(await new Promise((resolve) => waiting.on('close', resolve)), 0, hint);
    assert.match(later, /^Teleported http:\/\/app\.test\/ into tab /);

    const both = await run(['--cdp', b.wsUrl, 'teleport', '--from', 'tab1.tab', '--no-from'], cwd);
    assert.equal(both.code, 1);
    assert.equal(both.stderr, 'teleport: --from and --no-from contradict each other\n');
    const lonely = await run(['--cdp', b.wsUrl, 'teleport', '--no-from', '--return', 'x'], cwd);
    assert.equal(lonely.stderr, 'teleport: --return loads a tab first; drop --no-from\n');

    kernel = await kernelRunner(
      path.join(wasmDir, 'playwright-cli.wasm'),
      path.join(wasmDir, 'curlwright.wasm'),
      a.wsUrl
    );
    const home = await kernel.fresh();
    const captured = await kernel.playwright(['teleport', '--tab', tab], home);
    assert.equal(captured.code, 0, captured.stderr);
    assert.deepEqual(JSON.parse(captured.stdout).origins, tab1.origins);
    const looping = await rawA.open(`${APP}/loop`);
    const armed = await kernel.playwright(
      [
        'teleport',
        '--tab',
        looping,
        '--start',
        '^http://app\\.test/loop\\?at=',
        '--timeout',
        '30000',
      ],
      home
    );
    assert.equal(armed.code, 0, armed.stderr);
    assert.match(armed.stderr, new RegExp(`^teleport: armed on tab ${looping}; `));
    assert.match(JSON.parse(armed.stdout).url, /^http:\/\/app\.test\/loop\?at=\d+$/);
    await until(
      'the completed page',
      async () => (await evaluate(rawA, looping, 'document.title')) === 'Teleport completed'
    );
    for (const args of [['teleport', '--from', '-'], ['teleport']]) {
      const relayed = await kernel.playwright(args, home, { stdin: captured.stdout });
      assert.equal(relayed.code, 0, relayed.stderr);
      assert.match(
        relayed.stdout,
        /^Teleported http:\/\/app\.test\/ into tab \[targetId: \S+\]\n$/
      );
    }
  } finally {
    kernel?.close();
    for (const raw of [pair?.rawA, pair?.rawB]) raw?.close();
    await pair?.a.close();
    await pair?.b.close();
    await site.close();
    await rm(cwd, { recursive: true, force: true });
  }
});
