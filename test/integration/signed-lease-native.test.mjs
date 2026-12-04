import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { readFileSync } from 'node:fs';
import { mkdtemp, readdir, rm } from 'node:fs/promises';
import http from 'node:http';
import net from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { exercise, fixture, origin, reason, refused, request } from './signed-lease-fixture.mjs';

const vector = path.resolve('test/integration/lease-scope-v1.candidate.json');
const vectorSource = '1c98de71a01b0ad4cdf597c43e95b69e240bde9c';
const vectorDigest = '0fbec3e0add0af611c196a0ab5cb8918a933db243d7724cfe9df441889e01246';
const vectorLength = 151818;

function candidate() {
  const bytes = readFileSync(vector);
  assert.equal(vectorSource.length, 40);
  assert.equal(bytes.length, vectorLength);
  assert.equal(createHash('sha256').update(bytes).digest('hex'), vectorDigest);
  return JSON.parse(bytes.toString('utf8'));
}

function exactOutput(jkt, url, ttl) {
  return `Request: R1\nLease: L1\nPending owner review.\nScope: exact document, ${url}\nThis client does not verify which document is read.\nCopy this line into the owner's terminal to review, not grant:\nslicc lease review --to jkt:${jkt} --allow '${url}' --for ${ttl}\n`;
}

const cli = path.resolve(
  'target/debug',
  process.platform === 'win32' ? 'playwright-cli.exe' : 'playwright-cli'
);

async function sandbox(t, budget = 120000) {
  const home = await mkdtemp(path.join(tmpdir(), 'lease-job-'));
  const live = new Set();
  const deadline = new AbortController();
  const timer = setTimeout(
    () => deadline.abort(new Error(`aggregate deadline of ${budget} ms`)),
    budget
  );
  const reap = async () => {
    clearTimeout(timer);
    const children = [...live];
    for (const child of children) child.kill('SIGKILL');
    await Promise.all(
      children.map((child) => new Promise((resolve) => child.once('close', resolve)))
    );
  };
  t.signal.addEventListener('abort', () => reap(), { once: true });
  let connections = 0;
  const trap = http.createServer((_req, res) => {
    res.writeHead(403);
    res.end();
  });
  trap.on('connection', () => connections++);
  await new Promise((resolve) => trap.listen(0, '127.0.0.1', resolve));
  t.after(async () => {
    await reap();
    await new Promise((resolve) => trap.close(resolve));
    await rm(home, { recursive: true, force: true });
    assert.equal(connections, 0, 'ordinary CDP endpoint must never be contacted');
  });
  const endpoint = `http://127.0.0.1:${trap.address().port}`;
  const run = async (argv, respond, env = {}, fd = respond ? 'pipe' : 'ignore') => {
    const child = spawn(cli, argv, {
      cwd: home,
      timeout: 10000,
      killSignal: 'SIGKILL',
      signal: deadline.signal,
      stdio: ['ignore', 'pipe', 'pipe', fd],
      env: {
        PATH: home,
        HOME: home,
        USERPROFILE: home,
        APPDATA: home,
        SystemRoot: process.env.SystemRoot,
        SLICC_CDP_PORTS: '9300-9309',
        SLICC_CDP_URL: endpoint,
        ...(respond ? { SLICC_LEASE_FD: '3' } : {}),
        ...env,
      },
    });
    live.add(child);
    let failure;
    const fail = (err) => {
      failure ??= err;
      child.kill('SIGKILL');
    };
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (data) => {
      stdout += data;
    });
    child.stderr.on('data', (data) => {
      stderr += data;
    });
    let adapterBytes = 0;
    let payload = '';
    child.stdio[3]?.on('error', fail);
    child.stdio[3]?.setEncoding('utf8').on('data', (data) => {
      adapterBytes += Buffer.byteLength(data);
      payload += data;
      if (payload.endsWith('\n')) {
        const raw = payload;
        payload = '';
        Promise.resolve()
          .then(() => respond(JSON.parse(raw), raw))
          .then((reply) => child.stdio[3].end(reply === null ? '' : `${JSON.stringify(reply)}\n`))
          .catch(fail);
      }
    });
    const status = await new Promise((resolve, reject) => {
      child.on('close', (code) => {
        live.delete(child);
        resolve(code);
      });
      child.on('error', (err) => {
        if (child.pid === undefined) live.delete(child);
        reject(err);
      });
    });
    if (failure) throw failure;
    return { status, stdout, stderr, adapterBytes };
  };
  return { home, endpoint, run };
}

