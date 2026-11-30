import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { launchBrowser, rawSocket } from './browser.mjs';
import { chromeTest as test } from './chrome-policy.mjs';
import { harCommand, harHolder } from './har-support.mjs';
import { receiveProxy } from './receive-proxy.mjs';
import './watchdog.mjs';

const WARNING =
  'har-start: the recording ended because the browser connection reached its receive limit (12 MiB per message)';
const SETTLE_MS = 15000;

const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function within(what, ms, work) {
  let timer;
  try {
    return await Promise.race([
      work,
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error(`${what} timed out after ${ms}ms`)), ms);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

async function poll(what, ms, check) {
  const end = Date.now() + ms;
  for (;;) {
    const found = await check();
    if (found) return found;
    if (Date.now() > end) throw new Error(`${what} not reached within ${ms}ms`);
    await delay(100);
  }
}

async function settle(ms, check) {
  const end = Date.now() + ms;
  for (;;) {
    const found = await check();
    if (found.settled || Date.now() > end) return found;
    await delay(250);
  }
}

function html(title, body) {
  return `<!doctype html><html><head><title>${title}</title></head><body>${body}</body></html>`;
}

const PAGE = html(
  'page',
  "<p>page</p><script>window.outcomes={held:'pending',worker:'pending'};window.begin=()=>{fetch('/held',{cache:'no-store'}).then(r=>r.text()).then(t=>{outcomes.held='ok:'+t;navigator.sendBeacon('/outcome/response-ok')},e=>{outcomes.held='failed:'+e.message;navigator.sendBeacon('/outcome/response-failed')});const worker=new Worker('/worker.js');worker.onmessage=(e)=>{outcomes.worker=String(e.data)};worker.onerror=()=>{outcomes.worker='error'};return true}</script>"
);

const WORKER =
  "fetch('/outcome/worker-running',{keepalive:true});fetch('/worker-fetch',{cache:'no-store'}).then(r=>r.text()).then(t=>postMessage('done:'+t),e=>postMessage('failed:'+e.message))";

async function servers() {
  const hits = { ordinary: [], protected: [] };
  const ordinary = createServer((req, res) => {
    const name = new URL(req.url, 'http://127.0.0.1').pathname;
    hits.ordinary.push(name);
    const send = (type, body) => {
      res.writeHead(200, { 'content-type': type, 'cache-control': 'no-store' });
      res.end(body);
    };
    if (name === '/start') return send('text/html; charset=utf-8', html('start', '<p>start</p>'));
    if (name === '/page') return send('text/html; charset=utf-8', PAGE);
    if (name.startsWith('/outcome/')) return send('text/plain', 'reported');
    if (name === '/held') return send('text/plain', 'held-body');
    if (name === '/worker.js') return send('text/javascript', WORKER);
    if (name === '/worker-fetch') return send('text/plain', 'worker-body');
    res.writeHead(404);
    res.end();
  });
  const guarded = createServer((req, res) => {
    hits.protected.push(new URL(req.url, 'http://127.0.0.1').pathname);
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    res.end(html('protected', '<p>protected</p>'));
  });
  for (const server of [ordinary, guarded])
    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  return {
    hits,
    origin: `http://127.0.0.1:${ordinary.address().port}`,
    protectedUrl: `http://seven.sliccy.ai:${guarded.address().port}/doc`,
    close: () =>
      Promise.all(
        [ordinary, guarded].map(
          (server) =>
            new Promise((resolve) => {
              server.closeAllConnections();
              server.close(resolve);
            })
        )
      ),
  };
}

function cdpError(error) {
  try {
    const parsed = JSON.parse(error.message);
    return typeof parsed?.code === 'number';
  } catch {
    return false;
  }
}

async function probe(work) {
  try {
    const reply = await work;
    if (reply?.exceptionDetails || reply?.result?.value !== 1) return 'unresolved';
    return 'answered';
  } catch (error) {
    return cdpError(error) ? 'refused' : 'unresolved';
  }
}

async function observePage(work) {
  try {
    const reply = await work;
    const value = reply?.result?.value;
    if (reply?.exceptionDetails || typeof value !== 'string')
      return { resolved: false, why: 'no string value' };
    const read = JSON.parse(value);
    if (typeof read?.href !== 'string') return { resolved: false, why: 'no href' };
    return { resolved: true, href: read.href, outcomes: read.outcomes ?? null };
  } catch (error) {
    return { resolved: false, why: error.message };
  }
}

function counts(list) {
  const out = {};
  for (const item of list) out[item] = (out[item] ?? 0) + 1;
  return out;
}

function line(report) {
  return [
    'HAR-RECEIVE-CHROME',
    `mode=${report.mode}`,
    `stopCode=${report.stopCode}`,
    `stopMs=${report.stopMs}`,
    `stopStderr=${JSON.stringify(report.stopStderr)}`,
    `chrome=${report.chrome}`,
    `reason=${report.reason}`,
    `exit=${report.exit}`,
    `closeMs=${report.closeMs}`,
    `pauses=${JSON.stringify(report.pauses)}`,
    `sessions=${report.sessions.length}`,
    `attachedAfter=${report.attachedAfter}`,
    `observedSessionProbes=${report.deadSessions.join(',')}`,
    `observedNavigation=${report.navigation}`,
    `href=${JSON.stringify(report.href)}`,
    `held=${JSON.stringify(report.held)}`,
    `worker=${JSON.stringify(report.worker)}`,
    `disconnectOutcomes=${JSON.stringify(report.disconnectOutcomes)}`,
    `observedProtectedPaths=${JSON.stringify(report.protectedHits)}`,
    `ordinaryHits=${JSON.stringify(report.ordinaryHits)}`,
    `checkpointEntries=${report.checkpointEntries}`,
    `archiveEntries=${report.archiveEntries}`,
    `stoppedEntries=${report.stoppedEntries}`,
    `bytesFromHolderAfterInjection=${report.after}`,
    `settleMs=${report.settleMs}`,
  ].join(' ');
}

function holderTimeline(connections, started, stopRequestedAt, holderEndedAt) {
  const byTime = (a, b) => a.at - b.at;
  const stamp = ({ sessionId, at }) => ({ s: sessionId?.slice(-6) ?? null, at: at - started });
  const answered = (entry) => entry.reply !== null && entry.reply <= holderEndedAt;
  const unanswered = connections
    .flatMap((peer) =>
      peer.timeline
        .filter((entry) => entry.at <= holderEndedAt && !answered(entry))
        .map((entry) => ({
          method: entry.method,
          ageMs: holderEndedAt - entry.at,
          ...stamp(entry),
          c: peer.index,
        }))
    )
    .sort(byTime);
  const recent = connections
    .flatMap((peer) => peer.timeline)
    .filter((entry) => entry.at >= started - 5000 && entry.at <= holderEndedAt)
    .sort(byTime);
  const kept = recent.length > 400 ? [...recent.slice(0, 200), ...recent.slice(-200)] : recent;
  const withheld = connections
    .flatMap((peer) => peer.withheldLog)
    .filter((event) => typeof event.method === 'string' && event.at >= stopRequestedAt)
    .sort(byTime);
  return {
    stopRequestedAt: stopRequestedAt - started,
    holderEndedAt: holderEndedAt - started,
    entries: kept.map((entry) => ({
      m: entry.method,
      ...stamp(entry),
      reply: answered(entry) ? entry.reply - started : null,
      err: answered(entry) && entry.err,
    })),
    ...(kept.length < recent.length && {
      truncated: { kept: kept.length, dropped: recent.length - kept.length },
    }),
    unansweredCount: unanswered.length,
    unanswered,
    withheldAfterStop: {
      counts: counts(withheld.map((event) => event.method)),
      first: withheld.slice(0, 20).map((event) => ({
        m: event.method,
        ...stamp(event),
        ...(event.targetId !== undefined && { t: event.targetId.slice(-6) }),
      })),
    },
  };
}

async function scenario(mode) {
  const home = await mkdtemp(path.join(tmpdir(), `slicc-har-receive-chrome-${mode}-`));
  const fixture = await servers();
  const { hits, origin, protectedUrl } = fixture;
  const report = { mode, chrome: 'unknown', sessions: [], deadSessions: [], pauses: {} };
  let browser;
  let observer;
  let proxy;
  let held;
  try {
    browser = await launchBrowser([
      '--no-proxy-server',
      '--host-resolver-rules=MAP seven.sliccy.ai 127.0.0.1',
      '--disable-background-timer-throttling',
      '--disable-renderer-backgrounding',
      '--disable-backgrounding-occluded-windows',
    ]);
    observer = await within('the observer opening handshake', 30000, rawSocket(browser.wsUrl));
    report.chrome = (await observer.send('Browser.getVersion')).product;
    const opened = await harCommand(browser.wsUrl, ['tab-new', 'about:blank'], home);
    assert.equal(opened.code, 0, opened.stderr);
    const target = opened.stdout.match(/targetId: ([^\]]+)\]/)?.[1];
    assert.ok(target, opened.stdout);
    const { sessionId: driver } = await observer.send('Target.attachToTarget', {
      targetId: target,
      flatten: true,
    });
    await observer.send('Page.enable', {}, driver);
    await observer.send('Network.enable', {}, driver);
    proxy = await receiveProxy(browser.wsUrl);
    const file = path.join(home, `${mode}.har`);
    held = harHolder(proxy.url, ['har-start', '--tab', target, file], home, { killMs: 240000 });
    const holderEndTime = mode === 'forced' ? null : held.ended.then(() => Date.now());
    await within('holder ready', 30000, held.event('ready'));
    await within('holder paused', 30000, held.event('paused'));
    const startLoad = observer.event('Page.loadEventFired', driver);
    await observer.send('Page.navigate', { url: `${origin}/start` }, driver);
    await within('start load', 30000, startLoad.seen);
    await within('holder resumed', 30000, held.event('resumed'));
    const checkpoints = () => held.events().filter((event) => event.event === 'checkpoint').length;
    const before = checkpoints();
    const pageLoad = observer.event('Page.loadEventFired', driver);
    await observer.send('Page.navigate', { url: `${origin}/page` }, driver);
    await within('page load', 30000, pageLoad.seen);
    await poll('page checkpoint', 30000, () => checkpoints() > before);
    const [connection] = proxy.connections;
    const sessionOf = (check) => connection.commands.find(check)?.sessionId;
    const recording = sessionOf(
      (message) =>
        message.method === 'Target.setAutoAttach' &&
        message.params?.filter?.some((item) => item.type === 'worker')
    );
    const guard = sessionOf(
      (message) =>
        message.method === 'Fetch.enable' &&
        message.params?.patterns?.some((item) => item.resourceType === 'Document')
    );
    assert.ok(recording, 'the holder armed worker auto-attach on its session');
    assert.ok(guard, 'the guard enabled Document interception on its private session');
    proxy.withhold(
      (message) =>
        message.method === 'Fetch.requestPaused' &&
        message.params?.responseStatusCode !== undefined &&
        message.params?.request?.url === `${origin}/held`
    );
    proxy.withhold(
      (message) =>
        message.method === 'Target.attachedToTarget' &&
        message.params?.targetInfo?.type === 'worker'
    );
    await observer.send(
      'Runtime.evaluate',
      { expression: 'window.begin()', returnByValue: true },
      driver
    );
    const response = await within(
      'the ordinary response pause',
      30000,
      proxy.withheldMatching(
        (message) =>
          message.method === 'Fetch.requestPaused' &&
          message.params?.request?.url === `${origin}/held`
      )
    );
    let terminalResponse;
    const heldRequest = (params) => params.requestId === response.params.networkId;
    for (const method of ['Network.loadingFinished', 'Network.loadingFailed']) {
      observer.event(method, driver, heldRequest).seen.then((params) => {
        terminalResponse = { method, error: params.errorText };
      });
    }
    const worker = await within(
      'the worker waiting for the debugger',
      30000,
      proxy.withheldMatching(
        (message) =>
          message.method === 'Target.attachedToTarget' &&
          message.params?.targetInfo?.type === 'worker'
      )
    );
    const protectedDocumentPause = (message) =>
      message.method === 'Fetch.requestPaused' &&
      message.params?.resourceType === 'Document' &&
      message.params?.responseStatusCode === undefined &&
      String(message.params?.request?.url).startsWith('http://seven.sliccy.ai:');
    if (mode === 'graceful-visible') proxy.withhold(protectedDocumentPause);
    else proxy.withhold((message) => typeof message.method === 'string');
    await observer.send(
      'Runtime.evaluate',
      {
        expression: `setTimeout(() => { location.href = ${JSON.stringify(protectedUrl)} }, 0); true`,
        returnByValue: true,
      },
      driver
    );
    const document = await within(
      'the protected Document pause',
      30000,
      proxy.withheldMatching(protectedDocumentPause)
    );
    report.pauses = {
      responseOnRecording: response.sessionId === recording,
      responseStatus: response.params.responseStatusCode,
      documentOnGuard: document.sessionId === guard,
      workerWaiting: worker.params.waitingForDebugger === true,
      workerOnRecording: worker.sessionId === recording,
    };
    report.sessions = [
      ...new Set([
        ...connection.commands.map((message) => message.sessionId),
        worker.params.sessionId,
      ]),
    ].filter(Boolean);
    const checkpoint = JSON.parse(await readFile(file, 'utf8'));
    report.checkpointEntries = checkpoint.log.entries.length;
    const outcomes = () => ({
      response:
        hits.ordinary.find((hit) => hit.startsWith('/outcome/response-')) ??
        terminalResponse ??
        null,
      document: hits.protected.includes('/doc') ? '/doc' : null,
      worker:
        hits.ordinary.find((hit) => hit === '/outcome/worker-running' || hit === '/worker-fetch') ??
        null,
    });
    const beforeDisconnect = outcomes();
    let stopRequestedAt;
    const started = Date.now();
    if (mode === 'forced') {
      await within(
        'the injection',
        30000,
        proxy.injectOn((message) => message.method === 'Page.getFrameTree')
      );
    } else {
      stopRequestedAt = Date.now();
      const stop = await harCommand(browser.wsUrl, ['har-stop'], home);
      report.stopCode = stop.code;
      report.stopMs = Date.now() - stopRequestedAt;
      report.stopStderr = stop.stderr.trim();
    }
    const ended = await within('holder exit', 120000, held.ended);
    await within(
      'the proxy to close the browser connection',
      30000,
      proxy.until(() => connection.closed)
    );
    report.closeMs = Date.now() - started;
    if (holderEndTime) {
      const timeline = holderTimeline(
        proxy.connections,
        started,
        stopRequestedAt,
        await holderEndTime
      );
      console.log(`HAR-RECEIVE-CHROME-TIMELINE mode=${mode} ${JSON.stringify(timeline)}`);
    }
    const stopped = held.events().at(-1);
    report.reason = stopped?.reason;
    report.exit = ended.code;
    report.stoppedEntries = stopped?.entries;
    report.after = connection.fromHolder.after;
    report.warnings = ended.stderr.split('\n').filter((text) => text.includes('receive limit'));
    const afterDisconnect = await settle(SETTLE_MS, () => {
      const observed = outcomes();
      return { settled: Object.values(observed).every(Boolean), observed };
    });
    report.disconnectOutcomes = { beforeDisconnect, afterDisconnect: afterDisconnect.observed };
    await observer.send('Target.detachFromTarget', { sessionId: driver });
    const detachedAt = Date.now();
    report.attachedAfter = await settle(SETTLE_MS, async () => {
      const { targetInfo } = await observer.send('Target.getTargetInfo', { targetId: target });
      return { settled: targetInfo.attached === false, attached: targetInfo.attached };
    }).then((found) => found.attached);
    for (const session of report.sessions)
      report.deadSessions.push(
        await probe(
          observer.send('Runtime.evaluate', { expression: '1', returnByValue: true }, session)
        )
      );
    const { sessionId: look } = await observer.send('Target.attachToTarget', {
      targetId: target,
      flatten: true,
    });
    const final = await settle(SETTLE_MS, async () => {
      const read = await observePage(
        observer.send(
          'Runtime.evaluate',
          {
            expression: 'JSON.stringify({href: location.href, outcomes: window.outcomes ?? null})',
            returnByValue: true,
          },
          look
        )
      );
      return { ...read, settled: read.resolved && read.href !== `${origin}/page` };
    });
    report.settleMs = Date.now() - detachedAt;
    report.navigation = final.settled ? 'left' : 'unresolved';
    report.href = final.resolved ? final.href : `unresolved:${final.why}`;
    report.held = final.outcomes?.held ?? null;
    report.worker = final.outcomes?.worker ?? null;
    report.protectedHits = counts(hits.protected);
    report.ordinaryHits = counts(hits.ordinary);
    const archive = JSON.parse(await readFile(file, 'utf8'));
    report.archiveEntries = archive.log.entries.length;
    report.archive = archive;
    report.checkpoint = checkpoint;
    const acknowledged = await harCommand(browser.wsUrl, ['har-stop'], home);
    report.acknowledged = acknowledged.code === 0 ? JSON.parse(acknowledged.stdout) : null;
    report.stopped = stopped;
    console.log(line(report));
    return report;
  } catch (error) {
    console.log(line(report));
    const output = held?.output();
    error.message = [
      error.message,
      `report: ${JSON.stringify({ ...report, archive: undefined, checkpoint: undefined })}`,
      `holder stdout:\n${output?.stdout ?? ''}`,
      `holder stderr:\n${output?.stderr ?? ''}`,
    ].join('\n');
    throw error;
  } finally {
    held?.child.kill('SIGKILL');
    await proxy?.close();
    observer?.close();
    await browser?.close();
    await fixture.close();
    await rm(home, { recursive: true, force: true });
  }
}

