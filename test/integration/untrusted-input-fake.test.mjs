import assert from 'node:assert/strict';
import path from 'node:path';
import test from 'node:test';
import { fakeCdp } from './fake-cdp.mjs';
import { mousePage } from './mouse-page.mjs';
import { kernelRunner, nativeRunner } from './runners.mjs';
import './watchdog.mjs';

const exe = (name) =>
  path.resolve('target/debug', process.platform === 'win32' ? `${name}.exe` : name);
const wasm = (name) => path.resolve('target/wasm32-wasip1/debug', `${name}.wasm`);
const runners = {
  native: async (url) => nativeRunner(exe('playwright-cli'), exe('curlwright'), url),
  wasi: async (url) => kernelRunner(wasm('playwright-cli'), wasm('curlwright'), url),
};
const undelivered = (verb) =>
  `Error: ${verb} did not reach the page: this browser can't make trusted input, and the page didn't take the events slicc dispatched itself.\n`;

function page(overrides = {}) {
  const answers = {
    arm: 'untrusted',
    visible: 'untrusted',
    focus: 'none',
    pointer: 'done',
    mouse: 'done',
    key: 'pressed',
    ...overrides,
  };
  return (mode) => answers[mode] ?? 'done';
}

const unknownLocation = (message, send) => {
  if (message.method === 'Page.getLayoutMetrics') {
    const result = {
      cssLayoutViewport: { pageX: 0, pageY: 0, clientWidth: 800, clientHeight: 600 },
    };
    send({ id: message.id, sessionId: message.sessionId, result });
    return true;
  }
  if (message.method !== 'DOM.getNodeForLocation') return false;
  send({
    id: message.id,
    sessionId: message.sessionId,
    error: { code: -32601, message: "'DOM.getNodeForLocation' wasn't found" },
  });
  return true;
};

async function withPage(runner, overrides, body) {
  const fake = await fakeCdp({ landing: page(overrides), intercept: unknownLocation });
  const pw = await runner(fake.url);
  try {
    const cwd = await pw.fresh();
    const run = (args) => pw.playwright(args, cwd);
    assert.equal((await run(['open', 'http://example.test/page'])).code, 0);
    const shot = await run(['snapshot']);
    const ref = shot.stdout.match(/button "Go" \[ref=(e\d+)\]/)?.[1];
    assert.ok(ref, shot.stdout);
    await body({ fake, run, ref });
  } finally {
    await pw.close();
    await fake.close();
  }
}

const input = (fake) => fake.calls.filter((call) => call.method.startsWith('Input.'));

for (const [transport, runner] of Object.entries(runners)) {
  test(`${transport}: a browser without trusted input gets no Input commands`, async () => {
    await withPage(runner, {}, async ({ fake, run, ref }) => {
      for (const args of [
        ['click', ref],
        ['hover', ref],
        ['dblclick', ref],
        ['press', 'Tab'],
        ['mousemove', '5', '5'],
        ['mousedown'],
        ['mouseup'],
      ]) {
        const result = await run(args);
        assert.equal(result.code, 0, `${args.join(' ')}: ${result.stderr}`);
        const snapshot = await run(['snapshot']);
        assert.equal(snapshot.code, 0, snapshot.stderr);
      }
      assert.deepEqual(input(fake), []);
    });
  });

  test(`${transport}: input a page will not take says so and does not switch tabs`, async () => {
    await withPage(runner, { pointer: 'missing' }, async ({ fake, run, ref }) => {
      const result = await run(['click', ref]);
      assert.equal(result.code, 1);
      assert.equal(result.stderr, undelivered('click'));
      assert.deepEqual(input(fake), []);
      assert.ok(!fake.calls.some((call) => call.method === 'Target.activateTarget'));
    });
  });

  test(`${transport}: a key the page refuses is not reported as a background tab`, async () => {
    await withPage(runner, { key: 'unsupported' }, async ({ fake, run }) => {
      const result = await run(['press', 'Tab']);
      assert.equal(result.code, 1);
      assert.equal(result.stderr, undelivered('press'));
      assert.deepEqual(input(fake), []);
    });
  });
}

test('a missing location check still refuses on a browser that makes trusted input', async () => {
  const trusted = { arm: 'armed', visible: 'visible', read: ['landed'] };
  await withPage(runners.native, trusted, async ({ fake, run }) => {
    const moved = await run(['mousemove', '5', '5']);
    assert.equal(moved.code, 1);
    assert.match(moved.stderr, /DOM\.getNodeForLocation/);
    assert.deepEqual(input(fake), []);
  });
});

test('the page itself says it cannot be trusted, and takes one press and release', async () => {
  const page = mousePage('Apple Computer, Inc.');
  const landing = (message, send) => {
    if (!message.params?.expression?.includes("Symbol.for('slicc-landing')")) {
      return unknownLocation(message, send);
    }
    const value = page.evaluate(message.params.expression);
    send({ id: message.id, sessionId: message.sessionId, result: { result: { value } } });
    return true;
  };
  const fake = await fakeCdp({ intercept: landing });
  const pw = await runners.native(fake.url);
  try {
    const cwd = await pw.fresh();
    assert.equal((await pw.playwright(['open', 'http://example.test/page'], cwd)).code, 0);
    for (const args of [['mousemove', '70', '50'], ['mousedown'], ['mouseup']]) {
      const result = await pw.playwright(args, cwd);
      assert.equal(result.code, 0, `${args.join(' ')}: ${result.stderr}`);
    }
    const count = (type) => page.events.filter((event) => event.type === type).length;
    assert.deepEqual([count('mousedown'), count('mouseup'), count('click')], [1, 1, 1]);
    assert.deepEqual(input(fake), []);
  } finally {
    await pw.close();
    await fake.close();
  }
});

