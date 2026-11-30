import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { existsSync, globSync, readFileSync, statSync } from 'node:fs';
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fakeCdp } from './fake-cdp.mjs';
import { harCommand, harHolder } from './har-support.mjs';
import './watchdog.mjs';

async function fixture(options, body) {
  const home = await mkdtemp(path.join(tmpdir(), 'har-setup-'));
  const peer = await fakeCdp(options);
  const holders = [];
  try {
    assert.ok(peer.port < 9222 || peer.port > 9229);
    peer.targets.push({ targetId: 'TAB', url: 'https://example.test/', loaderId: 'L' });
    const start = (args, options) => {
      const holder = harHolder(peer.url, args, home, options);
      holders.push(holder);
      return holder;
    };
    await body({ home, peer, start, command: (args) => harCommand(peer.url, args, home) });
  } finally {
    for (const holder of holders) holder.child.kill('SIGKILL');
    await Promise.all(holders.map((holder) => holder.ended));
    await peer.close();
    await rm(home, { recursive: true, force: true });
  }
}

async function awaitStopRequest(marker, id, stop) {
  for (;;) {
    assert.ok(stop.child.exitCode === null && stop.child.signalCode === null, 'har-stop exited');
    try {
      assert.equal(await readFile(marker, 'utf8'), id);
      return;
    } catch (error) {
      if (error.code !== 'ENOENT') throw error;
    }
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
}

async function assertSession(record, endpoint, current, owned = [], createdBlanks = {}) {
  const file = record.replace(/\.har\.json$/, '.json');
  const saved = JSON.parse(await readFile(file, 'utf8'));
  assert.equal(saved.current, current);
  assert.deepEqual(saved.owned, owned);
  assert.deepEqual(saved.createdBlanks, createdBlanks);
  assert.equal(saved.endpoint, endpoint);
  assert.equal(saved.provenance, 'explicit');
}

function withheld(
  matches = (call) =>
    call.method === 'Fetch.enable' &&
    call.params.patterns.some((p) => p.requestStage === 'Response')
) {
  const step = Promise.withResolvers();
  const intercept = (call, send) => {
    if (!matches(call)) return false;
    step.resolve((result) => send({ id: call.id, sessionId: call.sessionId, ...result }));
    return true;
  };
  return { step: step.promise, intercept };
}

const snapshot = (files) =>
  files.map((file) => [statSync(file, { bigint: true }).mtimeNs, readFileSync(file)]);

test('a withheld setup reply keeps the stop pending; losing start and stop commands leave the claim unchanged', async () => {
  const { step, intercept } = withheld();
  await fixture({ intercept }, async ({ home, peer, start, command }) => {
    const file = path.join(home, 'traffic.har');
    await writeFile(file, 'original');
    const args = ['har-start', '--tab', 'TAB', file];
    const holder = start(args);
    const reply = await Promise.race([step, holder.ended.then((out) => assert.fail(out.stderr))]);
    const [record] = globSync(`${home}/**/*.har.json`);
    const lock = record.replace(/\.json$/, '.lock');
    const marker = record.replace(/\.json$/, '.stop');
    const { state, recordingId } = JSON.parse(await readFile(record, 'utf8'));
    assert.equal(state, 'starting');
    await writeFile(marker, recordingId);
    const files = [record, marker];
    if (process.platform !== 'win32') files.push(path.join(lock, 'owner'));
    const before = snapshot(files);
    const dir = statSync(lock, { bigint: true }).mtimeNs;
    const count = peer.calls.length;
    const assertClaimUnchanged = () => {
      assert.equal(peer.calls.length, count);
      assert.deepEqual(snapshot(files), before);
      assert.equal(statSync(lock, { bigint: true }).mtimeNs, dir);
    };
    const second = await command(args);
    assert.equal(second.code, 1);
    assert.equal(second.stdout, '');
    assert.equal(second.stderr, 'har-start: a HAR recording is already in progress\n');
    assertClaimUnchanged();
    await assertSession(record, peer.url, null);
    const wrong = await command(['stop-recording', 'rec-other']);
    assert.equal(wrong.code, 1);
    assert.equal(wrong.stdout, '');
    assert.equal(wrong.stderr, 'stop-recording: recordingId does not belong to this session\n');
    assertClaimUnchanged();
    assert.deepEqual(holder.events(), []);
    assert.deepEqual(globSync(`${home}/**/*.done`), []);
    assert.equal(await readFile(file, 'utf8'), 'original');
    await rm(marker);
    const stop = start(['har-stop']);
    await awaitStopRequest(marker, recordingId, stop);
    assert.equal(stop.child.exitCode, null);
    reply({ result: {} });
    const [ended, ack] = await Promise.all([holder.ended, stop.ended]);
    assert.equal(ended.code, 0, ended.stderr);
    assert.equal(ack.code, 0, ack.stderr);
    const stopped = {
      event: 'stopped',
      state: 'stopped',
      recordingId,
      tab: 'TAB',
      path: file,
      reason: 'stop',
      entries: 0,
      checkpointWritten: false,
    };
    assert.deepEqual(holder.events(), [stopped]);
    assert.deepEqual(JSON.parse(ack.stdout), stopped);
    assert.equal(await readFile(file, 'utf8'), 'original');
    assert.ok([record, marker, lock].every((entry) => !existsSync(entry)));
    await assertSession(record, peer.url, null);
  });
});

for (const ending of ['stop', 'failure', 'checkpoint failure', 'partial creation failure']) {
  test(`record closes its created tab on setup ${ending}`, async () => {
    let activated;
    const { step, intercept } = withheld(
      ending === 'partial creation failure'
        ? (call) => {
            if (call.method === 'Target.activateTarget') activated = call.params.targetId;
            return call.method === 'Target.attachToTarget' && call.params.targetId === activated;
          }
        : undefined
    );
    await fixture({ intercept }, async ({ peer, home, start }) => {
      const holder = start(['record']);
      const reply = await Promise.race([step, holder.ended.then((out) => assert.fail(out.stderr))]);
      const [record] = globSync(`${home}/**/*.har.json`);
      const { recordingId, path: archive } = JSON.parse(await readFile(record, 'utf8'));
      const target = peer.targets.find((t) => t.targetId !== 'TAB').targetId;
      if (ending === 'stop') await writeFile(record.replace(/\.json$/, '.stop'), recordingId);
      if (ending === 'checkpoint failure') {
        await mkdir(path.dirname(path.dirname(archive)), { recursive: true });
        await writeFile(path.dirname(archive), 'not a directory');
      }
      reply(
        ending === 'stop' || ending === 'checkpoint failure'
          ? { result: {} }
          : { error: { message: 'setup failure' } }
      );
      const result = await holder.ended;
      assert.equal(result.code, ending === 'stop' ? 0 : 1, result.stderr);
      assert.deepEqual(
        peer.calls.filter((c) => c.method === 'Target.closeTarget').map((c) => c.params.targetId),
        [target]
      );
      assert.ok(
        !existsSync(archive) &&
          !existsSync(record) &&
          !existsSync(record.replace(/\.json$/, '.lock'))
      );
      assert.deepEqual(
        peer.targets.map((t) => t.targetId),
        ['TAB']
      );
      await assertSession(record, peer.url, null);
      if (ending === 'stop') {
        const [stopped] = holder.events();
        assert.equal(stopped.tab, target);
        assert.deepEqual(
          JSON.parse(await readFile(globSync(`${home}/**/*.done`)[0], 'utf8')),
          stopped
        );
      } else {
        assert.deepEqual(holder.events(), []);
        const errors = {
          failure: /setup failure/,
          'checkpoint failure': /session:/,
          'partial creation failure': /Target\.attachToTarget: setup failure/,
        };
        assert.match(result.stderr, errors[ending]);
        assert.deepEqual(globSync(`${home}/**/*.done`), []);
      }
    });
  });
}

for (const failure of ['completion', 'event']) {
  test(`pre-ready stop reports a failed ${failure} write but publishes the other result`, async () => {
    const { step, intercept } = withheld();
    await fixture({ intercept }, async ({ home, start }) => {
      const archive = path.join(home, 'traffic.har');
      const holder = start(['har-start', '--tab', 'TAB', archive]);
      const reply = await Promise.race([step, holder.ended.then((out) => assert.fail(out.stderr))]);
      const [record] = globSync(`${home}/**/*.har.json`);
      const { recordingId } = JSON.parse(await readFile(record, 'utf8'));
      const digest = createHash('sha256').update(recordingId).digest('hex');
      const done = record.replace(/\.json$/, `.${digest}.done`);
      const marker = record.replace(/\.json$/, '.stop');
      await writeFile(marker, recordingId);
      if (failure === 'completion') await mkdir(done);
      else {
        const closed = once(holder.child.stdout, 'close');
        holder.child.stdout.destroy();
        await closed;
      }
      reply({ result: {} });
      const out = await holder.ended;
      assert.equal(out.code, 1, out.stderr);
      assert.match(out.stderr, failure === 'completion' ? /session:/ : /har-start:/);
      let stopped;
      if (failure === 'completion') {
        assert.deepEqual(await readdir(done), []);
        assert.equal(holder.events().length, 1);
        [stopped] = holder.events();
      } else {
        assert.deepEqual(holder.events(), []);
        stopped = JSON.parse(await readFile(done, 'utf8'));
      }
      assert.deepEqual(stopped, {
        event: 'stopped',
        state: 'stopped',
        reason: 'stop',
        entries: 0,
        checkpointWritten: false,
        recordingId,
        tab: 'TAB',
        path: archive,
      });
      assert.ok(
        [record, marker, record.replace(/\.json$/, '.lock'), archive].every(
          (file) => !existsSync(file)
        )
      );
    });
  });
}

test('a normal record ending selects its alias without overwriting other saved targets', async () => {
  await fixture({}, async ({ home, peer, start }) => {
    const holder = start(['record']);
    const { tab } = await holder.event('ready');
    const [record] = globSync(`${home}/**/*.har.json`);
    const other = ['F', 'L', 7];
    await writeFile(
      record.replace(/\.har\.json$/, '.json'),
      JSON.stringify({ current: 'TAB', owned: ['TAB'], createdBlanks: { TAB: other } })
    );
    holder.child.stdin.end();
    const out = await holder.ended;
    assert.equal(out.code, 0, out.stderr);
    const { loaderId } = peer.targets.find((t) => t.targetId === tab);
    await assertSession(record, peer.url, tab, ['TAB', tab], {
      TAB: other,
      [tab]: [tab, loaderId, 1],
    });
  });
});

test('EOF before ready and EOF after reading ready both retain the checkpointed stdin ending', async () => {
  await fixture({}, async ({ home, peer, start }) => {
    for (const afterReady of [false, true]) {
      const file = path.join(home, 'traffic.har');
      const holder = start(['har-start', '--tab', 'TAB', file], {
        stdin: afterReady ? 'pipe' : 'ignore',
      });
      if (afterReady) {
        await holder.event('ready');
        holder.child.stdin.end();
      }
      const result = await holder.ended;
      assert.equal(result.code, 0, result.stderr);
      const events = holder.events();
      assert.deepEqual(
        events.map((event) => event.event),
        ['ready', 'stopped']
      );
      assert.equal(events[1].reason, 'stdin');
      assert.ok(events.every((event) => !Object.hasOwn(event, 'checkpointWritten')));
      assert.deepEqual(JSON.parse(await readFile(file, 'utf8')).log.entries, []);
      const [session] = globSync(`${home}/**/sessions/*.json`);
      await assertSession(session, peer.url, 'TAB');
      assert.deepEqual(globSync(`${home}/**/*.done`), []);
    }
  });
});
