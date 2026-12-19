import './ports.mjs';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { createServer as createHttp } from 'node:http';
import { createServer as createHttps } from 'node:https';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { installBrowser } from '../../src/browser.js';
import { launchBrowser, rawSocket } from './browser.mjs';
import { nativeRunner } from './runners.mjs';

const exe = (name) =>
  path.resolve('target/debug', process.platform === 'win32' ? `${name}.exe` : name);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const started = () => performance.now();
const since = (at) => Math.round(performance.now() - at);
const reason = (error) =>
  String(error?.message ?? error)
    .replaceAll(/[\r\n]+/g, ' ')
    .replaceAll(/wss?:\/\/[^\s"']+/g, '[websocket]')
    .slice(0, 300);
let label = 'setup';
const fact = (probe, fields) =>
  console.log(`FRONT-SIGNAL-PROBE ${JSON.stringify({ case: label, probe, ...fields })}`);

const PAGE = (name) =>
  `<!doctype html><title>${name}</title><style>body{margin:0;height:4000px}#go{position:absolute;left:0;top:0;width:300px;height:150px}</style><button id="go">Go</button><script>window.events=[];for(const type of ['wheel','mousedown','mouseup','click','keydown','keyup','visibilitychange','focus','blur'])addEventListener(type,(e)=>events.push({type:e.type,trusted:e.isTrusted,state:document.visibilityState}),true);</script>`;

function pages(name) {
  return (req, res) => {
    res.setHeader('content-type', 'text/html');
    res.setHeader('cache-control', 'no-store');
    res.end(PAGE(`${name}${new URL(req.url, 'http://x').pathname}`));
  };
}

function httpSite() {
  const server = createHttp(pages('site'));
  return new Promise((resolve) =>
    server.listen(0, '127.0.0.1', () =>
      resolve({
        origin: `http://127.0.0.1:${server.address().port}`,
        close: () => {
          server.closeAllConnections();
          return new Promise((done) => server.close(done));
        },
      })
    )
  );
}

function sevenSite() {
  const scratch = mkdtempSync(path.join(tmpdir(), 'slicc-front-probe-'));
  const key = path.join(scratch, 'key.pem');
  const cert = path.join(scratch, 'cert.pem');
  execFileSync(
    'openssl',
    ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-keyout', key, '-out', cert].concat([
      '-days',
      '1',
      '-subj',
      '/CN=seven.sliccy.ai',
    ]),
    { stdio: 'ignore' }
  );
  const server = createHttps({ key: readFileSync(key), cert: readFileSync(cert) }, pages('seven'));
  return new Promise((resolve) =>
    server.listen(0, '127.0.0.1', () =>
      resolve({
        port: server.address().port,
        close: async () => {
          server.closeAllConnections();
          await new Promise((done) => server.close(done));
          rmSync(scratch, { recursive: true, force: true });
        },
      })
    )
  );
}

function within(promise, ms) {
  const at = started();
  const outcome = { settled: false };
  const late = promise.then(
    (value) => {
      outcome.settled = true;
      outcome.lateMs = since(at);
      return { ok: true, value };
    },
    (error) => {
      outcome.settled = true;
      outcome.lateMs = since(at);
      return { ok: false, error: reason(error) };
    }
  );
  const timer = sleep(ms).then(() => ({ unresolved: true }));
  return Promise.race([late, timer]).then((first) => ({
    ...first,
    ms: since(at),
    outcome,
    late,
  }));
}

async function session(raw, targetId) {
  const { sessionId } = await raw.send('Target.attachToTarget', { targetId, flatten: true });
  return sessionId;
}

async function detach(raw, sessionId) {
  await raw.send('Target.detachFromTarget', { sessionId }).catch(() => {});
}

const FRAMES =
  'new Promise((resolve) => { const t0 = performance.now(); let n = 0; let first = null; let ticks = 0; const tick = () => { n++; if (first === null) first = Math.round(performance.now() - t0); if (performance.now() - t0 < 600) requestAnimationFrame(tick); }; requestAnimationFrame(tick); const timer = () => { ticks++; if (performance.now() - t0 < 600) setTimeout(timer, 50); }; setTimeout(timer, 50); setTimeout(() => resolve({ n, first, ticks, at: Math.round(performance.now() - t0) }), 700); })';

