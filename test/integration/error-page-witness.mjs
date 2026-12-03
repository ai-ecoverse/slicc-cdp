import { createHash } from 'node:crypto';
import { getCallSites } from 'node:util';

const engine = import.meta.resolve('@ai-ecoverse/slicc-browsers/package.json');
const documentProbe = new URL('protected-error-page.mjs', engine).href;
const historyProbe = new URL('history-lock.mjs', engine).href;
const { sealedContentEvent } = await import(new URL('sealed-events.mjs', engine));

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
  Object.defineProperties(events, {
    findIndex: {
      value(...args) {
        const commit = Array.prototype.findIndex.apply(this, args);
        const [, caller] = getCallSites(2);
        if (caller?.scriptName === documentProbe && caller.functionName === 'preEnabledEvents')
          documents.push({
            commit,
            observedAt: this.length,
            start: commit < 0 ? this.length : commit + 1,
          });
        return commit;
      },
    },
    slice: {
      value(...args) {
        const result = Array.prototype.slice.apply(this, args);
        const [start] = args;
        if (
          session &&
          args.length === 1 &&
          (start <= seedStart || start === documents.at(-1)?.start || start <= reloadStart)
        ) {
          const [, caller, parent] = getCallSites(3);
          if (caller?.scriptName === documentProbe && caller.functionName === 'contentWithheld')
            windows.push({
              phase:
                parent?.functionName === 'reloadChecks'
                  ? 'reload'
                  : documents.length > 1
                    ? 'sticky'
                    : 'initial',
              session,
              start,
              end: start + result.length,
            });
          if (
            caller?.scriptName === historyProbe &&
            caller.functionName === 'events' &&
            parent?.functionName === 'measure'
          )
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
        windows: windows.map(({ phase, session, start, end }) => ({
          phase,
          start,
          end,
          session: digest(session),
          sessionSuffix: suffix(session),
          events: events
            .slice(start, end)
            .flatMap((e, i) =>
              e.sessionId === session && sealedContentEvent(e.method)
                ? [describe(events, start + i, failedURL, observerWorlds)]
                : []
            ),
          networkFailureUrlIndices: failedURL
            ? events
                .slice(start, end)
                .flatMap((e, i) =>
                  e.sessionId === session &&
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
