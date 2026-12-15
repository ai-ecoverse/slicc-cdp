import { AsyncLocalStorage } from 'node:async_hooks';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { engine as guardEngine } from '@ai-ecoverse/slicc-browsers/engine';

const packageURL = import.meta.resolve('@ai-ecoverse/slicc-browsers/package.json');

export const documentProbe = new URL('protected-error-page.mjs', packageURL).href;
export const publishedSelection = new URL('document-events.mjs', packageURL).href;

export const published = Object.freeze({
  version: '1.80.0',
  protectedErrorPage: '26a81a1282e72503467af0ff6ff06e69ea80af52b7113aed8d3e3fd3f1fd9809',
  documentEvents: '8c591dd483fb1e72bdae56fc7fb080258c2da3fd4f58958d7a42597f9262425d',
});

const verbatim = await import(publishedSelection);

export const attributedModules = new Set();
const boundSelections = new Set();

const digest = (bytes) => createHash('sha256').update(bytes).digest('hex');

export function attributed(source) {
  const installed = JSON.parse(readFileSync(new URL(packageURL), 'utf8')).version;
  if (installed !== published.version)
    throw new Error(
      `the stricter document selection is checked against slicc-browsers ${published.version}, not ${installed}: recheck it when the engine moves`
    );
  if (digest(source) !== published.protectedErrorPage)
    throw new Error(
      `protected-error-page.mjs is not the published slicc-browsers ${published.version} file`
    );
  if (digest(readFileSync(new URL(publishedSelection))) !== published.documentEvents)
    throw new Error(
      `document-events.mjs is not the published slicc-browsers ${published.version} file`
    );
  return source;
}

const created = 'Runtime.executionContextCreated';
const realms = new WeakMap();
const watchers = new WeakMap();
const policies = new AsyncLocalStorage();

export function withDocumentPolicy(extraOrigins, run) {
  return policies.run(guardEngine({ extraOrigins }), run);
}

const canonical = (value) =>
  JSON.stringify(value, (_, v) =>
    v && typeof v === 'object' && !Array.isArray(v)
      ? Object.fromEntries(
          Object.keys(v)
            .sort()
            .map((k) => [k, v[k]])
        )
      : v
  );

const navigation = (e, session, frame) =>
  e.sessionId === session && e.method === 'Page.frameNavigated' && e.params.frame.id === frame.id;

export function ordinaryDocument(document) {
  if (!document?.loaderId || document.unreachableUrl || typeof document.url !== 'string')
    return false;
  const url = URL.parse(document.url);
  if (!url || !['http:', 'https:'].includes(url.protocol)) return false;
  let verdict;
  try {
    verdict = policies.getStore()?.urlClass(document.url);
  } catch {
    return false;
  }
  return (
    verdict?.protected === false &&
    verdict.role === 'ordinary' &&
    verdict.origin === url.origin &&
    document.securityOrigin === url.origin
  );
}

const loaderEvidence = (params, loader) =>
  [params.loaderId, params.context?.auxData?.loaderId].every(
    (claimed) => claimed === undefined || claimed === loader
  );

function ordinaryRealms(events, observer, frame, beforeNavigation = events.length) {
  const commits = events.flatMap((e, i) => (navigation(e, observer, frame) ? [i] : []));
  const end = commits.at(-1);
  const prev = commits.at(-2);
  if (
    prev === undefined ||
    events[end].params.frame.loaderId !== frame.loaderId ||
    commits.some((i) => i !== end && events[i].params.frame.loaderId === frame.loaderId) ||
    events[prev].params.type !== 'Navigation'
  )
    return new Map();
  const document = events[prev].params.frame;
  if (!ordinaryDocument(document)) return new Map();
  const ids = new Map();
  for (let i = prev + 1; i < end; i++) {
    const context =
      events[i].sessionId === observer && events[i].method === created && events[i].params.context;
    if (!context) continue;
    ids.set(
      context.id,
      ids.has(context.id) && ids.get(context.id) !== context.uniqueId ? null : context.uniqueId
    );
  }
  const seen = new Map();
  for (const [i, e] of events.entries()) {
    if (e.sessionId !== observer || e.method !== created) continue;
    const context = e.params.context;
    const unique = context?.uniqueId;
    if (typeof unique !== 'string' || !unique) continue;
    const proven =
      !seen.has(unique) &&
      prev < i &&
      i < end &&
      i < beforeNavigation &&
      context.auxData?.frameId === frame.id &&
      context.origin === document.securityOrigin &&
      ids.get(context.id) === unique &&
      loaderEvidence(e.params, document.loaderId);
    seen.set(unique, proven ? { document, params: e.params } : null);
  }
  return seen;
}