async function signals(raw, targetId, name) {
  const row = { tab: name };
  let sessionId;
  try {
    sessionId = await session(raw, targetId);
    const tree = await raw.send('Page.getFrameTree', {}, sessionId);
    const frameId = tree.frameTree.frame.id;
    const world = await raw.send(
      'Page.createIsolatedWorld',
      { frameId, worldName: 'slicc-front-probe' },
      sessionId
    );
    const contextId = world.executionContextId;
    const isolated = await raw.send(
      'Runtime.evaluate',
      { expression: 'document.visibilityState', contextId, returnByValue: true },
      sessionId
    );
    row.isolatedVisibility = isolated.result?.value;
    const main = await raw.send(
      'Runtime.evaluate',
      {
        expression:
          '({ visibility: document.visibilityState, hidden: document.hidden, focus: document.hasFocus(), inner: [innerWidth, innerHeight], outer: [outerWidth, outerHeight], screen: [screenX, screenY] })',
        returnByValue: true,
      },
      sessionId
    );
    Object.assign(row, main.result?.value ?? {});
    const frames = await within(
      raw.send(
        'Runtime.evaluate',
        { expression: FRAMES, contextId, returnByValue: true, awaitPromise: true },
        sessionId
      ),
      5000
    );
    row.rafIsolated = frames.ok
      ? frames.value.result?.value
      : frames.unresolved
        ? 'unresolved'
        : frames.error;
    row.rafMs = frames.ms;
  } catch (error) {
    row.error = reason(error);
  } finally {
    if (sessionId) await detach(raw, sessionId);
  }
  try {
    const { targetInfo } = await raw.send('Target.getTargetInfo', { targetId });
    row.info = {
      ...targetInfo,
      url: targetInfo.url.replace(/\d{4,5}/, 'PORT'),
      targetId: undefined,
    };
  } catch (error) {
    row.infoError = reason(error);
  }
  try {
    row.window = await raw.send('Browser.getWindowForTarget', { targetId });
  } catch (error) {
    row.windowError = reason(error);
  }
  return row;
}

async function capture(raw, targetId, name, ms = 3000) {
  const sessionId = await session(raw, targetId);
  const shot = await within(raw.send('Page.captureScreenshot', { format: 'png' }, sessionId), ms);
  const row = {
    tab: name,
    answered: shot.ok === true,
    error: shot.error,
    unresolved: Boolean(shot.unresolved),
    ms: shot.ms,
    bytes: shot.ok ? shot.value.data.length : undefined,
  };
  return { row, sessionId, pending: shot.unresolved ? shot : null };
}

async function all(raw, tabs, phase) {
  for (const [name, id] of Object.entries(tabs))
    fact('signals', { phase, ...(await signals(raw, id, name)) });
}

async function targets(raw, phase) {
  const { targetInfos } = await raw.send('Target.getTargets');
  fact('targets', {
    phase,
    order: targetInfos.map((info) => ({
      type: info.type,
      title: info.title,
      attached: info.attached,
      keys: Object.keys(info).sort().join(','),
      subtype: info.subtype,
    })),
  });
}

async function emulate(wsUrl, tabs) {
  const bios = await rawSocket(wsUrl);
  const held = {};
  for (const [name, id] of Object.entries(tabs)) {
    const sessionId = await session(bios, id);
    const reply = await within(
      bios.send('Emulation.setFocusEmulationEnabled', { enabled: true }, sessionId),
      5000
    );
    held[name] = sessionId;
    fact('emulate', { tab: name, ok: reply.ok === true, error: reply.error, ms: reply.ms });
  }
  return { bios, held };
}

