export const frameTreeRead = (message) => message.method === 'Page.getFrameTree';

export function forcedInjection(proxy) {
  return proxy.injectOn(frameTreeRead, undefined, { outstanding: true });
}

export function counts(list) {
  const out = {};
  for (const item of list) out[item] = (out[item] ?? 0) + 1;
  return out;
}

export function holderTimeline(connections, started, stopRequestedAt, holderEndedAt) {
  const byTime = (a, b) => a.at - b.at;
  const stamp = ({ sessionId, at }) => ({ s: sessionId?.slice(-6) ?? null, at: at - started });
  const answered = (entry) => entry.reply !== null && entry.reply <= holderEndedAt;
  const unanswered = connections
    .flatMap((peer) =>
      peer.timeline
        .filter((entry) => entry.at <= holderEndedAt && !answered(entry))
        .map((entry) => ({
          method: entry.method,
          ageMs: holderEndedAt - entry.at,
          ...stamp(entry),
          c: peer.index,
        }))
    )
    .sort(byTime);
  const recent = connections
    .flatMap((peer) => peer.timeline)
    .filter((entry) => entry.at >= started - 5000 && entry.at <= holderEndedAt)
    .sort(byTime);
  const kept = recent.length > 400 ? [...recent.slice(0, 200), ...recent.slice(-200)] : recent;
  const withheld = connections
    .flatMap((peer) => peer.withheldLog)
    .filter((event) => typeof event.method === 'string' && event.at >= stopRequestedAt)
    .sort(byTime);
  return {
    stopRequestedAt: stopRequestedAt - started,
    holderEndedAt: holderEndedAt - started,
    entries: kept.map((entry) => ({
      m: entry.method,
      ...stamp(entry),
      reply: answered(entry) ? entry.reply - started : null,
      err: answered(entry) && entry.err,
    })),
    ...(kept.length < recent.length && {
      truncated: { kept: kept.length, dropped: recent.length - kept.length },
    }),
    unansweredCount: unanswered.length,
    unanswered,
    withheldAfterStop: {
      counts: counts(withheld.map((event) => event.method)),
      first: withheld.slice(0, 20).map((event) => ({
        m: event.method,
        ...stamp(event),
        ...(event.targetId !== undefined && { t: event.targetId.slice(-6) }),
      })),
    },
  };
}

function holderLine(text) {
  try {
    const value = JSON.parse(text);
    return typeof value?.event === 'string' ? value : null;
  } catch {
    return null;
  }
}

export function holderEvents(stream) {
  const seen = [];
  let rest = '';
  stream.on('data', (chunk) => {
    const at = Date.now();
    const lines = `${rest}${chunk}`.split('\n');
    rest = lines.pop();
    for (const text of lines) {
      const found = holderLine(text);
      if (found)
        seen.push({
          event: found.event,
          entries: found.entries,
          ...(found.reason !== undefined && { reason: found.reason }),
          at,
        });
    }
  });
  return seen;
}

const suffix = (id) => (typeof id === 'string' ? id.slice(-6) : null);

function withheldAt(connections, message) {
  for (const peer of connections) {
    const index = peer.withheld.indexOf(message);
    if (index >= 0) return { at: peer.withheldLog[index].at, c: peer.index };
  }
  return null;
}

export function forcedEvidence({ connections, marks, pauses, sessions, holder, failedAt }) {
  const zero = marks.rule ?? failedAt;
  const since = (at) => (typeof at === 'number' ? at - zero : null);
  const answered = (entry) => entry.reply !== null && entry.reply <= failedAt;
  const { stopRequestedAt, holderEndedAt, withheldAfterStop, ...commands } = holderTimeline(
    connections,
    zero,
    zero,
    failedAt
  );
  const from = marks.withholdAll ?? zero;
  const before = connections
    .flatMap((peer) => peer.withheldLog)
    .filter((event) => typeof event.method === 'string' && event.at >= from && event.at < zero)
    .sort((a, b) => a.at - b.at);
  const trees = connections
    .flatMap((peer) =>
      peer.timeline
        .filter((entry) => entry.method === 'Page.getFrameTree' && entry.at <= failedAt)
        .map((entry) => ({
          s: suffix(entry.sessionId),
          at: entry.at - zero,
          reply: answered(entry) ? entry.reply - zero : null,
          err: answered(entry) && entry.err,
          c: peer.index,
        }))
    )
    .sort((a, b) => a.at - b.at);
  const injected = connections.find((peer) => peer.injected);
  return {
    ruleRegistered: marks.rule !== undefined,
    marks: {
      withholdAll: since(marks.withholdAll),
      protectedNavigation: since(marks.protectedNavigation),
      rule: since(marks.rule),
      failed: failedAt - zero,
    },
    injection: injected
      ? { c: injected.index, at: since(injected.injected.at), bytes: injected.injected.bytes }
      : null,
    sessions: Object.fromEntries(Object.entries(sessions).map(([name, id]) => [name, suffix(id)])),
    pauses: Object.fromEntries(
      Object.entries(pauses).map(([name, message]) => {
        const found = withheldAt(connections, message);
        return [name, { s: suffix(message?.sessionId), at: since(found?.at), c: found?.c ?? null }];
      })
    ),
    holder: holder.map((item) => ({ ...item, at: item.at - zero })),
    lastFrameTreeBeforeRule: trees.filter((entry) => entry.at < 0).at(-1) ?? null,
    frameTreesAfterRule: trees.filter((entry) => entry.at >= 0).slice(0, 20),
    commandsAfterRule: counts(
      connections
        .flatMap((peer) => peer.timeline)
        .filter((entry) => entry.at >= zero && entry.at <= failedAt)
        .map((entry) => entry.method)
    ),
    connections: connections.map((peer) => ({
      c: peer.index,
      commands: peer.timeline.length,
      afterRule: peer.timeline.filter((entry) => entry.at >= zero).length,
      unanswered: peer.timeline.filter((entry) => !answered(entry)).length,
      withheld: peer.withheld.length,
      injected: Boolean(peer.injected),
      frozen: peer.frozen,
      holderEnded: peer.holderEnded,
      closed: peer.closed,
    })),
    ...commands,
    withheldBeforeRule: {
      counts: counts(before.map((event) => event.method)),
      last: before.slice(-20).map((event) => ({
        m: event.method,
        s: suffix(event.sessionId),
        at: event.at - zero,
        ...(event.targetId !== undefined && { t: suffix(event.targetId) }),
      })),
    },
    withheldAfterRule: withheldAfterStop,
  };
}

export function forcedEvidenceLine(input) {
  try {
    return `forced evidence: ${JSON.stringify(forcedEvidence(input))}`;
  } catch (error) {
    return `forced evidence unavailable: ${error.message}`;
  }
}