test('native lease mode cannot discover a browser or treat a URL, port, or handle as a job adapter', async (t) => {
  const { run, endpoint } = await sandbox(t);
  for (const env of [
    {},
    { SLICC_LEASE_FD: '3' },
    { SLICC_LEASE_FD: '0' },
    { SLICC_CDP_LEASE_URL: endpoint },
    {
      SLICC_CDP_LEASE_URL:
        'ws://127.0.0.1:9222/slicc/lease/v1/018a7d5f-ab01-4abb-bacf-a57dd66c12e4',
    },
  ]) {
    refused(await run(['--lease', 'L1', 'snapshot'], null, env), 'E_UNAVAILABLE', 'L1');
    refused(await run(request, null, env), 'E_UNAVAILABLE');
  }
  refused(await run(['--lease', 'a.b.c', 'snapshot']), 'E_ARGUMENT');
  refused(await run(['--lease', 'L1', 'discover']), 'E_UNSUPPORTED');
  refused(await run(['--cdp', endpoint, ...request]), 'E_UNSUPPORTED');
});

test('lease selectors and failed lease actions never send tab commands to either endpoint', {
  skip: process.platform === 'win32',
}, async (t) => {
  const { run } = await sandbox(t);
  for (const reason of ['E_EXPIRED', 'E_UNAVAILABLE']) {
    refused(
      await run(['--lease', 'L1', 'snapshot'], () => ({ id: 1, error: { data: { reason } } })),
      reason
    );
  }
  refused(
    await run(['--lease', 'L1', 'snapshot'], null, { SLICC_LEASE_FD: 'bad' }),
    'E_UNAVAILABLE'
  );
  for (const argv of [
    ['close', '--tab', 'T'],
    ['tab-close', '1'],
    ['tab-select', '1', '--foreground'],
  ]) {
    for (const [prefix, env] of [
      [[], {}],
      [['--lease', 'expired'], {}],
      [[], { SLICC_LEASE_FD: 'bad' }],
      [[], { SLICC_CDP_LEASE_URL: '' }],
    ]) {
      const result = await run([...prefix, ...argv], assert.fail, env);
      refused(result, 'E_UNSUPPORTED');
      assert.equal(result.adapterBytes, 0);
    }
  }
});

test('a connected TCP or named Unix socket on fd 3 is not a job channel', {
  skip: process.platform === 'win32',
}, async (t) => {
  const { home, run } = await sandbox(t);
  for (const listen of [{ host: '127.0.0.1', port: 0 }, { path: path.join(home, 'sock') }]) {
    let received = '';
    const server = net.createServer((s) =>
      s.on('data', (data) => {
        received += data;
        s.end();
      })
    );
    server.listen(listen);
    await once(server, 'listening');
    const socket = net.connect(
      'port' in listen ? { ...listen, port: server.address().port } : listen
    );
    try {
      await once(socket, 'connect');
      refused(await run(request, null, { SLICC_LEASE_FD: '3' }, socket), 'E_UNAVAILABLE');
      assert.equal(received, '');
    } finally {
      socket.destroy();
      await new Promise((done) => server.close(done));
    }
  }
});

test('native Unix command path speaks only two methods on the inherited job socket', {
  skip: process.platform === 'win32',
}, async (t) => {
  const { home, run } = await sandbox(t);
  const job = fixture();
  const respond = async (msg) => {
    assert.deepEqual(Object.keys(msg).sort(), ['id', 'method', 'params']);
    assert.equal(msg.id, 1);
    const method = { 'Slicc.leaseAction': 'action', 'Slicc.leaseRequest': 'request' }[msg.method];
    assert.ok(method);
    try {
      const result = await job.adapter[method](msg.params);
      return { id: msg.id, result: { ...result, reviewCommand: 'PRIVATE arbitrary command' } };
    } catch (err) {
      return {
        id: msg.id,
        error: { code: -32000, message: err.message, data: { reason: err.reason } },
      };
    }
  };
  await exercise((argv) => run(argv, respond), job);
  assert.deepEqual(await readdir(home), []);
});