async function input(raw, targetId, name) {
  const sessionId = await session(raw, targetId);
  const rows = {};
  try {
    await raw.send(
      'Runtime.evaluate',
      { expression: 'window.events.length = 0; scrollTo(0, 0)', returnByValue: true },
      sessionId
    );
    const wheel = await within(
      raw.send(
        'Input.dispatchMouseEvent',
        { type: 'mouseWheel', x: 150, y: 300, deltaX: 0, deltaY: 200 },
        sessionId
      ),
      4000
    );
    rows.wheel = {
      ok: wheel.ok === true,
      unresolved: Boolean(wheel.unresolved),
      error: wheel.error,
      ms: wheel.ms,
    };
    const down = await within(
      raw.send(
        'Input.dispatchMouseEvent',
        { type: 'mousePressed', x: 50, y: 50, button: 'left', buttons: 1, clickCount: 1 },
        sessionId
      ),
      4000
    );
    const up = await within(
      raw.send(
        'Input.dispatchMouseEvent',
        { type: 'mouseReleased', x: 50, y: 50, button: 'left', buttons: 0, clickCount: 1 },
        sessionId
      ),
      4000
    );
    rows.click = {
      down: { ok: down.ok === true, unresolved: Boolean(down.unresolved), ms: down.ms },
      up: { ok: up.ok === true, unresolved: Boolean(up.unresolved), ms: up.ms },
    };
    const key = await within(
      raw.send(
        'Input.dispatchKeyEvent',
        { type: 'keyDown', key: 'a', code: 'KeyA', text: 'a', windowsVirtualKeyCode: 65 },
        sessionId
      ),
      4000
    );
    rows.key = { ok: key.ok === true, unresolved: Boolean(key.unresolved), ms: key.ms };
    await within(
      raw.send(
        'Input.dispatchKeyEvent',
        { type: 'keyUp', key: 'a', code: 'KeyA', windowsVirtualKeyCode: 65 },
        sessionId
      ),
      4000
    );
    await sleep(500);
    const seen = await within(
      raw.send(
        'Runtime.evaluate',
        { expression: '({ events: window.events.splice(0), scrollY })', returnByValue: true },
        sessionId
      ),
      4000
    );
    rows.seen = seen.ok ? seen.value.result?.value : seen.unresolved ? 'unresolved' : seen.error;
  } catch (error) {
    rows.error = reason(error);
  } finally {
    await detach(raw, sessionId);
  }
  fact('input', { tab: name, ...rows });
}

async function inner(raw, targetId) {
  const sessionId = await session(raw, targetId);
  try {
    const read = await raw.send(
      'Runtime.evaluate',
      { expression: '[innerWidth, innerHeight, document.visibilityState]', returnByValue: true },
      sessionId
    );
    return read.result?.value;
  } finally {
    await detach(raw, sessionId);
  }
}

async function resize(raw, tabs, phase) {
  const first = Object.values(tabs)[0];
  try {
    const { windowId, bounds } = await raw.send('Browser.getWindowForTarget', { targetId: first });
    const before = {};
    for (const [name, id] of Object.entries(tabs)) before[name] = await inner(raw, id);
    const set = await within(
      raw.send('Browser.setWindowBounds', {
        windowId,
        bounds: { width: bounds.width - 160, height: bounds.height - 80 },
      }),
      4000
    );
    await sleep(1500);
    const after = {};
    for (const [name, id] of Object.entries(tabs)) after[name] = await inner(raw, id);
    fact('resize', { phase, bounds, set: set.ok === true, error: set.error, before, after });
    await within(
      raw.send('Browser.setWindowBounds', {
        windowId,
        bounds: { width: bounds.width, height: bounds.height },
      }),
      4000
    );
    await sleep(500);
  } catch (error) {
    fact('resize', { phase, error: reason(error) });
  }
}

async function truth(raw, tabs, phase) {
  const row = {};
  for (const [name, id] of Object.entries(tabs)) {
    try {
      row[name] = (await inner(raw, id))?.[2];
    } catch (error) {
      row[name] = reason(error);
    }
  }
  fact('truth', { phase, ...row });
}

