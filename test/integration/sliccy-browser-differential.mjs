import assert from 'node:assert/strict';
import vectors from '@ai-ecoverse/slicc-browsers/protected.json' with { type: 'json' };
import { cookieProtected, isProtectedUrl } from '../../packages/sliccy-browser/src/guard.js';
import { engine } from '../../packages/sliccy-browser/src/protected.js';
import PROTECTED_ORIGINS from './fixtures/protected-origins-1.47.0.json' with { type: 'json' };
import { protectedOrigins } from './fixtures/sliccy-before-engine.mjs';
import * as wrapper from './fixtures/sliccy-before-wrapper.mjs';

export function differential() {
  const old = protectedOrigins(PROTECTED_ORIGINS, vectors.origins);
  const current = engine({ extraOrigins: vectors.origins });
  const exceptions = [];
  let count = 0;
  function compare(group, input, before, after, reason) {
    count++;
    if (before === after) return;
    assert.ok(reason, `unlisted ${group} change ${before} -> ${after}: ${JSON.stringify(input)}`);
    exceptions.push({ group, input, before, after, reason });
  }
  function urlReason(url, after) {
    if (!after)
      return !URL.canParse(url) && current.urlClass(url).role === 'ordinary'
        ? 'slicc-browsers 1.84 reads IDNA hosts with Unicode 18 data that the URL parser here lacks'
        : undefined;
    if (/^wss?:/i.test(url))
      return 'Lars: protected zones and extra origins include websocket transports';
    if (current.unparseable(url))
      return 'Rust parser and read-only fallback for protected schemes or authorities';
    if (!URL.canParse(url) && ['seven', 'slicc'].includes(current.urlClass(url).role))
      return 'slicc-browsers 1.84 keeps a host one label under a protected zone in its zone class when IDNA rejects it';
    return undefined;
  }
  for (const row of vectors.urls) {
    const after = current.url(row.url, row);
    assert.equal(after, row.protected, row.url);
    compare('url', row.url, old.url(row.url, row), after, urlReason(row.url, after));
  }
  for (const [group, op] of [
    ['targets', 'target'],
    ['frames', 'frame'],
  ]) {
    for (const row of vectors[group]) {
      const before = old.target(row);
      const after = current[op](row);
      assert.equal(after, row.protected, JSON.stringify(row));
      let reason = urlReason(row.url, after);
      if (
        current.inheriting(row.url) &&
        (row.opener || row.previous || row.contextOrigin || row.securityOrigin)
      )
        reason =
          'Lars: inheriting targets use their own reported origin, not opener, previous or about lookalikes';
      if (after && (row.securityOrigin || row.contextOrigin || row.unreachableURL))
        reason = 'Lars: positive evidence from the document or its own reported origin';
      if (!after && row.documentURL === vectors.errorPage.url && row.url === row.unreachableURL)
        reason = 'Lars: the committed error page has its own origin';
      if (after && row.sealed && row.originRead === 'failed' && row.type === 'iframe')
        reason = 'Lars: a failed origin read seals the frame, and a sealed iframe is withheld';
      if (!after && row.sealed && row.documentURL === vectors.errorPage.url)
        reason = 'Lars: a sealed error document refuses content but is not held protected';
      compare(group, row, before, after, reason);
    }
  }
  for (const row of vectors.cookieDomains) {
    const after = current.cookieDomain(row.domain);
    assert.equal(after, row.protected, row.domain);
    compare('cookieDomain', row.domain, old.cookieDomain(row.domain), after);
  }
  for (const row of vectors.storageKeys) {
    const { protected: after, role } = current.storageKeyClass(row.key);
    if (row.role) assert.equal(role, row.role, row.key);
    assert.equal(after, row.protected, row.key);
    const reasons = row.key.split('^').map((part, i) => urlReason(i ? part.slice(1) : part, after));
    const reason =
      role === 'unparseable'
        ? 'Malformed Chromium StorageKey'
        : role === 'extra'
          ? 'Same-scheme top-level site contains an extra origin'
          : reasons.find(Boolean);
    compare('storageKey', row.key, old.storageKey(row.key), after, reason);
  }
  for (const row of vectors.zoneHosts) {
    const after = current.zoneHost(row.host);
    assert.equal(after, row.protected, row.host);
    assert.equal(isProtectedUrl(`https://${row.host}/`), after, row.host);
    compare(
      'domain query',
      row.host,
      wrapper.isProtectedHost(row.host),
      after,
      row.host === 'x.sliccy.ai..' && !after
        ? 'Lars zones: the published zoneHosts row excludes two trailing dots; the previous domain-query wrapper trimmed twice'
        : undefined
    );
  }
  for (const row of vectors.inheritingUrls) {
    const after = current.inheriting(row.url);
    assert.equal(after, row.inheriting, row.url);
    compare(
      'inheriting',
      row.url,
      wrapper.inheritingDocumentUrl(row.url),
      after,
      row.url === '' && after
        ? 'Lars own-origin: the empty document carries no origin evidence'
        : undefined
    );
  }
  for (const row of vectors.foreignWorlds) {
    assert.equal(current.foreignWorld(row.origin), row.foreign, row.origin);
    compare(
      'extensionFrame',
      row.origin,
      old.extensionFrame(row.origin),
      current.extensionFrame(row.origin)
    );
  }
  const urls = new Set([
    ...vectors.urls.map((row) => row.url),
    '',
    'about:srcdoc',
    'about:blank',
    'chrome-error://chromewebdata/',
    'chrome-error://other/error',
    'wss://seven.sliccy.ai/socket',
    'ws://seven.sliccy.ai/socket',
    'https://app.slack.com/client/T1/C1',
    'https://example.test/to-seven',
    'https://ims-na1.adobelogin.com/ims/authorize/v2',
  ]);
  for (const url of urls) {
    const after = isProtectedUrl(url);
    const own = current.inheriting(url) || url.startsWith('chrome-error:');
    compare(
      'sliccy URL',
      url,
      wrapper.isProtectedUrl(url),
      after,
      own ? 'Lars: blank and error documents are judged by their own origin' : urlReason(url, after)
    );
  }
  for (const row of vectors.cookieDomains) {
    const cookie = { domain: row.domain };
    compare('sliccy cookie', cookie, wrapper.cookieProtected(cookie), cookieProtected(cookie));
  }
  for (const cookie of [
    { domain: '.adobelogin.com' },
    { url: 'ftp://seven.sliccy.ai/' },
    { url: 'ftp://example.test./' },
    { url: 'https://ims-na1.adobelogin.com:8443/x' },
    { url: 'https://auth.adobelogin.com/' },
    ...[
      'https://sliccy.ai',
      'https://seven.sliccy.ai',
      'ftp://seven.sliccy.ai/',
      'https://adobelogin.com',
    ].flatMap((topLevelSite) => [
      { domain: 'widget.example.test', partitionKey: topLevelSite },
      { domain: 'widget.example.test', partitionKey: { topLevelSite } },
    ]),
  ])
    compare('scoped cookie', cookie, wrapper.cookieProtected(cookie), cookieProtected(cookie));
  return { count, exceptions };
}
