import assert from 'node:assert/strict';
import browser from '../../packages/sliccy-browser/src/browser.js';
import { launchBrowser, rawSocket } from './browser.mjs';
import { chromeTest as test } from './chrome-policy.mjs';
import { startServer } from './server.mjs';
import './watchdog.mjs';

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function until(check, label) {
  const deadline = Date.now() + 10000;
  while (!(await check())) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${label}`);
    await wait(50);
  }
}

function record(startedAt, method, params) {
  const entry = {
    ms: Date.now() - startedAt,
    method,
    frame: params.frame?.id ?? params.frameId,
    parent: params.frame?.parentId ?? params.parentFrameId,
    url: params.frame?.url ?? params.url,
    type: params.type,
    message: params.message,
  };
  return Object.fromEntries(Object.entries(entry).filter(([, value]) => value !== undefined));
}

function notes(targetId) {
  return {
    confirm: `browser: tab ${targetId} showed a confirm dialog nobody answered, so it was dismissed: "keep going?"`,
    alert: `browser: tab ${targetId} showed an alert dialog nobody answered, so it was accepted: "Actual End Date cannot be in Future"`,
    unsure: `browser: tab ${targetId} navigated or opened another dialog while a dialog was being dismissed, so which dialog the answer reached isn't known.`,
  };
}

function answered(entry, expected, note) {
  assert.ok(Number.isSafeInteger(entry?.at), note);
  assert.deepEqual(entry, { ...expected, at: entry.at }, note);
}

function dialogPair(records, lines, targetId, url, note, mayBeUnsure) {
  assert.equal(records.length, 2, note);
  const unsure = mayBeUnsure && Object.hasOwn(records[0], 'unsure');
  answered(
    records[0],
    unsure
      ? { targetId, accepted: false, by: 'default', unsure: true }
      : { targetId, type: 'confirm', message: 'keep going?', url, accepted: false, by: 'default' },
    note
  );
  answered(
    records[1],
    {
      targetId,
      type: 'alert',
      message: 'Actual End Date cannot be in Future',
      url,
      accepted: true,
      by: 'default',
    },
    note
  );
  const said = notes(targetId);
  assert.deepEqual(
    lines,
    [unsure ? said.unsure : said.confirm, said.alert],
    `${note}\n${lines.join('\n')}`
  );
}

test('sliccy:browser answers the dialogs a background tab opens between two evals', async () => {
  const site = await startServer();
  const chrome = await launchBrowser();
  const previous = process.env.SLICC_CDP_URL;
  process.env.SLICC_CDP_URL = chrome.wsUrl;
  const lines = [];
  const warn = console.warn;
  console.warn = (...args) => lines.push(args.join(' '));
  let raw;
  try {
    const tab = await browser.ensureTab(`${site.origin}/page`);
    raw = await rawSocket(chrome.wsUrl);
    const { sessionId } = await raw.send('Target.attachToTarget', {
      targetId: tab.targetId,
      flatten: true,
    });
    const trace = [];
    let startedAt;
    for (const method of [
      'Page.frameNavigated',
      'Page.frameStartedNavigating',
      'Page.navigatedWithinDocument',
      'Page.frameDetached',
      'Page.frameAttached',
      'Page.javascriptDialogOpening',
      'Page.javascriptDialogClosed',
    ]) {
      raw.event(method, sessionId, (params) => {
        trace.push(record(startedAt, method, params));
        return false;
      });
    }
    await raw.send('Page.enable', {}, sessionId);
    startedAt = Date.now();
    assert.equal(
      await browser.eval(tab, () => {
        setTimeout(() => {
          window.kept = confirm('keep going?');
          alert('Actual End Date cannot be in Future');
        }, 300);
        return true;
      }),
      true
    );
    await until(() => browser.dialogs(tab).length === 2, 'the two dialogs');
    assert.equal(await browser.eval(tab, () => document.title), 'Fixture');
    assert.equal(await browser.eval(tab, () => window.kept), false);
    const note = `events around the dialogs: ${JSON.stringify(trace)}`;
    dialogPair(browser.dialogs(tab), lines, tab.targetId, `${site.origin}/page`, note, true);

    const handle = await browser.onDialog(tab, (dialog) => dialog.accept('Lars'));
    await browser.eval(tab, () => {
      setTimeout(() => {
        window.named = prompt('name?', 'nobody');
      }, 200);
    });
    await until(() => browser.dialogs(tab).length === 3, 'the handled prompt');
    assert.equal(await browser.eval(tab, () => window.named), 'Lars');
    assert.equal(browser.dialogs(tab)[2].by, 'handler');
    await handle.close();

    await browser.eval(tab, () => {
      const frame = document.createElement('iframe');
      frame.srcdoc = '<script>setTimeout(() => alert("FRAME-SECRET"), 200)</script>';
      document.body.append(frame);
    });
    await until(() => browser.dialogs(tab).some((record) => record.refused), 'the refusal');
    await assert.rejects(
      browser.eval(tab, () => 1),
      /no current dialog it may answer/
    );
    assert.ok(!JSON.stringify(browser.dialogs(tab)).includes('FRAME-SECRET'));
    assert.ok(!lines.join('\n').includes('FRAME-SECRET'), lines.join('\n'));
    await raw.send('Target.closeTarget', { targetId: tab.targetId });
  } finally {
    console.warn = warn;
    raw?.close();
    if (previous === undefined) delete process.env.SLICC_CDP_URL;
    else process.env.SLICC_CDP_URL = previous;
    await chrome.close();
    await site.close();
  }
});