export function priorContextReceipts(events, observer, frame, beforeNavigation) {
  const prior = verbatim.priorContextReceipts(events, observer, frame, beforeNavigation);
  realms.set(prior, ordinaryRealms(events, observer, frame, beforeNavigation));
  return prior;
}

function releasedStart(events, session, frame, start, sample) {
  for (let i = start; i < sample; i++) {
    const e = events[i];
    if (
      e.sessionId === session &&
      e.method === 'Page.frameNavigated' &&
      e.params.frame.loaderId === frame.loaderId
    )
      return i + 1;
  }
  return sample;
}

function delayedOrdinaryRealm(events, index, { session, frame, start, sample, commit, known }) {
  const e = events[index];
  if (e.method !== created || commit < 0 || index < sample || index >= commit) return false;
  const realm = known.get(e.params?.context?.uniqueId);
  if (!realm || canonical(e.params) !== canonical(realm.params)) return false;
  const { id, uniqueId } = realm.params.context;
  const copies = events.filter(
    (other) =>
      other.sessionId === session &&
      other.method === created &&
      other.params?.context?.uniqueId === uniqueId
  );
  if (copies.length !== 1) return false;
  for (let i = commit - 1; i >= start; i--) {
    if (!navigation(events[i], session, frame)) continue;
    const document = events[i].params.frame;
    let recycled = false;
    for (let j = i + 1; j < commit; j++) {
      const other = events[j];
      recycled ||=
        other !== e &&
        other.sessionId === session &&
        other.method === created &&
        other.params?.context?.id === id;
    }
    return (
      !recycled &&
      i < sample &&
      document.loaderId === realm.document.loaderId &&
      document.securityOrigin === realm.document.securityOrigin &&
      ordinaryDocument(document)
    );
  }
  return false;
}

function sealedCommit(events, session, frame, start) {
  let commit = -1;
  for (let i = start; i < events.length; i++) {
    if (
      !navigation(events[i], session, frame) ||
      events[i].params.frame.loaderId !== frame.loaderId
    )
      continue;
    if (commit >= 0) return -1;
    commit = i;
  }
  return commit;
}

export function documentEvents(events, session, frame, start, sample, prior) {
  const counted = new Set(verbatim.documentEvents(events, session, frame, start, sample, prior));
  const known = prior && realms.get(prior);
  const scope = {
    session,
    frame,
    start,
    sample,
    commit: sealedCommit(events, session, frame, start),
    known,
  };
  for (let i = releasedStart(events, session, frame, start, sample); i < events.length; i++) {
    const e = events[i];
    if (e.sessionId !== session || navigation(e, session, frame) || counted.has(e)) continue;
    if (!known || !delayedOrdinaryRealm(events, i, scope)) counted.add(e);
  }
  const selected = events.filter((e) => counted.has(e));
  watchers.get(events)?.({ session, frame, start, sample, prior, selected });
  return selected;
}

export function watchSelections(events, watcher) {
  watchers.set(events, watcher);
}

export function requireAttribution() {
  if (!attributedModules.has(documentProbe) || !boundSelections.has(documentProbe))
    throw new Error(
      `${documentProbe} was loaded without the stricter document selection: load the guard runner through withDocumentAttribution before anything imports it`
    );
}

export async function withDocumentAttribution(load) {
  const hook = registerHooks({
    resolve(specifier, context, next) {
      if (context.parentURL !== documentProbe || specifier !== './document-events.mjs')
        return next(specifier, context);
      const resolved = next(import.meta.url, context);
      if (resolved.url !== import.meta.url)
        throw new Error(
          `the document selection resolved to ${resolved.url}, not ${import.meta.url}`
        );
      boundSelections.add(documentProbe);
      return resolved;
    },
    load(url, context, next) {
      const loaded = next(url, context);
      if (url !== documentProbe) return loaded;
      const source = attributed(
        typeof loaded.source === 'string'
          ? loaded.source
          : Buffer.from(loaded.source).toString('utf8')
      );
      attributedModules.add(url);
      return { ...loaded, source };
    },
  });
  try {
    return await load();
  } finally {
    hook.deregister();
  }
}