test('a receive limit forced by a frame above 12 MiB with response, document and worker pauses outstanding ends the holder with receive-limit, leaves the tab unattached and keeps the archive equal to the acknowledgement', {
  timeout: 600000,
}, async (t) => {
  let baseline = null;
  try {
    baseline = await scenario('graceful');
    t.diagnostic(
      `baseline graceful stop, observed and not asserted: har-stop code ${baseline.stopCode} after ${baseline.stopMs} ms (${baseline.stopStderr}); holder reason ${baseline.reason}, exit ${baseline.exit}`
    );
  } catch (error) {
    t.diagnostic(
      `baseline graceful stop unresolved, not asserted: ${String(error.message).split('\n')[0]}`
    );
  }
  const forced = await scenario('forced');
  assert.equal(forced.exit, 0);
  assert.equal(forced.reason, 'receive-limit');
  assert.deepEqual(forced.warnings, [WARNING]);
  assert.equal(forced.stopped.error, undefined);
  assert.equal(forced.after, 0);
  assert.deepEqual(forced.pauses, {
    responseOnRecording: true,
    responseStatus: 200,
    documentOnGuard: true,
    workerWaiting: true,
    workerOnRecording: true,
  });
  assert.equal(forced.attachedAfter, false);
  assert.ok(forced.deadSessions.length >= 3, JSON.stringify(forced.sessions));
  t.diagnostic(
    `observed session probes: ${forced.deadSessions.join(',')}; only an explicit CDP error counts as refused, a timeout or unreadable reply is unresolved`
  );
  assert.ok(
    !forced.deadSessions.includes('answered'),
    `observation: no holder session answered a probe after the close: ${forced.deadSessions.join(',')}`
  );
  const extra = Object.keys(forced.protectedHits).filter(
    (pathname) => !(pathname in (baseline?.protectedHits ?? {}))
  );
  t.diagnostic(
    `diagnostic only, not asserted: sampled protected paths forced=${JSON.stringify(forced.protectedHits)} baseline=${JSON.stringify(baseline?.protectedHits ?? 'unresolved')} forcedOnly=${JSON.stringify(extra)} navigation forced=${forced.navigation} baseline=${baseline?.navigation}`
  );
  assert.equal(
    forced.archiveEntries,
    forced.stoppedEntries,
    'the final archive entry count equals the stopped event entry count'
  );
  assert.deepEqual(
    forced.acknowledged,
    forced.stopped,
    'the har-stop acknowledgement equals the stopped event'
  );
  assert.ok(
    forced.archiveEntries >= forced.checkpointEntries,
    'the final archive has at least as many entries as the pre-close checkpoint'
  );
  const urls = (har) => har.log.entries.map((entry) => entry.request.url);
  assert.deepEqual(
    urls(forced.archive).slice(0, forced.checkpointEntries),
    urls(forced.checkpoint),
    'the pre-close checkpoint request URLs are a prefix of the final archive request URLs; entry contents are not compared'
  );
  assert.ok(
    !urls(forced.archive).some((url) => url.endsWith('/held') || url.includes('seven.sliccy.ai'))
  );
  try {
    await scenario('graceful-visible');
  } catch (error) {
    t.diagnostic(
      `graceful-visible observation unresolved, not asserted: ${String(error.message).split('\n')[0]}`
    );
  }
});
