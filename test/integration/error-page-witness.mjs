import { createHash } from 'node:crypto';
import { registerHooks } from 'node:module';
import { getCallSites } from 'node:util';

const engine = import.meta.resolve('@ai-ecoverse/slicc-browsers/package.json');
const documentProbe = new URL('protected-error-page.mjs', engine).href;
const historyProbe = new URL('history-lock.mjs', engine).href;
const { sealedContentEvent } = await import(new URL('sealed-events.mjs', engine));

const selection = await import(new URL('document-events.mjs', engine));
const witnesses = new WeakMap();
export const { priorContextReceipts } = selection;

export function documentEvents(events, session, frame, start, sample, prior) {
  const selected = selection.documentEvents(events, session, frame, start, sample, prior);
  witnesses.get(events)?.({ events, session, frame, start, sample, prior, selected });
  return selected;
}

export async function observeDocumentSelections(load) {
  const hook = registerHooks({
    resolve(specifier, context, next) {
      return next(
        context.parentURL === documentProbe && specifier === './document-events.mjs'
          ? import.meta.url
          : specifier,
        context
      );
    },
  });
  try {
    return await load();
  } finally {
    hook.deregister();
  }
}

export const errorPageRow = ({ id }) => id.startsWith('C8.protected-error-page');

const digest = (id) =>
  typeof id === 'string' || typeof id === 'number'
    ? createHash('sha256').update(String(id)).digest('hex')
    : undefined;
const suffix = (id) =>
  typeof id === 'string' && /^[0-9a-f]{32}$/i.test(id) ? id.slice(-8) : undefined;

function identity(event) {
  const p = event.params ?? {};
  const context = p.context;
  const loader = p.loaderId ?? p.frame?.loaderId;
  const frame = p.frameId ?? p.frame?.id ?? context?.auxData?.frameId;
  return {
    session: digest(event.sessionId),
    sessionSuffix: suffix(event.sessionId),
    frame: digest(frame),
    frameSuffix: suffix(frame),
    loader: digest(loader),
    loaderSuffix: suffix(loader),
    context: digest(context?.id ?? p.executionContextId ?? p.exceptionDetails?.executionContextId),
    uniqueContext: digest(context?.uniqueId ?? p.executionContextUniqueId),
    request: digest(p.requestId ?? p.entry?.networkRequestId),
    origin: digest(context?.origin ?? p.frame?.securityOrigin),
    url: digest(p.entry?.url ?? p.exceptionDetails?.url ?? p.request?.url ?? p.frame?.url),
  };
}

function describe(events, index, failedURL, observerWorlds) {
  const event = events[index];
  const { params = {} } = event;
  const prior = (method, matches) => {
    for (let i = index - 1; i >= 0; i--) {
      const e = events[i];
      if (e.method === method && e.sessionId === event.sessionId && matches(e))
        return { index: i, ...identity(e) };
    }
  };
  const context = params.executionContextId ?? params.exceptionDetails?.executionContextId;
  const request = params.entry?.networkRequestId;
  const serialized = JSON.stringify(params);
  const priorContext =
    (params.executionContextUniqueId !== undefined || context !== undefined) &&
    prior('Runtime.executionContextCreated', (e) =>
      params.executionContextUniqueId !== undefined
        ? e.params?.context?.uniqueId === params.executionContextUniqueId
        : e.params?.context?.id === context
    );
  const unique =
    params.context?.uniqueId ??
    params.executionContextUniqueId ??
    (priorContext && events[priorContext.index].params?.context?.uniqueId);
  return {
    index,
    method: event.method,
    ...identity(event),
    observerContexts: observerWorlds.get(unique),
    priorContext,
    priorRequest:
      request !== undefined &&
      prior('Network.requestWillBeSent', (e) => e.params?.requestId === request),
    ...(params.entry && { networkLog: params.entry.source === 'network' }),
    ...(typeof params.entry?.url === 'string' &&
      failedURL && {
        originOnly: params.entry.url.replace(/\/$/, '') === URL.parse(failedURL)?.origin,
      }),
    ...(failedURL && {
      containsFailedURL: serialized.includes(failedURL),
      containsFailedRequestURL: serialized.includes(failedURL.split('#')[0]),
    }),
  };
}

