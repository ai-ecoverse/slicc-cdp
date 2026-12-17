import assert from 'node:assert/strict';
import test from 'node:test';
import { fakeCdp } from './fake-cdp.mjs';
import { guarded } from './guard-client.mjs';
import './watchdog.mjs';

const PAGE = 'https://example.test/page';
const SEVEN = 'https://seven.sliccy.ai/os/theme.css';
const VAULT = 'https://vault.sliccy.ai/theme.css?token=VAULTTOKEN';
const EXTENSION = 'chrome-extension://abcdefghijklmnopabcdefghijklmnop/theme.css';
const sheets = {
  named: { hasSourceURL: true, sourceURL: 'https://example.test/named.css', public: true },
  labelled: { hasSourceURL: true, sourceURL: SEVEN, public: true },
  mapped: {
    hasSourceURL: true,
    sourceURL: 'https://example.test/mapped.css',
    sourceMapURL: SEVEN,
    public: true,
  },
  vault: { sourceURL: VAULT, public: true },
  seven: { sourceURL: SEVEN, sourceMapURL: 'theme.css.map', public: true },
  malformed: { hasSourceURL: 'yes', sourceURL: 'https://example.test/odd.css', public: false },
  extension: { sourceURL: EXTENSION, public: false },
  extensionMap: {
    hasSourceURL: true,
    sourceURL: 'https://example.test/other.css',
    sourceMapURL: `${EXTENSION}.map`,
    public: false,
  },
  file: { sourceURL: 'file:///etc/theme.css', public: false },
  relativeMap: {
    sourceURL: 'https://vault.sliccy.ai/theme.css?token=VAULTTOKEN',
    sourceMapURL: 'theme.css.map?token=VAULTTOKEN',
    public: true,
  },
  rootedMap: {
    sourceURL: 'https://example.test/rooted.css',
    sourceMapURL: '//vault.sliccy.ai/private/rooted.map?token=VAULTTOKEN',
    public: true,
  },
  vaultBlob: { sourceURL: 'blob:https://vault.sliccy.ai/7f0c9d2e-sheet', public: true },
  extensionBlob: { sourceURL: `blob:${new URL(EXTENSION).origin}/7f0c9d2e-sheet`, public: false },
};
const text = (id) =>
  id === 'named'
    ? 'body{background:url(https://vault.sliccy.ai/img.png?k=VAULTTOKEN)}p{background:url(//vault.sliccy.ai/a.png?k=VAULTTOKEN)}i{background:url(https\\3a //vault.sliccy.ai/b.png?k=VAULTTOKEN)}q{color:red}'
    : `text of ${id}`;
const shownText = (id) =>
  id === 'named'
    ? 'body{background:url(https://vault.sliccy.ai)}p{background:url(https://vault.sliccy.ai)}i{background:url(https://vault.sliccy.ai)}q{color:red}'
    : text(id);
const protectedSite = (url) => /^(blob:)?(https:)?\/\/(seven|vault)\.sliccy\.ai\//.test(url ?? '');

function header(id) {
  const { public: _, ...fields } = sheets[id];
  return { styleSheetId: id, frameId: 'TAB', origin: 'regular', isInline: false, ...fields };
}

function published(id) {
  const out = header(id);
  if (!protectedSite(out.sourceURL) && !protectedSite(out.sourceMapURL)) return out;
  out.sourceURL = new URL(out.sourceURL.replace(/^blob:/, '')).origin;
  if ('sourceMapURL' in out) out.sourceMapURL = '';
  return out;
}

