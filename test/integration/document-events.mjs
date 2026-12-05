const created = 'Runtime.executionContextCreated';
const destroyed = 'Runtime.executionContextDestroyed';

export function priorContextReceipts(events, session, frame, beforeNavigation = events.length) {
  const receipts = new Map();
  let previous;
  for (const [index, e] of events.entries()) {
    if (e.sessionId !== session) continue;
    if (e.method === 'Page.frameNavigated' && e.params.frame.id === frame.id) {
      if (e.params.frame.loaderId === frame.loaderId) return receipts;
      previous = e.params.frame;
    }
    if (
      index >= beforeNavigation ||
      e.method !== created ||
      !previous?.loaderId ||
      previous.unreachableUrl
    )
      continue;
    const ctx = e.params.context;
    if (
      !ctx?.uniqueId ||
      ctx.auxData?.frameId !== frame.id ||
      !/^https?:\/\//.test(ctx.origin) ||
      ctx.origin !== previous.securityOrigin
    )
      continue;
    const old = receipts.get(ctx.uniqueId);
    const entry = { loader: previous.loaderId, origin: ctx.origin };
    receipts.set(
      ctx.uniqueId,
      !receipts.has(ctx.uniqueId) || (old?.loader === entry.loader && old.origin === entry.origin)
        ? entry
        : null
    );
  }
  return new Map();
}

function remember(state, index, frameId, explicit, id, unique, origin) {
  const prior = state.prior?.get(unique);
  const old =
    prior &&
    frameId === state.frame.id &&
    index < state.commit &&
    prior.origin === origin &&
    prior.loader === state.current &&
    state.previous.has(prior.loader)
      ? state.current
      : undefined;
  const owner =
    explicit ??
    old ??
    (frameId === state.frame.id && (state.committed || index < state.boundary)
      ? state.current
      : undefined);
  if (id !== undefined) {
    if (state.seen.has(id)) state.reused.add(id);
    state.seen.add(id);
    state.contexts.set(id, { owner, unique, origin });
  }
  return owner;
}

function attribution(event, state, index) {
  const { method, params = {} } = event;
  const context = method === created ? params.context : undefined;
  const aux = context?.auxData;
  const frameId = aux?.frameId ?? params.frameId ?? params.header?.frameId;
  const loader = aux?.loaderId ?? params.loaderId;
  const id =
    context?.id ?? params.executionContextId ?? params.exceptionDetails?.executionContextId;
  const unique = context?.uniqueId ?? params.executionContextUniqueId;
  const receipt = state.contexts.get(id);
  const explicit = frameId === state.frame.id && loader ? loader : undefined;
  if (context) return remember(state, index, frameId, explicit, id, unique, context.origin);
  const matched = receipt && (unique ? receipt.unique === unique : !state.reused.has(id));
  if (method === destroyed && matched) state.contexts.delete(id);
  if (method === 'Runtime.executionContextsCleared') state.contexts.clear();
  const verified = matched && state.prior?.get(receipt.unique);
  const independent =
    verified &&
    verified.loader === receipt.owner &&
    verified.origin === receipt.origin &&
    state.previous.has(verified.loader);
  const bound =
    matched &&
    ((!state.committed && index < state.boundary) ||
      independent ||
      receipt.owner === state.frame.loaderId)
      ? receipt.owner
      : undefined;
  if (explicit === state.frame.loaderId || bound === state.frame.loaderId)
    return state.frame.loaderId;
  return explicit && bound && explicit !== bound ? undefined : (explicit ?? bound);
}

export function documentEvents(events, session, frame, start, sample, prior) {
  const commit = events.findIndex(
    (e, i) =>
      i >= start &&
      e.sessionId === session &&
      e.method === 'Page.frameNavigated' &&
      e.params.frame.id === frame.id &&
      e.params.frame.loaderId === frame.loaderId
  );
  const boundary = commit < 0 ? sample : commit;
  const previous = new Set();
  const state = {
    frame,
    previous,
    prior,
    commit: commit < 0 ? Infinity : commit,
    boundary: Math.min(sample, boundary),
    current: undefined,
    committed: false,
    contexts: new Map(),
    seen: new Set(),
    reused: new Set(),
  };
  const selected = [];
  for (const [i, e] of events.entries()) {
    if (e.sessionId !== session) continue;
    if (e.method === 'Page.frameNavigated' && e.params.frame.id === frame.id) {
      state.current = e.params.frame.loaderId;
      state.committed = state.current === frame.loaderId && i >= start;
      if (
        state.current &&
        state.current !== frame.loaderId &&
        i < boundary &&
        !e.params.frame.unreachableUrl
      )
        previous.add(state.current);
      continue;
    }
    const owner = attribution(e, state, i);
    if (i < start) continue;
    const contextInGap = e.method === created && i >= sample && i < state.commit;
    if (owner === frame.loaderId || (!previous.has(owner) && (i >= boundary || contextInGap)))
      selected.push(e);
  }
  return selected;
}