test('sliccy:browser records a dialog completely when the next one opens after its record exists', async () => {
  const site = await startServer();
  const chrome = await launchBrowser();
  const previous = process.env.SLICC_CDP_URL;
  process.env.SLICC_CDP_URL = chrome.wsUrl;
  const lines = [];
  const warn = console.warn;
  console.warn = (...args) => lines.push(args.join(' '));
  let raw;
  try {
    const tab = await browser.ensureTab(`${site.origin}/page`);
    raw = await rawSocket(chrome.wsUrl);
    const { sessionId } = await raw.send('Target.attachToTarget', {
      targetId: tab.targetId,
      flatten: true,
    });
    const trace = [];
    let startedAt;
    for (const method of [
      'Page.frameNavigated',
      'Page.frameStartedNavigating',
      'Page.navigatedWithinDocument',
      'Page.frameDetached',
      'Page.frameAttached',
      'Page.javascriptDialogOpening',
      'Page.javascriptDialogClosed',
    ]) {
      raw.event(method, sessionId, (params) => {
        trace.push(record(startedAt, method, params));
        return false;
      });
    }
    await raw.send('Page.enable', {}, sessionId);
    startedAt = Date.now();
    const note = () => `events around the dialogs: ${JSON.stringify(trace)}`;
    assert.equal(
      await browser.eval(tab, () => {
        setTimeout(() => {
          window.kept = confirm('keep going?');
        }, 300);
        return true;
      }),
      true
    );
    await until(() => browser.dialogs(tab).length === 1, 'the confirm record');
    assert.equal(
      await browser.eval(tab, () => {
        setTimeout(() => {
          alert('Actual End Date cannot be in Future');
        }, 300);
        return true;
      }),
      true
    );
    await until(() => browser.dialogs(tab).length === 2, 'the alert record');
    assert.equal(await browser.eval(tab, () => document.title), 'Fixture');
    assert.equal(await browser.eval(tab, () => window.kept), false);
    dialogPair(browser.dialogs(tab), lines, tab.targetId, `${site.origin}/page`, note(), false);
    await raw.send('Target.closeTarget', { targetId: tab.targetId });
  } finally {
    console.warn = warn;
    raw?.close();
    if (previous === undefined) delete process.env.SLICC_CDP_URL;
    else process.env.SLICC_CDP_URL = previous;
    await chrome.close();
    await site.close();
  }
});