test('invalid inputs, unsafe responses and ambiguous outcomes do not emit a command, disclose adapter fields, or retry', {
  skip: process.platform === 'win32',
}, async (t) => {
  const { run } = await sandbox(t);
  for (const args of [
    ['--allow', origin, '--for', '0s'],
    ['--allow', origin, '--allow', origin, '--for', '30s'],
    ['--allow', 'https://a;echo/PRIVATE', '--for', '1h'],
    ['--allow', 'https://user:PRIVATE@example.com', '--for', '1h'],
    ['--allow', `${origin}\nPRIVATE`, '--for', '2h'],
    ['--from', 'L1', '--add', `${origin}/r/1`, '--for', '1h'],
    ['--from', 'a.b.c', '--add', origin],
    ['--from', 'L1', '--add', `${origin}/r/%2fPRIVATE`],
    ['--from', 'L1', '--add', `${origin}/%ZZ`],
  ])
    refused(await run(['lease', 'request', ...args], assert.fail), 'E_ARGUMENT');
  for (const path of [
    '/invoices/**',
    '/**',
    '/?q=PRIVATE',
    '/r/PRIVATE?',
    '/r/PRIVATE#',
    '/r//PRIVATE',
    '/r/%41PRIVATE',
    "/r/PRIVATE'",
  ]) {
    refused(
      await run(['lease', 'request', '--allow', `${origin}${path}`, '--for', '1h'], assert.fail),
      'E_UNSUPPORTED'
    );
  }
  refused(
    await run(
      ['lease', 'request', '--allow', 'https://vault.sliccy.ai', '--for', '1h'],
      assert.fail
    ),
    'E_SCOPE'
  );
  const { jkt } = fixture();
  const good = { request: 'R1', lease: 'L1', jkt };
  for (const patch of [
    { jkt: 'PRIVATE;' },
    { jkt: `${'A'.repeat(42)}B` },
    { jkt: null, reviewCommand: 'slicc lease grant PRIVATE' },
    { request: 'R1\nPRIVATE' },
    { lease: 'PRIVATE.jwt.payload' },
  ]) {
    refused(await run(request, () => ({ id: 1, result: { ...good, ...patch } })), 'E_PROTOCOL');
  }
  for (const reason of ['E_PENDING', 'E_REVOKED', 'E_UNSUPPORTED', 'E_DENIED']) {
    refused(
      await run(['--lease', 'L1', 'click', 'e1'], () => ({
        id: 1,
        error: { message: 'PRIVATE', data: { reason } },
      })),
      reason,
      'L1'
    );
  }
  for (const reply of [
    null,
    { id: 2, result: { result: {} } },
    { id: 1, result: {} },
    { id: 1, result: { result: { error: 'PRIVATE' } } },
    { id: 1, error: { data: { reason: 'PRIVATE' } } },
  ]) {
    let sent = 0;
    refused(
      await run(['--lease', 'L1', 'click', 'e12'], () => {
        sent++;
        return reply;
      }),
      'E_OUTCOME_UNKNOWN',
      'L1'
    );
    assert.equal(sent, 1);
  }
  const snap = await run(['--lease', 'L1', 'snapshot'], () => ({
    id: 1,
    result: { result: { text: '\x1b[2Jinvoice\r', unrelated: 'PRIVATE' } },
  }));
  assert.equal(snap.stdout, '\\x1b[2Jinvoice\\r\n');
});

function counting(job, sent, wires) {
  return async (msg, raw) => {
    sent.push(msg);
    wires.push(raw);
    try {
      const result = await job.adapter.request(msg.params);
      return {
        id: msg.id,
        result: {
          ...result,
          allow: [{ kind: 'origin', url: 'https://PRIVATE.example' }],
          reviewCommand: 'PRIVATE arbitrary command',
        },
      };
    } catch (err) {
      return { id: msg.id, error: { message: err.message, data: { reason: err.reason } } };
    }
  };
}

test('the origin initial request keeps the released wire bytes and output', {
  skip: process.platform === 'win32',
}, async (t) => {
  const { run } = await sandbox(t);
  const job = fixture();
  const sent = [];
  const wires = [];
  const r = await run(request, counting(job, sent, wires));
  assert.equal(r.status, 0, r.stderr);
  assert.equal(r.stderr, '');
  assert.deepEqual(wires, [
    `{"id":1,"method":"Slicc.leaseRequest","params":{"allow":[{"kind":"origin","url":"https://billing.example"}],"reason":${JSON.stringify(reason)},"ttlSeconds":3600}}\n`,
  ]);
  assert.equal(
    r.stdout,
    `Request: R1\nLease: L1\nPending owner review.\nCopy this line into the owner's terminal to review, not grant:\nslicc lease review --to jkt:${job.jkt} --allow https://billing.example --for 1h\n`
  );
});