const keyReply = (agent, message, send) => {
  const reply = (result) => {
    send({ id: message.id, sessionId: message.sessionId, result });
    return true;
  };
  if (agent && message.method === 'Browser.getVersion')
    return reply({ product: 'Sliccy/1.0', userAgent: agent });
  if (message.params?.expression?.startsWith('(() => { let e = document.activeElement'))
    return reply({ result: { type: 'object', subtype: 'null', value: null } });
  return false;
};

async function withKeys(body, agent) {
  const view = mousePage('Apple Computer, Inc.');
  const landing = (message, send) => {
    if (!message.params?.expression?.includes("Symbol.for('slicc-landing')")) {
      return keyReply(agent, message, send) || unknownLocation(message, send);
    }
    const value = view.evaluate(message.params.expression);
    send({ id: message.id, sessionId: message.sessionId, result: { result: { value } } });
    return true;
  };
  const fake = await fakeCdp({ intercept: landing });
  const pw = await runners.native(fake.url);
  try {
    const cwd = await pw.fresh();
    assert.equal((await pw.playwright(['open', 'http://example.test/page'], cwd)).code, 0);
    const send = async (command, key) => {
      const result = await pw.playwright([command, key], cwd);
      assert.equal(result.code, 0, `${command} ${key}: ${result.stderr}`);
    };
    await body(view, (key) => send('press', key), send);
    assert.deepEqual(input(fake), []);
  } finally {
    await pw.close();
    await fake.close();
  }
}

const count = (view, type) => view.events.filter((event) => event.type === type).length;

test('the page walks Tab itself, from nothing focused and back again', async () => {
  await withKeys(async (view, press) => {
    await press('Tab');
    assert.equal(view.document.activeElement, view.src);
    await press('Tab');
    assert.equal(view.document.activeElement, view.dst);
    view.document.activeElement = view.pad;
    await press('Shift+Tab');
    assert.equal(view.document.activeElement, view.dst);
    assert.deepEqual([count(view, 'keydown'), count(view, 'keyup')], [3, 3]);
  });
});

test('Enter and Space activate a focused button once, unless the page cancels them', async () => {
  await withKeys(async (view, press) => {
    view.src.activates = true;
    view.document.activeElement = view.src;
    await press('Enter');
    assert.equal(view.activated.length, 1);
    await press('Space');
    assert.equal(view.activated.length, 2);
    view.cancelled.add('keydown');
    await press('Enter');
    await press('Space');
    view.cancelled.clear();
    view.cancelled.add('keyup');
    await press('Space');
    assert.equal(view.activated.length, 2);
  });
});

const MAC =
  'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 Version/26.0 Safari/605.1.15';
const LINUX = 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 Version/26.0 Safari/605.1.15';

for (const [agent, main, other, held] of [
  [MAC, 'Meta', 'Control', 'metaKey'],
  [LINUX, 'Control', 'Meta', 'ctrlKey'],
  [undefined, 'Control', 'Meta', 'ctrlKey'],
]) {
  test(`select all, undo and redo run in the focused field with ${main} on ${agent}`, async () => {
    await withKeys(async (view, press, send) => {
      view.document.activeElement = view.field;
      for (const key of [
        'ControlOrMeta+a',
        `${main}+a`,
        `${main}+z`,
        `${main}+Shift+z`,
        'ControlOrMeta+Shift+Z',
      ]) {
        await press(key);
      }
      const expected = ['selectAll', 'selectAll', 'undo', 'redo', 'redo'];
      assert.deepEqual(
        view.commands,
        expected.map((command) => [command, 'field'])
      );
      assert.deepEqual([count(view, 'keydown'), count(view, 'keyup')], [5, 5]);
      assert.equal(count(view, 'keypress'), 0);
      assert.ok(view.events.every((event) => event[held]));
      view.commands.length = 0;
      for (const key of [`${other}+a`, `${main}+Alt+a`, `${main}+c`, `${main}+x`, `${main}+v`]) {
        await press(key);
      }
      assert.deepEqual(view.commands, []);
      await send('keydown', 'ControlOrMeta');
      await send('keydown', 'a');
      await send('keyup', 'a');
      await send('keyup', 'ControlOrMeta');
      assert.deepEqual(view.commands, [['selectAll', 'field']]);
      assert.equal(count(view, 'keypress'), 0);
    }, agent);
  });
}

test('an editing shortcut runs nothing outside a field or when the page cancels it', async () => {
  await withKeys(async (view, press) => {
    await press('Meta+a');
    view.document.activeElement = view.field;
    view.field.readOnly = true;
    await press('Meta+z');
    view.field.readOnly = false;
    view.cancelled.add('keydown');
    await press('Meta+a');
    assert.deepEqual(view.commands, []);
    assert.deepEqual([count(view, 'keydown'), count(view, 'keyup')], [3, 3]);
  }, MAC);
});