async function signalRows(browser, raw, site) {
  const { targetId: front } = await raw.send('Target.createTarget', {
    url: 'https://seven.sliccy.ai/front',
    background: false,
  });
  const { targetInfos } = await raw.send('Target.getTargets');
  for (const info of targetInfos)
    if (info.type === 'page' && info.url === 'about:blank')
      await raw.send('Target.closeTarget', { targetId: info.targetId }).catch(() => {});
  const back = await raw.open(`${site.origin}/back`);
  const other = await raw.open(`${site.origin}/other`);
  await sleep(1000);
  const tabs = { front, back, other };
  await targets(raw, 'none');
  await all(raw, tabs, 'none');
  for (const [name, id] of Object.entries(tabs)) {
    const shot = await capture(raw, id, name);
    fact('capture', { phase: 'none', ...shot.row });
    if (shot.pending) {
      const settled = await within(shot.pending.late, 5000);
      fact('capture-late', {
        phase: 'none',
        tab: name,
        unresolved: Boolean(settled.unresolved),
        ...shot.pending.outcome,
      });
    }
    await detach(raw, shot.sessionId);
  }
  await input(raw, back, 'back');
  await resize(raw, tabs, 'none');

  const { bios } = await emulate(browser.wsUrl, { back, other });
  await sleep(500);
  await all(raw, tabs, 'back');
  const pending = await capture(raw, back, 'back');
  fact('capture', { phase: 'back', ...pending.row });
  const otherShot = await capture(raw, other, 'other');
  fact('capture', { phase: 'back', ...otherShot.row });
  await input(raw, back, 'back');
  await resize(raw, tabs, 'back');

  const frontSession = await session(bios, front);
  const frontEmulated = await within(
    bios.send('Emulation.setFocusEmulationEnabled', { enabled: true }, frontSession),
    5000
  );
  fact('emulate', { tab: 'front', ok: frontEmulated.ok === true, error: frontEmulated.error });
  await sleep(500);
  await targets(raw, 'all');
  await all(raw, tabs, 'all');

  await raw.send('Target.activateTarget', { targetId: back });
  await sleep(700);
  fact('capture-late', { phase: 'after-activate-back', tab: 'back', ...pending.outcome });
  if (pending.pending) {
    const settled = await within(pending.pending.late, 3000);
    fact('capture-late', {
      phase: 'after-activate-back-wait',
      tab: 'back',
      unresolved: Boolean(settled.unresolved),
      ...pending.pending.outcome,
    });
  }
  fact('capture-late', {
    phase: 'after-activate-back',
    tab: 'other',
    ...otherShot.outcome,
    pending: Boolean(otherShot.pending),
    lateOutcome: otherShot.pending?.outcome,
  });
  await all(raw, tabs, 'activated-back');
  const again = await capture(raw, back, 'back');
  fact('capture', { phase: 'activated-back', ...again.row });
  await detach(raw, again.sessionId);

  await raw.send('Target.activateTarget', { targetId: front });
  await sleep(700);
  await all(raw, tabs, 'activated-front');
  await detach(raw, pending.sessionId);
  await detach(raw, otherShot.sessionId);

  bios.close();
  await sleep(700);
  await all(raw, tabs, 'released');
  for (const id of [back, other])
    await raw.send('Target.closeTarget', { targetId: id }).catch(() => {});
  return front;
}

