const tagPattern = /guard-\d+-\d+-\d+-(?:control|guarded)-[a-z0-9]+/g;
const safePath = /^(?:\/[\w.-]+)*\/?$/;
const answers = new Set([
  'Fetch.continueRequest',
  'Fetch.continueResponse',
  'Fetch.continueWithAuth',
  'Fetch.failRequest',
  'Fetch.fulfillRequest',
]);
const navigation = new Set([
  'Page.frameRequestedNavigation',
  'Page.frameStartedNavigating',
  'Page.frameNavigated',
  'Page.navigatedWithinDocument',
  'Page.frameStoppedLoading',
  'Page.loadEventFired',
  'Target.detachedFromTarget',
  'Inspector.detached',
]);
const network = new Set([
  'Network.requestWillBeSent',
  'Network.responseReceived',
  'Network.loadingFinished',
  'Network.loadingFailed',
]);
const watchedTypes = new Set(['Ping', 'Document']);

export const beaconRow = ({ id }) => id.startsWith('C5.');

const failed = (row) => [row.control, row.guarded, row.live].includes('fail');

function parse(url) {
  try {
    return new URL(url);
  } catch {
    return undefined;
  }
}

function placer(origins) {
  const names = new Map();
  for (const [name, origin] of Object.entries(origins ?? {}))
    names.set(origin, [...(names.get(origin) ?? []), name]);
  const place = (url, tags) => {
    const parsed = typeof url === 'string' ? parse(url) : undefined;
    if (!parsed) return { origin: url === undefined ? undefined : 'unparsed' };
    const path = parsed.pathname;
    const clean = safePath.test(path) && !tags.some((tag) => path.includes(tag));
    const where = {
      origin: names.get(parsed.origin)?.join('|') ?? 'other',
      path: clean ? path : 'other',
    };
    if (path === '/live') {
      where.step = parsed.searchParams.get('step') ?? null;
      const to = parsed.searchParams.get('to');
      if (to !== null) where.to = place(to, tags);
    }
    return where;
  };
  return place;
}

const sideOf = (text, tags) => tags.find((tag) => text.includes(tag))?.match(/control|guarded/)[0];

function outcome(reply) {
  if (!reply) return 'pending';
  if (reply.error === undefined) return 'ok';
  const message = String(reply.error);
  if (message.includes("hasn't seen this request")) return 'unseen';
  if (message.startsWith('slicc: refused')) return 'refused';
  return 'error';
}

export function beaconRecord(origins) {
  const place = placer(origins);
  const rows = new Map();
  const watch = (key) => {
    let row = rows.get(key);
    if (!row) {
      row = { arrivals: new WeakMap(), replies: new Map(), commands: [], clients: [] };
      rows.set(key, row);
    }
    return {
      onMessage(message) {
        const at = Date.now();
        if (message?.event) row.arrivals.set(message.event, at);
        else if (message?.method) row.arrivals.set(message, at);
        else if (message?.id !== undefined)
          row.replies.set(message.id, {
            at,
            ...(message.error ? { error: message.error.message } : {}),
          });
      },
      onCommand(command) {
        row.commands.push({ at: Date.now(), ...command });
      },
      attach(client) {
        if (client) row.clients.push(client);
      },
    };
  };
  const describe = (row, key, entries) => {
    const [id, target, variant] = JSON.parse(key);
    const tags = [
      ...new Set(
        row.commands.flatMap((c) => JSON.stringify(c.params ?? {}).match(tagPattern) ?? [])
      ),
    ];
    const sessions = new Map();
    const label = (session) => {
      if (!session) return undefined;
      if (!sessions.has(session)) sessions.set(session, `s${sessions.size + 1}`);
      return sessions.get(session);
    };
    const legs = tags.map((tag) => ({
      side: sideOf(tag, tags),
      startedAt: row.commands.find((c) => JSON.stringify(c.params ?? {}).includes(tag))?.at,
    }));
    const commands = row.commands
      .filter(
        (c) =>
          answers.has(c.method) ||
          c.method === 'Page.navigate' ||
          (c.method === 'Runtime.evaluate' && String(c.params?.expression).includes('sendBeacon'))
      )
      .map((c) => {
        const reply = row.replies.get(c.id);
        return {
          at: c.at,
          method: c.method,
          session: label(c.sessionId),
          side: sideOf(JSON.stringify(c.params ?? {}), tags),
          ...(answers.has(c.method) ? { request: c.params?.requestId } : {}),
          ...(c.method === 'Runtime.evaluate' ? { pre: true } : {}),
          ...(c.method === 'Page.navigate' ? place(c.params?.url, tags) : {}),
          repliedAt: reply?.at,
          outcome: outcome(reply),
        };
      });
    const followed = new Set();
    const events = [];
    for (const client of row.clients)
      for (const event of client.events ?? []) {
        const p = event.params ?? {};
        const at = row.arrivals.get(event);
        const base = { at, method: event.method, session: label(event.sessionId) };
        if (navigation.has(event.method)) {
          const frame = p.frame ?? {};
          events.push({
            ...base,
            ...((p.frameId ?? frame.id) ? { child: Boolean(frame.parentId) } : {}),
            ...(p.reason ? { reason: p.reason } : {}),
            ...(p.disposition ? { disposition: p.disposition } : {}),
            ...(p.navigationType ? { navigationType: p.navigationType } : {}),
            ...((frame.url ?? p.url) ? place(frame.url ?? p.url, tags) : {}),
            ...(frame.unreachableUrl ? { unreachable: place(frame.unreachableUrl, tags) } : {}),
          });
        } else if (event.method === 'Fetch.requestPaused') {
          events.push({
            ...base,
            request: p.requestId,
            network: p.networkId,
            resourceType: p.resourceType,
            ...(p.responseStatusCode ? { status: p.responseStatusCode } : {}),
            ...place(p.request?.url, tags),
          });
        } else if (network.has(event.method)) {
          const url = p.request?.url ?? p.response?.url;
          const watched =
            watchedTypes.has(p.type) ||
            (typeof url === 'string' && parse(url)?.pathname === '/live');
          if (event.method === 'Network.requestWillBeSent' && watched) followed.add(p.requestId);
          if (!followed.has(p.requestId)) continue;
          events.push({
            ...base,
            request: p.requestId,
            ...(p.type ? { type: p.type } : {}),
            ...(url ? place(url, tags) : {}),
            ...(p.response?.status ? { status: p.response.status } : {}),
            ...(p.errorText ? { errorText: p.errorText } : {}),
            ...(p.blockedReason ? { blockedReason: p.blockedReason } : {}),
            ...(p.canceled !== undefined ? { canceled: p.canceled } : {}),
          });
        }
      }
    const requests = (entries ?? [])
      .filter(
        (entry) => typeof entry?.url === 'string' && tags.some((tag) => entry.url.includes(tag))
      )
      .map((entry) => ({
        at: entry.time,
        method: entry.method,
        side: sideOf(entry.url, tags),
        ...place(entry.url, tags),
      }));
    return {
      type: 'C5_BEACON_RECORD',
      id,
      target,
      variant,
      recordedAt: Date.now(),
      legs,
      requests,
      commands,
      events,
    };
  };
  return {
    watch,
    failure(row, fixture, key) {
      const saved = rows.get(key);
      rows.delete(key);
      if (!saved || !beaconRow(row) || !failed(row)) return undefined;
      return describe(saved, key, fixture?.log());
    },
  };
}