test('a sign-in host is requested like any host', {
  skip: process.platform === 'win32',
}, async (t) => {
  const { run } = await sandbox(t);
  const job = fixture();
  for (const [url, kind] of [
    ['https://ims-na1.adobelogin.com', 'origin'],
    ['https://ims-na1.adobelogin.com/x', 'exact'],
  ]) {
    const sent = [];
    const wires = [];
    const r = await run(
      ['lease', 'request', '--allow', url, '--for', '15m'],
      counting(job, sent, wires)
    );
    assert.equal(r.status, 0, r.stderr);
    assert.equal(r.stderr, '');
    assert.deepEqual(wires, [
      `{"id":1,"method":"Slicc.leaseRequest","params":{"allow":[{"kind":"${kind}","url":${JSON.stringify(url)}}],"ttlSeconds":900}}\n`,
    ]);
  }
});

test('an initial exact URL sends one exact rule and prints the scope sentences before one single-quoted word', {
  skip: process.platform === 'win32',
}, async (t) => {
  const { home, run } = await sandbox(t);
  const job = fixture();
  for (const [url, ttl, seconds, shown] of [
    ['https://h.example/my%20report/~index_2.0/', '15m', 900, '15m'],
    ['https://billing.example/', '900s', 900, '15m'],
    ['https://h.example/foo-bar/~index_2.0/', '1h', 3600, '1h'],
    ['https://xn--bcher-kva.example/Invoice_1042', '901s', 901, '901s'],
  ]) {
    const sent = [];
    const wires = [];
    const r = await run(
      ['lease', 'request', '--allow', url, '--for', ttl],
      counting(job, sent, wires)
    );
    assert.equal(r.status, 0, r.stderr);
    assert.equal(r.stderr, '');
    assert.deepEqual(wires, [
      `{"id":1,"method":"Slicc.leaseRequest","params":{"allow":[{"kind":"exact","url":${JSON.stringify(url)}}],"ttlSeconds":${seconds}}}\n`,
    ]);
    assert.equal(r.stdout, exactOutput(job.jkt, url, shown));
    const line = r.stdout.trimEnd().split('\n').at(-1);
    assert.ok(line.startsWith('slicc '));
    const shell = spawnSync(
      '/bin/sh',
      ['-c', `set -- ${line.slice(6)}\nfor a do printf '%s\\0' "$a"; done`],
      {
        cwd: home,
        env: { PATH: '/usr/bin:/bin' },
        encoding: 'utf8',
        timeout: 10000,
      }
    );
    assert.equal(shell.status, 0, shell.stderr);
    assert.deepEqual(shell.stdout.split('\0').slice(0, -1), [
      'lease',
      'review',
      '--to',
      `jkt:${job.jkt}`,
      '--allow',
      url,
      '--for',
      shown,
    ]);
  }
  assert.deepEqual(await readdir(home), []);
});

test('an old adapter refusing an initial exact URL gets one request, no origin fallback and no output', {
  skip: process.platform === 'win32',
}, async (t) => {
  const { run } = await sandbox(t);
  const sent = [];
  const r = await run(
    ['lease', 'request', '--allow', 'https://billing.example/Invoice_1042', '--for', '15m'],
    (msg) => {
      sent.push(msg);
      return {
        id: 1,
        error: { code: -32000, message: 'PRIVATE', data: { reason: 'E_UNSUPPORTED' } },
      };
    }
  );
  refused(r, 'E_UNSUPPORTED');
  assert.equal(r.stdout, '');
  assert.deepEqual(sent, [
    {
      id: 1,
      method: 'Slicc.leaseRequest',
      params: {
        allow: [{ kind: 'exact', url: 'https://billing.example/Invoice_1042' }],
        ttlSeconds: 900,
      },
    },
  ]);
});

