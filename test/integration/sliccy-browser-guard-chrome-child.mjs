import assert from 'node:assert/strict';
import { appendFile, mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import browser, { REFUSAL, resolveCdpEndpoint } from '../../packages/sliccy-browser/src/browser.js';
import { connect } from '../../packages/sliccy-browser/src/connect.js';

const site = process.env.GUARD_SITE;
const seven = process.env.GUARD_SEVEN;
const slack = process.env.GUARD_SLACK;
const edge = process.env.GUARD_EDGE;
const protectedWs = process.env.GUARD_PROTECTED_WS;
const allowedWs = process.env.GUARD_ALLOWED_WS;
const secretFile = process.env.GUARD_SECRET_FILE;
const earlyTargetId = process.env.GUARD_EARLY_TARGET;
const earlyAllowedTargetId = process.env.GUARD_EARLY_ALLOWED_TARGET;
const sevenTargetId = process.env.GUARD_SEVEN_TARGET;
const logPath = process.env.GUARD_LOG;
const started = Date.now();
const trace = [];

function mark(step, extra = {}, at = Date.now()) {
  trace.push({ t: at - started, step, ...extra });
}

function capture(lines) {
  return (...args) => {
    const entry = { t: Date.now() - started, line: args.map(String).join(' ') };
    lines.push(entry);
    trace.push(entry);
  };
}

async function log(line) {
  await appendFile(logPath, `${line}\n`);
}

function delay(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function waitFor(predicate, label, ms = 8000) {
  const deadline = Date.now() + ms;
  while (Date.now() < deadline) {
    if (await predicate()) return;
    await delay(50);
  }
  throw new Error(label);
}

async function expectRefuse(label, work) {
  await assert.rejects(work, { message: REFUSAL }, label);
  await log(`refuse:${label}`);
}

async function reportedTarget(targetId) {
  const client = await connect({ url: (await resolveCdpEndpoint()).url });
  try {
    const { targetInfos } = await client.send('Target.getTargets');
    return (targetInfos ?? []).find((info) => info?.targetId === targetId) ?? null;
  } finally {
    client.close();
  }
}

async function watchTarget(targetId) {
  const client = await connect({ url: (await resolveCdpEndpoint()).url });
  const infos = [];
  const record = (method) => (message) => {
    const info = message?.params?.targetInfo;
    if ((info?.targetId ?? message?.params?.targetId) !== targetId) return;
    infos.push({
      t: Date.now() - started,
      method,
      type: info?.type,
      url: info?.url,
      attached: info?.attached,
    });
  };
  for (const method of [
    'Target.targetCreated',
    'Target.targetInfoChanged',
    'Target.targetDestroyed',
  ]) {
    client.on(method, record(method));
  }
  try {
    await client.send('Target.setDiscoverTargets', { discover: true }, undefined, 5000);
  } catch (cause) {
    client.close();
    throw cause;
  }
  return { infos, close: () => client.close() };
}

async function watchSafely(targetId) {
  try {
    return await watchTarget(targetId);
  } catch (cause) {
    return { infos: [{ t: Date.now() - started, error: String(cause) }], close() {} };
  }
}

async function probeRefusal(targetId) {
  const tries = [];
  const deadline = Date.now() + 2000;
  while (Date.now() < deadline) {
    const t = Date.now() - started;
    try {
      tries.push({ t, href: await browser.eval(targetId, 'location.href') });
      break;
    } catch (error) {
      tries.push({ t, error: String(error?.message ?? error) });
    }
    await delay(100);
  }
  return tries;
}

async function reportRefusal(step, targetId, work, infos = []) {
  const began = Date.now() - started;
  try {
    return await work();
  } catch (error) {
    if (String(error?.message).includes(REFUSAL)) {
      const refused = Date.now() - started;
      const at = new Date().toISOString();
      const target = await reportedTarget(targetId).catch((cause) => ({ error: String(cause) }));
      const probe = await probeRefusal(targetId).catch((cause) => [{ error: String(cause) }]);
      process.stderr.write(
        `${JSON.stringify({ step, targetId, at, began, refused, target, infos, probe })}\n`
      );
    }
    throw error;
  }
}

async function main() {
  await mkdir(path.dirname(logPath), { recursive: true });
  await writeFile(logPath, '');

  await expectRefuse('first-eval-seven', () => browser.eval(sevenTargetId, '1+1'));
  await expectRefuse('first-cookie-seven', () => browser.cookie(sevenTargetId, 'seven_session'));
  await expectRefuse('first-localStorage-seven', () =>
    browser.localStorage(sevenTargetId, 'canary')
  );
  await expectRefuse('first-fetch-seven', () => browser.fetch(sevenTargetId, `${seven}/ping`));

  assert.equal(await browser.findTab({ urlMatch: '^file:' }), null);
  assert.equal(await browser.findTab({ urlMatch: '^chrome://settings' }), null);
  await expectRefuse('file-ensureTab', () => browser.ensureTab(pathToFileURL(secretFile).href));
  await expectRefuse('chrome-settings-ensureTab', () => browser.ensureTab('chrome://settings/'));

  const framed = await browser.ensureTab(`${site}/framed-seven`, {
    matchUrl: '/framed-seven$',
  });
  assert.equal(await browser.cookie(framed, 'seven_session'), null);
  await browser.eval(
    framed,
    `document.body.innerHTML=${JSON.stringify(`<iframe src="${seven}/landing"></iframe>`)}`
  );
  await delay(500);
  assert.equal(await browser.cookie(framed, 'seven_session'), null);
  await log('cookie:framed-empty');

  const probeHitsBefore = Number(
    await (await fetch(`${site}/hits?path=${encodeURIComponent('/probe-canary')}`)).text()
  );
  const based = await browser.ensureTab(`${site}/base-seven`, { matchUrl: '/base-seven$' });
  assert.equal(await browser.eval(based, 'document.baseURI'), 'https://seven.sliccy.ai/');
  await expectRefuse('fetch-base-href', () => browser.fetch(based, '/probe-canary'));
  const probeHitsAfter = Number(
    await (await fetch(`${site}/hits?path=${encodeURIComponent('/probe-canary')}`)).text()
  );
  assert.equal(probeHitsAfter, probeHitsBefore);
  await log('fetch:base-no-request');

  await expectRefuse('ensureTab-seven', () => browser.ensureTab(`${seven}/landing`));
  await expectRefuse('ensureTab-redirect-seven', () =>
    browser.ensureTab(`${site}/redirect-seven`, { matchUrl: '/redirect-seven$' })
  );

  const earlyLogged = [];
  const write = console.log;
  console.log = capture(earlyLogged);
  let bare;
  let matched;
  try {
    mark('early-attach-start');
    bare = await browser.websocket
      .on(earlyTargetId)
      .filter({ parseAs: 'json' })
      .forward({ sink: 'log' });
    matched = await browser.websocket
      .on(earlyTargetId, { urlMatch: /sliccy\.ai/u })
      .filter({ parseAs: 'json' })
      .forward({ sink: 'log' });
    mark('early-attach-done');
    await browser.eval(earlyTargetId, 'window.__guardEarly.send("ping")');
    mark('early-ping-sent');
    await delay(800);
    mark('early-assert', { dropped: { bare: bare.dropped, matched: matched.dropped } });
    assert.equal(
      earlyLogged.some(({ line }) => line.includes('canary') || line.includes('"n":42')),
      false,
      JSON.stringify({ lines: earlyLogged, trace })
    );
    await log('websocket:early-dropped');
  } catch (error) {
    process.stderr.write(`${JSON.stringify({ step: 'early', trace })}\n`);
    throw error;
  } finally {
    console.log = write;
    await bare?.close();
    await matched?.close();
  }

  const earlyAllowedLogged = [];
  console.log = capture(earlyAllowedLogged);
  let earlyAllowedHandle;
  let tracing = true;
  try {
    mark('early-allowed-socket-open', {}, Number(process.env.GUARD_EARLY_ALLOWED_OPENED_AT));
    mark('early-allowed-attach-start');
    earlyAllowedHandle = await browser.websocket
      .on(earlyAllowedTargetId, {
        urlMatch: new RegExp(allowedWs.replace(/[.*+?^${}()|[\]\\]/gu, '\\$&')),
      })
      .filter({ parseAs: 'json', where: { kind: 'tick' } })
      .forward({ sink: 'log' });
    mark('early-allowed-attach-done');
    await browser.eval(earlyAllowedTargetId, 'window.__guardEarlyAllowed.send("ping")');
    mark('early-allowed-ping-sent');
    await delay(800);
    mark('early-allowed-assert', { dropped: { earlyAllowedHandle: earlyAllowedHandle.dropped } });
    const detail = JSON.stringify({ lines: earlyAllowedLogged, trace });
    assert.equal(
      earlyAllowedLogged.some(({ line }) => line.includes('"n":1') || line.includes('"n": 1')),
      false,
      detail
    );
    assert.ok(earlyAllowedHandle.dropped > 0, detail);
    tracing = false;
    await log('websocket:early-allowed-dropped');

    const reloadWatch = await watchSafely(earlyAllowedTargetId);
    try {
      await reportRefusal(
        'early-allowed-reload',
        earlyAllowedTargetId,
        () => browser.eval(earlyAllowedTargetId, 'location.reload()'),
        reloadWatch.infos
      );
      await delay(500);
      await waitFor(
        async () =>
          (await reportRefusal(
            'early-allowed-ready-state',
            earlyAllowedTargetId,
            () => browser.eval(earlyAllowedTargetId, 'document.readyState'),
            reloadWatch.infos
          )) === 'complete',
        'early allowed reload never completed'
      );
    } finally {
      reloadWatch.close();
    }
    earlyAllowedLogged.length = 0;
    await browser.evalAsync(
      earlyAllowedTargetId,
      `new Promise((resolve, reject) => {
        const ws = new WebSocket(${JSON.stringify(allowedWs)});
        const timer = setTimeout(() => reject(new Error('reload ws timeout')), 8000);
        ws.onerror = () => { clearTimeout(timer); reject(new Error('reload ws error')); };
        ws.onopen = () => { ws.send('ping'); clearTimeout(timer); resolve('opened'); };
      })`
    );
    await waitFor(
      () =>
        earlyAllowedLogged.some(({ line }) => line.includes('"n":1') || line.includes('"n": 1')),
      `reload allowed ws missed ${JSON.stringify(earlyAllowedLogged)}`
    );
    await log('websocket:reload-allowed');

    const protectedAfter = [];
    console.log = (...args) => {
      protectedAfter.push(args.map(String).join(' '));
    };
    const protectedHandle = await browser.websocket
      .on(earlyTargetId, { urlMatch: /sliccy\.ai/u })
      .filter({ parseAs: 'json' })
      .forward({ sink: 'log' });
    try {
      await browser.eval(earlyTargetId, 'window.__guardEarly.send("ping-again")');
      await delay(800);
      assert.equal(
        protectedAfter.some((line) => line.includes('canary') || line.includes('"n":42')),
        false
      );
      await log('websocket:protected-still-dropped');
    } finally {
      await protectedHandle.close();
    }
  } catch (error) {
    if (tracing) process.stderr.write(`${JSON.stringify({ step: 'early-allowed', trace })}\n`);
    throw error;
  } finally {
    console.log = write;
    await earlyAllowedHandle?.close();
  }

  const plain = await browser.ensureTab(`${site}/plain`, { matchUrl: '/plain$' });
  await browser.eval(plain, `location.href=${JSON.stringify(`${seven}/landing`)}`);
  await delay(400);
  await expectRefuse('nav-to-seven-eval', () => browser.eval(plain, '1+1'));
  await expectRefuse('nav-to-seven-cookie', () => browser.cookie(plain, 'seven_session'));

  const slackTab = await browser.findTab({
    domain: 'app.slack.com',
    urlMatch: /\/client\/[A-Z0-9]+/u,
  });
  assert.ok(slackTab?.targetId);
  const relative = await browser.fetch(slackTab, '/api/auth.test', { method: 'POST' });
  assert.equal(relative?.status, 200);
  assert.equal(relative?.body?.ok ?? relative?.body, true);
  const absolute = await browser.fetch(slackTab, edge);
  assert.equal(absolute?.status, 200);
  assert.equal(await browser.cookie(slackTab, 'd'), 'slack-d');
  assert.equal(await browser.localStorage(slackTab, 'localConfig_v2'), '{"ok":true}');
  await log('slack:positives');

  const allowedLogged = [];
  console.log = (...args) => {
    allowedLogged.push(args.map(String).join(' '));
  };
  let allowedHandle;
  try {
    const allowedTab = await browser.ensureTab(`${site}/plain2`, { matchUrl: '/plain2$' });
    allowedHandle = await browser.websocket
      .on(allowedTab, { urlMatch: new RegExp(allowedWs.replace(/[.*+?^${}()|[\]\\]/gu, '\\$&')) })
      .filter({ parseAs: 'json', where: { kind: 'tick' } })
      .forward({ sink: 'log' });
    await browser.evalAsync(
      allowedTab,
      `new Promise((resolve, reject) => {
        const ws = new WebSocket(${JSON.stringify(allowedWs)});
        const timer = setTimeout(() => reject(new Error('ws timeout')), 8000);
        ws.onerror = () => { clearTimeout(timer); reject(new Error('ws error')); };
        ws.onopen = () => { ws.send('ping'); clearTimeout(timer); resolve('opened'); };
      })`
    );
    await waitFor(
      () => allowedLogged.some((line) => line.includes('"n":1') || line.includes('"n": 1')),
      `allowed ws missed ${JSON.stringify(allowedLogged)}`
    );
    await log('websocket:allowed');
  } finally {
    console.log = write;
    await allowedHandle?.close();
  }

  assert.ok(protectedWs.includes('sliccy.ai'));
  assert.ok(slack.includes('app.slack.com'));
  await log('done');
  console.log('OK');
}

main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
