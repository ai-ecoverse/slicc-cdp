import assert from 'node:assert/strict';
import path from 'node:path';
import { installBrowser } from '../../src/browser.js';
import { launchBrowser } from './browser.mjs';
import { chromeTest as test } from './chrome-policy.mjs';
import { nativeRunner } from './runners.mjs';
import './watchdog.mjs';

const exe = (name) =>
  path.resolve('target/debug', process.platform === 'win32' ? `${name}.exe` : name);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const describe = (info) =>
  JSON.stringify({
    type: info.type,
    subtype: info.subtype,
    url: info.url,
    title: info.title,
    opener: Boolean(info.openerId),
    parent: Boolean(info.parentFrameId),
  });

async function connect(url) {
  const socket = new WebSocket(url);
  await new Promise((resolve, reject) => {
    socket.addEventListener('open', resolve, { once: true });
    socket.addEventListener('error', reject, { once: true });
  });
  const pending = new Map();
  const events = [];
  let next = 0;
  socket.addEventListener('message', ({ data }) => {
    const message = JSON.parse(data);
    if (message.id) pending.get(message.id)?.(message);
    else events.push(message);
  });
  const send = (method, params = {}, sessionId) =>
    new Promise((resolve) => {
      const id = ++next;
      const timer = setTimeout(() => resolve({ error: { message: 'timeout' } }), 15000);
      pending.set(id, (message) => {
        clearTimeout(timer);
        pending.delete(id);
        resolve(message);
      });
      socket.send(JSON.stringify({ id, method, params, sessionId }));
    });
  return { events, send, close: () => socket.close() };
}

async function list(raw, label, when) {
  const reply = await raw.send('Target.getTargets', { filter: [{}] });
  assert.ok(reply.result, JSON.stringify(reply));
  const infos = reply.result.targetInfos;
  const ids = new Set(infos.map((info) => info.targetId));
  for (const info of infos) console.log(`${label} getTargets-${when} ${describe(info)}`);
  const unlisted = infos.map((info) => info.openerId).filter((id) => id && !ids.has(id));
  for (const targetId of new Set(unlisted)) {
    const found = await raw.send('Target.getTargetInfo', { targetId });
    console.log(
      `${label} unlisted-opener-${when} ${found.result ? describe(found.result.targetInfo) : found.error.message}`
    );
  }
}

for (const version of ['158.0.8127.107', '159.0.8154.59']) {
  for (const headless of [false, true]) {
    const mode = headless ? 'headless' : 'headed';
    for (const without of ['tab', 'page']) {
      measure(version, headless, mode, without);
    }
  }
}

function measure(version, headless, mode, without) {
  test(`target inventory after chrome://settings on ${version} ${mode} without ${without}`, {
    timeout: 300000,
  }, async () => {
    const { executable } = await installBrowser({ version });
    const previous = process.env.CHROMIUM_EXECUTABLE;
    process.env.CHROMIUM_EXECUTABLE = executable;
    const label = `INVENTORY chrome=${version} mode=${mode} attach=without-${without}`;
    let browser;
    let raw;
    try {
      browser = await launchBrowser([], { headless });
      raw = await connect(browser.wsUrl);
      const discover = await raw.send('Target.setDiscoverTargets', {
        discover: true,
        filter: [{}],
      });
      const attach = await raw.send('Target.setAutoAttach', {
        autoAttach: true,
        waitForDebuggerOnStart: false,
        flatten: true,
        filter: [{ type: without, exclude: true }, {}],
      });
      console.log(
        `${label} setDiscoverTargets=${discover.error?.message ?? 'ok'} setAutoAttach=${attach.error?.message ?? 'ok'}`
      );
      assert.equal(attach.error, undefined);
      await sleep(3000);
      await list(raw, label, 'before');
      const created = await raw.send('Target.createTarget', {
        url: 'chrome://settings/',
        background: false,
      });
      assert.ok(created.result?.targetId, JSON.stringify(created));
      await sleep(10000);
      await list(raw, label, 'after');
      const seen = new Set(
        raw.events
          .filter((event) => event.params?.targetInfo)
          .map((event) => `${event.method} ${describe(event.params.targetInfo)}`)
      );
      for (const line of seen) console.log(`${label} event ${line}`);
      const native = nativeRunner(exe('playwright-cli'), exe('curlwright'), browser.wsUrl);
      const listed = await native.playwright(['tab-list'], await native.fresh());
      console.log(`${label} guarded-tab-list ${JSON.stringify(listed).slice(0, 4000)}`);
    } finally {
      raw?.close();
      await browser?.close();
      if (previous === undefined) delete process.env.CHROMIUM_EXECUTABLE;
      else process.env.CHROMIUM_EXECUTABLE = previous;
    }
  });
}