async function cliRows(browser, raw, front, site) {
  const runner = nativeRunner(exe('playwright-cli'), exe('curlwright'), browser.wsUrl);
  const cwd = await runner.fresh();
  const other = await raw.open(`${site.origin}/cli-other`);
  const pw = async (args) => {
    const at = started();
    const result = await runner
      .playwright(args, cwd)
      .catch((error) => ({ code: 'killed', stdout: '', stderr: reason(error) }));
    return {
      code: result.code,
      ms: since(at),
      stdout: result.stdout.slice(0, 300),
      stderr: result.stderr.slice(0, 400),
    };
  };
  let tab;
  try {
    const opened = await pw(['open', `${site.origin}/cli`]);
    tab = opened.stdout.match(/targetId: ([^\]\s]+)/)?.[1];
    fact('cli', { step: 'open', ...opened, stdout: undefined, tab: Boolean(tab) });
    if (!tab) return;
    const tabs = { front, other, tab };
    await sleep(800);
    await truth(raw, tabs, 'cli-start');

    fact('cli', {
      step: 'screenshot-plain',
      ...(await pw(['screenshot', '--filename=plain.png'])),
    });
    await truth(raw, tabs, 'after-screenshot-plain');
    await raw.send('Target.activateTarget', { targetId: front });
    await sleep(500);

    for (const step of ['screenshot', 'mousewheel', 'resize', 'click']) {
      const { bios } = await emulate(browser.wsUrl, { tab, other });
      await sleep(500);
      let result;
      if (step === 'screenshot') result = await pw(['screenshot', `--filename=${step}.png`]);
      else if (step === 'mousewheel') {
        await pw(['mousemove', '150', '300']);
        result = await pw(['mousewheel', '0', '200']);
      } else if (step === 'resize') result = await pw(['resize', '700', '600']);
      else {
        const shot = await pw(['snapshot']);
        const ref = shot.stdout.match(/button "Go" \[ref=(e\d+)\]/)?.[1];
        result = ref ? await pw(['click', ref]) : { code: 'no-ref', stderr: shot.stderr };
      }
      fact('cli', { step: `${step}-emulated`, ...result });
      bios.close();
      await sleep(700);
      await truth(raw, tabs, `after-${step}-emulated`);
      try {
        const sessionId = await session(raw, tab);
        const seen = await raw.send(
          'Runtime.evaluate',
          {
            expression:
              '({ events: window.events.splice(0).map((e) => e.type + ":" + e.trusted + ":" + e.state).join(" "), scrollY, inner: [innerWidth, innerHeight] })',
            returnByValue: true,
          },
          sessionId
        );
        await detach(raw, sessionId);
        fact('cli-page', { step, ...seen.result?.value });
      } catch (error) {
        fact('cli-page', { step, error: reason(error) });
      }
      await raw.send('Target.activateTarget', { targetId: front });
      await sleep(500);
    }
  } finally {
    if (tab) await raw.send('Target.closeTarget', { targetId: tab }).catch(() => {});
    await raw.send('Target.closeTarget', { targetId: other }).catch(() => {});
    rmSync(cwd, { recursive: true, force: true });
  }
}

const chromes = new Map();
async function chrome(milestone) {
  if (!chromes.has(milestone)) {
    const at = started();
    const found = await installBrowser({ version: milestone });
    fact('install', {
      milestone,
      version: found.version,
      installed: found.installed,
      ms: since(at),
    });
    chromes.set(milestone, found.executable);
  }
  return chromes.get(milestone);
}

export async function probe(milestone, headless) {
  const name = `${milestone} ${headless ? 'headless' : 'headed'}`;
  label = name;
  const previous = process.env.CHROMIUM_EXECUTABLE;
  const site = await httpSite();
  const seven = await sevenSite();
  let browser;
  let raw;
  try {
    process.env.CHROMIUM_EXECUTABLE = await chrome(milestone);
    browser = await launchBrowser(
      [
        `--host-resolver-rules=MAP seven.sliccy.ai 127.0.0.1:${seven.port}`,
        '--ignore-certificate-errors',
        '--disable-features=HttpsUpgrades,HttpsFirstBalancedModeAutoEnable',
      ],
      { headless }
    );
    raw = await rawSocket(browser.wsUrl);
    const version = await raw.send('Browser.getVersion');
    fact('browser', {
      product: version.product,
      headless: browser.headless,
      platform: process.platform,
    });
    const front = await signalRows(browser, raw, site).catch(async (error) => {
      fact('error', { where: 'signals', error: reason(error) });
      return null;
    });
    if (front) {
      await cliRows(browser, raw, front, site).catch((error) =>
        fact('error', { where: 'cli', error: reason(error) })
      );
    }
  } catch (error) {
    fact('error', { where: 'launch', error: reason(error) });
    throw error;
  } finally {
    if (previous === undefined) delete process.env.CHROMIUM_EXECUTABLE;
    else process.env.CHROMIUM_EXECUTABLE = previous;
    raw?.close();
    await browser?.close();
    await seven.close();
    await site.close();
  }
}
