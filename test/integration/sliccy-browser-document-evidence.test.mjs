import assert from 'node:assert/strict';
import test from 'node:test';
import browser, { REFUSAL } from '../../packages/sliccy-browser/src/browser.js';
import { fakeCdp } from './fake-cdp.mjs';
import './watchdog.mjs';

const ordinary = 'https://ordinary.example/';
const seven = 'https://seven.sliccy.ai/doc';

async function fixture(t) {
  const peers = new Map();
  let read;
  const fake = await fakeCdp({
    intercept(message, send) {
      const owner = fake.calls.at(-1).target;
      if (message.method === 'Network.enable')
        peers.set(owner, { send, sessionId: message.sessionId });
      if (owner !== 'PAGE' || message.method !== 'Page.getFrameTree' || !read) return false;
      read((reply) => send({ id: message.id, sessionId: message.sessionId, ...reply }));
      return true;
    },
  });
  const tab = { targetId: 'PAGE', url: ordinary };
  fake.targets.push(tab, { targetId: 'KEEP', url: 'https://other.example/' });
  const previous = process.env.SLICC_CDP_URL,
    log = console.log,
    lines = [],
    handles = [];
  process.env.SLICC_CDP_URL = fake.url;
  console.log = (line) => lines.push(line);
  t.after(async () => {
    console.log = log;
    await Promise.all(handles.map((handle) => handle.close()));
    await new Promise((resolve) => setTimeout(resolve, 10));
    if (previous === undefined) delete process.env.SLICC_CDP_URL;
    else process.env.SLICC_CDP_URL = previous;
    await fake.close();
  });
  async function subscribe(target = tab) {
    const handle = await browser.websocket
      .on(target)
      .filter({ parseAs: 'text' })
      .forward({ sink: 'log' });
    handles.push(handle);
    return handle;
  }
  const emit = (method, params) => {
    const { send, sessionId } = peers.get('PAGE');
    send({ method, params, sessionId });
  };
  await subscribe('KEEP');
  const existing = await subscribe();
  return {
    tab,
    lines,
    existing,
    subscribe,
    emit,
    read(fn) {
      read = fn;
    },
    commit(frame) {
      tab.url = frame.url;
      tab.frame = frame;
      emit('Page.frameNavigated', { frame });
    },
    notice(url) {
      tab.url = url;
      emit('Target.targetInfoChanged', { targetInfo: { targetId: 'PAGE', type: 'page', url } });
    },
    announce(requestId) {
      emit('Network.webSocketCreated', { requestId, url: 'wss://ordinary.example/socket' });
    },
    tick(requestId) {
      emit('Network.webSocketFrameReceived', {
        requestId,
        response: { opcode: 1, payloadData: requestId },
      });
    },
    drain() {
      return browser.eval('KEEP', '1');
    },
  };
}

const error = { error: { code: -32000, message: 'frame origin unavailable' } };

test('a failed blank child read suppresses delivery; a recovery read must classify that child', async (t) => {
  const page = await fixture(t);
  page.announce('main');
  page.tick('main');
  await page.drain();
  assert.deepEqual(page.lines, ['main']);
  const failure = Promise.withResolvers();
  page.read((reply) => {
    reply(error);
    page.tick('main');
    failure.resolve();
  });
  const child = {
    id: 'CHILD',
    parentId: 'PAGE',
    loaderId: 'child-loader',
    url: 'about:srcdoc',
    securityOrigin: '',
  };
  page.emit('Page.frameNavigated', { frame: child });
  await failure.promise;
  await page.drain();
  assert.deepEqual(page.lines, ['main']);
  assert.equal(await browser.eval(page.tab, '1'), 'fake-eval');
  await assert.rejects(page.subscribe(), { message: REFUSAL });
  page.read((reply) =>
    reply({
      result: {
        frameTree: {
          frame: { id: 'PAGE', url: ordinary },
          childFrames: [{ frame: { ...child, securityOrigin: seven } }],
        },
      },
    })
  );
  await assert.rejects(page.subscribe(), { message: REFUSAL });
  page.tick('main');
  await page.drain();
  assert.deepEqual(page.lines, ['main']);
  page.emit('Page.frameDetached', { frameId: 'CHILD' });
  page.tick('main');
  await page.drain();
  assert.deepEqual(page.lines, ['main', 'main']);
});

test('a target notice during a failed origin read cannot retire its blank document; a new loader can', async (t) => {
  const page = await fixture(t);
  page.commit({ id: 'PAGE', loaderId: 'blank-loader', url: 'about:blank' });
  const pending = Promise.withResolvers();
  page.read((reply) => pending.resolve(reply));
  page.emit('Page.frameAttached', { frameId: 'CHILD', parentFrameId: 'PAGE' });
  const reply = await pending.promise;
  page.notice(ordinary + 'pending');
  reply(error);
  await page.drain();
  assert.ok(!(await browser.websocket.list()).some((sub) => sub.id === page.existing.id));
  let retries = 0;
  page.read((done) => {
    retries++;
    done(error);
  });
  await assert.rejects(browser.eval(page.tab, '1'), { message: REFUSAL });
  const before = retries;
  page.commit({ id: 'PAGE', loaderId: 'ordinary-loader', url: ordinary, securityOrigin: ordinary });
  await page.drain();
  assert.equal(await browser.eval(page.tab, '1'), 'fake-eval');
  await page.subscribe();
  assert.equal(retries, before);
});

test('a sealed commit retires subscriptions and old or sealed-period sockets, not merely their current delivery', async (t) => {
  const page = await fixture(t);
  page.announce('before');
  page.tick('before');
  await page.drain();
  assert.deepEqual(page.lines, ['before']);
  const frame = {
    id: 'PAGE',
    loaderId: 'error-loader',
    url: 'chrome-error://chromewebdata/',
    unreachableUrl: seven,
    securityOrigin: '://',
  };
  page.commit(frame);
  page.announce('during');
  page.tick('before');
  page.tick('during');
  page.notice(ordinary + 'pending');
  await page.drain();
  assert.ok(!(await browser.websocket.list()).some((sub) => sub.id === page.existing.id));
  assert.deepEqual(page.lines, ['before']);
  await assert.rejects(browser.eval(page.tab, '1'), { message: REFUSAL });
  await assert.rejects(page.subscribe(), { message: REFUSAL });
  page.commit({ ...frame, unreachableUrl: undefined });
  await page.drain();
  await assert.rejects(browser.eval(page.tab, '1'), { message: REFUSAL });
  page.announce('still-sealed');
  page.commit({ id: 'PAGE', loaderId: 'new-loader', url: ordinary, securityOrigin: ordinary });
  await page.drain();
  await page.subscribe();
  page.tick('before');
  page.tick('during');
  page.tick('still-sealed');
  page.announce('fresh');
  page.tick('fresh');
  await page.drain();
  assert.deepEqual(page.lines, ['before', 'fresh']);
});