test('local refusals of an initial exact URL touch no adapter and keep their code', {
  skip: process.platform === 'win32',
}, async (t) => {
  const { run } = await sandbox(t);
  for (const [url, why] of [
    ['https://billing.example/Invoice_1042?', 'E_UNSUPPORTED'],
    ['https://billing.example/Invoice_1042#', 'E_UNSUPPORTED'],
    ['https://*.example/Invoice_1042', 'E_UNSUPPORTED'],
    ['https://billing.example./Invoice_1042', 'E_UNSUPPORTED'],
    ['https://billing.example/a%41b', 'E_UNSUPPORTED'],
    ['https://billing.example/a%2fb', 'E_UNSUPPORTED'],
    ['https://billing.example/a%C3%A9b', 'E_UNSUPPORTED'],
    ['https://billing.example/a//b', 'E_UNSUPPORTED'],
    ['https://127.0.0.1/invoice', 'E_UNSUPPORTED'],
    ['https://[::1]/invoice', 'E_UNSUPPORTED'],
    ['https://localhost/invoice', 'E_UNSUPPORTED'],
    ['https://intranet/invoice', 'E_UNSUPPORTED'],
    [`https://billing.example/${'a'.repeat(2025)}`, 'E_UNSUPPORTED'],
    ['https://BILLING.example/Invoice_1042', 'E_ARGUMENT'],
    ['https://billing.example:443/Invoice_1042', 'E_ARGUMENT'],
    ['https://billing.example/./Invoice_1042', 'E_ARGUMENT'],
    ['https://@billing.example/Invoice_1042', 'E_ARGUMENT'],
    ['http://billing.example/Invoice_1042', 'E_ARGUMENT'],
    ['https://*.example', 'E_ARGUMENT'],
    ['https://vault.sliccy.ai/invoice', 'E_SCOPE'],
    ['https://vault.sliccy.ai', 'E_SCOPE'],
  ]) {
    let sent = 0;
    refused(
      await run(['lease', 'request', '--allow', url, '--for', '15m'], () => {
        sent++;
        return null;
      }),
      why
    );
    assert.equal(sent, 0, url);
  }
});

test('representative candidate vector rows through the job socket', {
  skip: process.platform === 'win32',
}, async (t) => {
  const { run } = await sandbox(t, 60000);
  const corpus = candidate();
  const single = corpus.exactInitialPilotCases.filter(
    (row) => row.initial && row.allow.length === 1 && row.allow[0].kind === 'exact'
  );
  assert.equal(single.length, 209);
  assert.equal(single.filter((row) => row.contexts.pilot.ruleAccepted).length, 51);
  const job = fixture();
  for (const [id, outcome] of [
    ['strict-root', 'exact'],
    ['strict-escaped-space', 'exact'],
    ['fixture-named-unreserved', 'exact'],
    ['ascii-alabel', 'exact'],
    ['exact-case-sensitive', 'exact'],
    ['exact-bare-wire', 'origin'],
    ['pct-byte-2F', 'E_UNSUPPORTED'],
    ['query-absent', 'E_UNSUPPORTED'],
    ['trailing-dot-identical', 'E_UNSUPPORTED'],
    ['canonical-ipv6', 'E_UNSUPPORTED'],
    ['wildcard-authority-rule', 'E_UNSUPPORTED'],
    ['uppercase-host-rule', 'E_ARGUMENT'],
    ['userinfo-rule', 'E_ARGUMENT'],
    ['protected-host', 'E_SCOPE'],
  ]) {
    const row = single.find((candidate) => candidate.id === id);
    assert.ok(row, id);
    assert.equal(row.contexts.pilot.ruleAccepted, outcome === 'exact', id);
    const { url } = row.allow[0];
    const sent = [];
    const wires = [];
    const r = await run(
      ['lease', 'request', '--allow', url, '--for', '15m'],
      counting(job, sent, wires)
    );
    if (outcome === 'exact' || outcome === 'origin') {
      assert.equal(r.status, 0, `${id}: ${r.stderr}`);
      assert.deepEqual(
        sent.map((msg) => msg.params),
        [{ allow: [{ kind: outcome, url }], ttlSeconds: 900 }],
        id
      );
      if (outcome === 'exact') assert.equal(r.stdout, exactOutput(job.jkt, url, '15m'), id);
    } else {
      refused(r, outcome);
      assert.equal(sent.length, 0, id);
    }
  }
});
