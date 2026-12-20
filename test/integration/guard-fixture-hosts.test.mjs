import assert from 'node:assert/strict';
import test from 'node:test';
import { browserArgs } from './guard-fixture.mjs';

const packageURL = import.meta.resolve('@ai-ecoverse/slicc-browsers/package.json');
const { destinationHosts, observerHosts } = await import(
  new URL('unparseable-url.mjs', packageURL).href
);

const mapped = (options) =>
  new Set(
    browserArgs(options)
      .find((arg) => arg.startsWith('--host-resolver-rules='))
      .slice('--host-resolver-rules='.length)
      .split(', ')
      .map((rule) => /^MAP (\S+) 127\.0\.0\.1$/.exec(rule)?.[1])
  );

test('the guard fixture maps every host the published unparseable-URL row loads', () => {
  const wanted = [...observerHosts, ...destinationHosts.map(({ canonical }) => canonical)];
  assert.ok(wanted.length > 0);
  for (const options of [
    {},
    { privileged: true },
    { siteIsolationOff: true },
    { sealedChild: true },
  ]) {
    const hosts = mapped(options);
    for (const host of wanted) assert.ok(hosts.has(host), `${host} ${JSON.stringify(options)}`);
  }
});