async function page(t) {
  let emit;
  const fake = await fakeCdp({
    tabSessions: true,
    intercept({ id, method, params, sessionId }, send) {
      emit = send;
      const answer = (result) => {
        send({ id, result, ...(sessionId ? { sessionId } : {}) });
        return true;
      };
      if (method === 'CSS.getStyleSheetText') return answer({ text: text(params.styleSheetId) });
      if (method === 'CSS.setStyleSheetText')
        return answer({ sourceMapURL: `${params.styleSheetId}.css.map?v=1` });
      if (method === 'CSS.getMatchedStylesForNode')
        return answer({
          matchedCSSRules: [
            {
              rule: {
                styleSheetId: 'named',
                origin: 'regular',
                style: {
                  cssProperties: [
                    { name: 'background', value: 'url(//vault.sliccy.ai/a.png?k=VAULTTOKEN)' },
                    { name: 'color', value: 'red' },
                  ],
                },
              },
            },
          ],
        });
      if (method === 'CSS.getMediaQueries')
        return answer({
          medias: [
            {
              text: 'screen',
              source: 'linkedSheet',
              sourceURL: '//vault.sliccy.ai/private/m.css?token=VAULTTOKEN',
            },
            {
              text: 'print',
              source: 'mediaRule',
              sourceURL: 'https://example.test/rooted.css',
              styleSheetId: 'rootedMap',
            },
            {
              text: 'all',
              source: 'mediaRule',
              sourceURL: 'https://example.test/named.css',
              styleSheetId: 'named',
            },
          ],
        });
      if (method === 'CSS.startRuleUsageTracking') return answer({});
      if (method === 'CSS.stopRuleUsageTracking')
        return answer({
          ruleUsage: Object.keys(sheets).map((styleSheetId) => ({
            styleSheetId,
            startOffset: 0,
            endOffset: 1,
            used: true,
          })),
        });
      return false;
    },
  });
  fake.targets.push({ targetId: 'TAB', url: PAGE });
  t.after(() => fake.close());
  const client = await guarded(fake.url, 'https://seven.sliccy.ai', {
    variant: 'prompt',
    detachDelay: 0,
  });
  t.after(() => client.close());
  return { fake, client, emit: (event) => emit(event) };
}

async function announced(t) {
  const { fake, client, emit } = await page(t);
  const { sessionId } = await client.send('Target.attachToTarget', {
    targetId: 'TAB',
    flatten: true,
  });
  for (const method of ['DOM.enable', 'CSS.enable', 'CSS.startRuleUsageTracking'])
    await client.send(method, {}, sessionId);
  const mark = client.events.length;
  for (const id of Object.keys(sheets))
    emit({ method: 'CSS.styleSheetAdded', sessionId, params: { header: header(id) } });
  await client.send('Page.getFrameTree', {}, sessionId);
  return { fake, client, sessionId, mark };
}

test('stylesheets named by a sourceURL comment or on a protected site are shown, read and sampled', async (t) => {
  const { fake, client, sessionId, mark } = await announced(t);
  const shown = client.events
    .slice(mark)
    .filter((e) => e.sessionId === sessionId && e.method === 'CSS.styleSheetAdded')
    .map((e) => e.params.header);
  assert.deepEqual(
    shown,
    Object.keys(sheets)
      .filter((id) => sheets[id].public)
      .map(published)
  );
  for (const [id, { public: readable }] of Object.entries(sheets)) {
    const from = fake.calls.length;
    const read = client.send('CSS.getStyleSheetText', { styleSheetId: id }, sessionId);
    if (readable) assert.deepEqual(await read, { text: shownText(id) }, id);
    else await assert.rejects(read, /slicc: refused/, id);
    const forwarded = fake.calls
      .slice(from)
      .filter((call) => call.method === 'CSS.getStyleSheetText').length;
    assert.equal(forwarded, readable ? 1 : 0, id);
  }
  const usage = await client.send('CSS.stopRuleUsageTracking', {}, sessionId);
  assert.deepEqual(
    usage.ruleUsage.map((row) => row.styleSheetId),
    Object.keys(sheets).filter((id) => sheets[id].public)
  );
});

test('CSS replies show only the origin of a protected URL, and of every URL of a sheet that has one', async (t) => {
  const { client, sessionId } = await announced(t);
  const { medias } = await client.send('CSS.getMediaQueries', {}, sessionId);
  assert.deepEqual(
    medias.map((media) => media.sourceURL),
    ['https://vault.sliccy.ai', 'https://example.test', 'https://example.test/named.css']
  );
  const { matchedCSSRules } = await client.send(
    'CSS.getMatchedStylesForNode',
    { nodeId: 1 },
    sessionId
  );
  assert.deepEqual(
    matchedCSSRules[0].rule.style.cssProperties.map((property) => property.value),
    ['url(https://vault.sliccy.ai)', 'red']
  );
  for (const [id, map] of [
    ['relativeMap', ''],
    ['named', 'named.css.map?v=1'],
  ]) {
    const reply = await client.send(
      'CSS.setStyleSheetText',
      { styleSheetId: id, text: 'a{}' },
      sessionId
    );
    assert.deepEqual(reply, { sourceMapURL: map }, id);
  }
});