export function errorPageWitness(client) {
  const { events, send } = client;
  const windows = [];
  const documents = [];
  const observations = [];
  let session;
  let seedStart;
  let reloadStart;
  client.send = (method, params, sessionId) => {
    if (method === 'Page.enable') {
      session = sessionId;
      seedStart = events.length;
    }
    if (method === 'Page.reload' && sessionId === session) reloadStart = events.length;
    return send(method, params, sessionId);
  };
  const seen = new WeakMap();
  witnesses.set(events, ({ session, frame, start, sample, prior, selected }) => {
    let window = prior && seen.get(prior);
    if (!window) {
      const commit = events.findIndex(
        (e, i) =>
          i >= start &&
          i < sample &&
          e.sessionId === session &&
          e.method === 'Page.frameNavigated' &&
          e.params.frame.id === frame.id &&
          e.params.frame.loaderId === frame.loaderId
      );
      const from = commit < 0 ? sample : commit + 1;
      window = {
        session,
        start: from,
        phase: prior ? (documents.length ? 'sticky' : 'initial') : 'reload',
      };
      windows.push(window);
      if (prior) {
        seen.set(prior, window);
        documents.push({ commit, observedAt: sample, start: from });
      }
    }
    window.end = events.length;
    window.selected = new Set(selected);
    const first = selected.length ? events.indexOf(selected[0], start) : -1;
    if (first >= 0) window.start = Math.min(window.start, first);
  });
  Object.defineProperties(events, {
    slice: {
      value(...args) {
        const result = Array.prototype.slice.apply(this, args);
        const [start] = args;
        if (session && args.length === 1 && start <= seedStart) {
          const [, caller] = getCallSites(2);
          if (caller?.scriptName === historyProbe && caller.functionName === 'measure')
            windows.push({ phase: 'seed', session, start, end: start + result.length });
        }
        return result;
      },
    },
  });
  return {
    observer(message) {
      if (
        message.method === 'Page.frameNavigated' ||
        message.method === 'Runtime.executionContextCreated'
      )
        observations.push({ at: events.length, event: message });
    },
    failure(row) {
      if (![row.control, row.guarded, row.live].includes('fail')) return;
      const frame = row.evidence?.guarded?.errorPage?.errorCommit?.frame;
      const failedURL = frame?.unreachableUrl;
      const commits = (commit) => ({
        ...identity(commit),
        error: Boolean(commit.params?.frame?.unreachableUrl),
      });
      const observerCommits = [];
      const observerWorlds = new Map();
      for (const { at, event } of observations) {
        if (event.method === 'Page.frameNavigated' && event.params?.frame?.id === frame?.id)
          observerCommits.push({ at, event });
        const context = event.params?.context;
        if (context?.uniqueId && context.auxData?.frameId === frame?.id) {
          const prior = observerCommits.findLast((c) => c.event.sessionId === event.sessionId);
          if (!observerWorlds.has(context.uniqueId)) observerWorlds.set(context.uniqueId, []);
          observerWorlds.get(context.uniqueId).push({
            clientEventCount: at,
            ...identity(event),
            precedingCommit: prior && commits(prior.event),
          });
        }
      }
      return {
        id: row.id,
        target: row.target,
        variant: row.variant,
        reloadStart,
        documents,
        clientCommits: events.flatMap((event, index) =>
          event.method === 'Page.frameNavigated' && event.sessionId === session
            ? [{ index, ...commits(event) }]
            : []
        ),
        observerCommits: observerCommits.map(({ at, event }) => ({
          clientEventCount: at,
          ...commits(event),
        })),
        windows: windows.map(({ phase, session, start, end, selected }) => ({
          phase,
          start,
          end,
          session: digest(session),
          sessionSuffix: suffix(session),
          events: events
            .slice(start, end)
            .flatMap((e, i) =>
              e.sessionId === session &&
              (!selected || selected.has(e)) &&
              sealedContentEvent(e.method)
                ? [describe(events, start + i, failedURL, observerWorlds)]
                : []
            ),
          networkFailureUrlIndices: failedURL
            ? events
                .slice(start, end)
                .flatMap((e, i) =>
                  e.sessionId === session &&
                  (!selected || selected.has(e)) &&
                  e.method === 'Network.loadingFailed' &&
                  JSON.stringify(e.params ?? {}).includes(failedURL.split('#')[0])
                    ? [start + i]
                    : []
                )
            : undefined,
        })),
      };
    },
  };
}
