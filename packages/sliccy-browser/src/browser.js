import { appendFile } from 'node:fs/promises';
import path from 'node:path';
import { connect } from './connect.js';
import {
  blocked,
  clearHandler,
  dialogs as dialogRecords,
  refusal as dialogRefusal,
  hold,
  report,
  setHandler,
} from './dialogs.js';
import { resolveCdpEndpoint } from './discover.js';
import { buildBrowserFetchScript } from './fetch-script.js';
import {
  documentDecision,
  documentRefusal,
  dropProtectedCookies,
  isProtectedUrl,
  REFUSAL,
  refusal,
  refuseProtected,
} from './guard.js';
import { version } from './version.js';

export { REFUSAL, resolveCdpEndpoint, version };

const LOAD_TIMEOUT_MS = 15000;
const HELD_FRAMES = 100;
const UNKNOWN_SOCKET_WARNING =
  'browser.websocket: frames from sockets opened before the first attach are ignored in discovered mode; reload the tab or reconnect the socket after the first attach to make them visible';
const RECORDER = `(() => {
  if (globalThis.__sliccWsSent) return true;
  const sent = [];
  const send = WebSocket.prototype.send;
  WebSocket.prototype.send = function (data) {
    if (typeof data === 'string') {
      sent.push([this.url, data]);
      if (sent.length > 64) sent.shift();
    }
    return send.call(this, data);
  };
  const take = (data) => {
    const at = sent.findIndex((entry) => entry[1] === data);
    return at < 0 ? null : sent.splice(at, 1)[0][0];
  };
  Object.defineProperty(globalThis, '__sliccWsSent', { value: Object.freeze({ take }) });
  return true;
})()`;

let opening;
let discovered = false;
let endpoint;
const sessions = new Map();
const tabsBySession = new Map();
const sockets = new Map();
const held = new Map();
const recorders = new Map();
const networkless = new Map();
const subscribers = new Map();
const documents = new Map();
const mainFrames = new Map();
const childFrames = new Map();
const frameTreeReads = new Map();
const documentGens = new Map();
let seq = 1;
let listening = false;
let active = 0;
let idle;

function openClient() {
  if (!opening) {
    opening = openResolved().catch((error) => {
      opening = undefined;
      discovered = false;
      throw error;
    });
  }
  return opening;
}

async function openResolved() {
  const explicit = process.env.SLICC_CDP_URL;
  if (typeof explicit === 'string' && explicit.trim().length > 0) {
    discovered = false;
    endpoint = explicit.trim();
    return connect();
  }
  const { url } = await resolveCdpEndpoint();
  discovered = true;
  endpoint = url;
  return connect({ url });
}

async function liveInfo(tab) {
  const targetId = targetIdOf(tab);
  const client = await openClient();
  const result = await client.send('Target.getTargets');
  const infos = Array.isArray(result?.targetInfos) ? result.targetInfos : [];
  return (
    infos.find((info) => info && typeof info.targetId === 'string' && info.targetId === targetId) ??
    null
  );
}

async function urlOf(tab) {
  return (await liveInfo(tab))?.url ?? '';
}

async function readRoot(targetId) {
  const cached = sessions.get(targetId);
  const client = await openClient();
  const sessionId = cached ?? (await client.attach(targetId).catch(() => undefined));
  if (!sessionId) return { originRead: 'failed' };
  try {
    const result = await client.send('Page.getFrameTree', {}, sessionId);
    const root = result?.frameTree?.frame;
    return root ? frameFacts(root) : { originRead: 'ok' };
  } catch {
    return { originRead: 'failed' };
  } finally {
    if (!cached) await client.send('Target.detachFromTarget', { sessionId }).catch(() => undefined);
  }
}

function decisionForEvidence(info, root) {
  const reported = documentDecision(
    { ...root, url: info.url, type: info.type, contextOrigin: info.securityOrigin },
    discovered
  );
  if (reported.denied) return reported;
  const observed = documentDecision(root, discovered, true);
  if (observed.denied) return observed;
  return reported.contentDenied
    ? reported
    : observed.contentDenied
      ? observed
      : (root.seal ?? reported);
}

function replacedRoot(known, read) {
  return (
    known?.frameId &&
    read.frameId &&
    (known.frameId !== read.frameId || (read.loaderId && known.loaderId !== read.loaderId))
  );
}

function rootEvidence(known, read, info) {
  if (!known || replacedRoot(known, read)) return { url: info.url, ...read };
  return {
    ...known,
    ...read,
    loaderId: read.loaderId || known.loaderId,
    securityOrigin: read.securityOrigin ?? known.securityOrigin,
  };
}

async function inspectedDecision(info) {
  const { targetId } = info;
  const gen = documentGens.get(targetId);
  const prior = documents.get(targetId);
  const read = await readRoot(targetId);
  const known = documents.get(targetId);
  if (gen !== documentGens.get(targetId)) return decisionForEvidence(info, known ?? info);
  const root = rootEvidence(
    prior ?? (read.originRead === 'failed' ? undefined : known),
    read,
    info
  );
  const reported = known && known !== prior ? (known.reported ?? known) : info;
  return applyDocumentUrl(targetId, root, reported);
}

async function tabDecision(info, { listed = false, inspect = false } = {}) {
  if (!info) return { denied: refusal('session.invalid') };
  if (discovered && info.type !== 'page') return { denied: refusal('session.pageOnly') };
  const { targetId } = info;
  if (documentRefusal(info, discovered) || listed) {
    const decision = await inspectedDecision(info);
    if (decision.denied || decision.contentDenied || listed) return decision;
  }
  if (inspect && !sessions.has(targetId)) await sessionFor(targetId, info);
  return documents.get(targetId) ?? {};
}

function visibleTab(info, origin) {
  return {
    targetId: info.targetId,
    url: origin ?? info.url,
    title: origin !== undefined ? '' : info.title,
  };
}

async function checkTab(tab, inspect = true, forwarding = false) {
  const info = await liveInfo(tab);
  const targetId = info?.targetId;
  if (inspect && sessions.has(targetId) && needsOriginRetry(targetId, forwarding)) {
    await readSessionTree(await openClient(), targetId, sessions.get(targetId));
  }
  const decision = await tabDecision(info, { inspect });
  const denied =
    decision.denied ?? decision.contentDenied ?? (forwarding && forwardingRefusal(targetId));
  if (denied) throw new Error(denied);
}

async function withGuardedTab(tab, work) {
  return targeting(tab, async () => {
    await checkTab(tab);
    const result = await work();
    await checkTab(tab, false);
    return result;
  });
}

async function targeting(tab, work) {
  const targetId = targetIdOf(tab);
  report(targetId);
  if (await blocked(targetId, () => urlOf(tab))) throw new Error(dialogRefusal(targetId));
  try {
    return await work();
  } finally {
    report(targetId);
  }
}

async function using(work) {
  active += 1;
  clearTimeout(idle);
  idle = undefined;
  try {
    return await work();
  } finally {
    active -= 1;
    release();
  }
}

function release() {
  if (active > 0 || subscribers.size > 0 || !opening || idle) return;
  idle = setTimeout(closeIdle, 0);
}

function closeIdle() {
  idle = undefined;
  if (active > 0 || subscribers.size > 0 || !opening) return;
  const closing = opening;
  opening = undefined;
  discovered = false;
  sessions.clear();
  tabsBySession.clear();
  sockets.clear();
  held.clear();
  recorders.clear();
  networkless.clear();
  documents.clear();
  mainFrames.clear();
  childFrames.clear();
  frameTreeReads.clear();
  documentGens.clear();
  listening = false;
  closing.then(
    (client) => client.close(),
    () => undefined
  );
}

function ignoreMethod(prefix) {
  return (error) => {
    const message = error instanceof Error ? error.message : String(error);
    if (message.startsWith(prefix)) return undefined;
    throw error;
  };
}

async function sessionFor(targetId, info) {
  const client = await openClient();
  const cached = sessions.get(targetId);
  if (cached) {
    await hold(endpoint, targetId);
    return { client, sessionId: cached };
  }
  listen(client);
  const sessionId = await client.attach(targetId);
  tabsBySession.set(sessionId, targetId);
  const previous = documents.get(targetId);
  forgetDocument(targetId);
  if (previous?.originRead) documents.set(targetId, previous);
  await client.send('Page.enable', {}, sessionId).catch(ignoreMethod('Page.enable:'));
  await client.send('Runtime.enable', {}, sessionId).catch(ignoreMethod('Runtime.enable:'));
  await client.send('Network.enable', {}, sessionId).catch((error) => {
    ignoreMethod('Network.enable:')(error);
    networkless.set(sessionId, error.message);
  });
  sessions.set(targetId, sessionId);
  await seedDocumentClass(client, targetId, sessionId);
  if (info && !documents.has(targetId)) applyDocumentUrl(targetId, info);
  await readSessionTree(client, targetId, sessionId);
  await hold(endpoint, targetId);
  return { client, sessionId };
}

function listen(client) {
  if (listening) return;
  listening = true;
  client.on('Network.webSocketCreated', (message) => {
    const { requestId, url } = message?.params ?? {};
    if (typeof requestId !== 'string' || typeof url !== 'string') return;
    const targetId = tabsBySession.get(message.sessionId);
    if (targetId === undefined) return;
    sockets.set(
      socketKey(message.sessionId, requestId),
      documents.get(targetId)?.denied || documents.get(targetId)?.contentDenied ? null : url
    );
  });
  client.on('Network.webSocketClosed', (message) => {
    const key = socketKey(message?.sessionId, message?.params?.requestId);
    sockets.delete(key);
    held.delete(key);
  });
  client.on('Network.webSocketFrameReceived', (message) => dispatchFrame(message));
  client.on('Network.webSocketFrameSent', (message) => void learnUrl(client, message));
  client.on('Page.frameNavigated', (message) => onFrameNavigated(message));
  client.on('Page.frameAttached', (message) => onFrameAttached(message));
  client.on('Page.frameDetached', (message) => onFrameDetached(message));
  client.on('Page.navigatedWithinDocument', (message) => onNavigatedWithinDocument(message));
  client.on('Target.targetInfoChanged', (message) => onTargetInfo(message?.params?.targetInfo));
  client.on('Target.targetCreated', (message) => onTargetInfo(message?.params?.targetInfo));
  client.on('Target.detachedFromTarget', (message) => onSessionEnded(message));
  client.on('Target.targetDestroyed', (message) => onTargetGone(message?.params?.targetId));
  client.on('Target.targetCrashed', (message) => onTargetGone(message?.params?.targetId));
  client.on('Inspector.targetCrashed', (message) => onSessionEnded(message));
  client.on('Inspector.detached', (message) => onSessionEnded(message));
  if (discovered)
    void client.send('Target.setDiscoverTargets', { discover: true }).catch(() => undefined);
}

function socketKey(sessionId, requestId) {
  return `${sessionId ?? ''} ${requestId ?? ''}`;
}

function dispatchFrame(message) {
  const params = message?.params;
  const response = params?.response;
  if (response?.opcode !== 1 || typeof response.payloadData !== 'string') return;
  const targetId = tabsBySession.get(message.sessionId);
  if (targetId === undefined) return;
  const key = socketKey(message.sessionId, params.requestId);
  const url = sockets.get(key);
  if (forwardingRefusal(targetId)) return;
  if (url === null) {
    if (discovered) noteUnknownDrop(targetId);
    return;
  }
  if (typeof url === 'string') {
    route(targetId, url, response.payloadData, () => true);
    return;
  }
  if (discovered) {
    noteUnknownDrop(targetId);
    return;
  }
  route(targetId, url, response.payloadData, (sub) => sub.urlMatch === undefined);
  holdFrame(message.sessionId, targetId, key, response.payloadData);
}

function noteUnknownDrop(targetId) {
  for (const sub of subscribers.values()) {
    if (sub.targetId !== targetId) continue;
    sub.dropped += 1;
    if (sub.warnedUnknown) continue;
    sub.warnedUnknown = true;
    console.warn(UNKNOWN_SOCKET_WARNING);
  }
}

function route(targetId, url, raw, which) {
  if (typeof url === 'string' && isProtectedUrl(url, discovered)) return;
  if (forwardingRefusal(targetId)) return;
  for (const sub of subscribers.values()) {
    if (sub.targetId !== targetId || !which(sub) || !urlMatches(sub, url)) continue;
    const body = parseFrame(raw, sub.filter?.parseAs);
    if (body === undefined || !whereMatches(sub.filter?.where, body)) continue;
    deliver(sub, project(body, sub.filter?.project));
  }
}

function frameUrl(frame) {
  const base = typeof frame?.url === 'string' ? frame.url : '';
  const fragment = typeof frame?.urlFragment === 'string' ? frame.urlFragment : '';
  return `${base}${fragment}`;
}

function clearTabSockets(targetId) {
  const sessionIds = new Set();
  for (const [sessionId, tab] of tabsBySession) {
    if (tab === targetId) sessionIds.add(sessionId);
  }
  const current = sessions.get(targetId);
  if (typeof current === 'string') sessionIds.add(current);
  for (const key of new Set([...sockets.keys(), ...held.keys()])) {
    const at = key.indexOf(' ');
    const sessionId = at === -1 ? key : key.slice(0, at);
    if (!sessionIds.has(sessionId)) continue;
    sockets.set(key, null);
    held.delete(key);
  }
}

function classifiedFacts(facts, decision) {
  const seal =
    facts.seal ?? (decision.contentDenied && facts.originRead !== 'failed' ? decision : undefined);
  const { denied, contentDenied, origin } =
    decision.denied || decision.contentDenied ? decision : (seal ?? decision);
  return { ...facts, denied, contentDenied, origin, seal };
}

function applyDocumentUrl(targetId, facts, reported) {
  const decision = decisionForEvidence(reported ?? facts, facts);
  const notice = reported && {
    url: reported.url,
    type: reported.type,
    securityOrigin: reported.securityOrigin,
  };
  const current = classifiedFacts({ ...facts, reported: notice }, decision);
  documents.set(targetId, current);
  if (current.denied || current.contentDenied) {
    clearTabSockets(targetId);
    dropSubscribers(targetId);
  }
  return current;
}

function bumpDocumentGen(targetId) {
  documentGens.set(targetId, (documentGens.get(targetId) ?? 0) + 1);
}

function forgetDocument(targetId) {
  documents.delete(targetId);
  mainFrames.delete(targetId);
  childFrames.delete(targetId);
  frameTreeReads.delete(targetId);
  bumpDocumentGen(targetId);
}

function needsOriginRetry(targetId, forwarding) {
  const needsRead = (frame) =>
    frame?.originRead === 'failed' && (frame.denied || frame.contentDenied);
  return (
    needsRead(documents.get(targetId)) ||
    (forwarding && [...(childFrames.get(targetId)?.values() ?? [])].some(needsRead))
  );
}

function forwardingRefusal(targetId) {
  const doc = documents.get(targetId);
  const main = doc?.denied ?? doc?.contentDenied;
  if (main) return main;
  for (const frame of childFrames.get(targetId)?.values() ?? []) {
    const denied = frame?.denied ?? frame?.contentDenied;
    if (denied) return denied;
  }
  return undefined;
}

function setChildFrame(targetId, frameId, facts) {
  let kids = childFrames.get(targetId);
  if (!kids) {
    kids = new Map();
    childFrames.set(targetId, kids);
  }
  if (!facts && kids.has(frameId)) return;
  const known = kids.get(frameId);
  if (known?.loaderId && facts?.loaderId === known.loaderId)
    facts = rootEvidence(known, facts, facts);
  const child = facts && { ...facts, type: 'iframe' };
  kids.set(frameId, child && classifiedFacts(child, documentDecision(child, discovered, true)));
}

function scheduleFrameTreeRead(targetId) {
  let state = frameTreeReads.get(targetId);
  if (!state) {
    state = { dirty: false, running: false };
    frameTreeReads.set(targetId, state);
  }
  state.dirty = true;
  if (state.running) return;
  state.running = true;
  queueMicrotask(() => {
    void runFrameTreeReads(targetId);
  });
}

async function runFrameTreeReads(targetId) {
  const state = frameTreeReads.get(targetId);
  if (!state) return;
  try {
    while (state.dirty) {
      state.dirty = false;
      const sessionId = sessions.get(targetId);
      if (typeof sessionId !== 'string') break;
      const client = await openClient();
      if (sessions.get(targetId) !== sessionId) break;
      await readSessionTree(client, targetId, sessionId, true);
    }
  } catch {
    undefined;
  } finally {
    state.running = false;
  }
}

function frameFacts(frame) {
  return {
    url: frameUrl(frame),
    frameId: frame.id,
    loaderId: frame.loaderId,
    originRead: 'ok',
    documentURL: typeof frame.url === 'string' ? frame.url : undefined,
    securityOrigin: frame.securityOrigin,
    unreachableURL: frame.unreachableUrl,
  };
}

function applyFrameTree(targetId, tree, { onlyUnknown = false } = {}) {
  const root = tree.frame;
  if (
    root &&
    typeof root.id === 'string' &&
    (!onlyUnknown || documents.get(targetId)?.originRead === 'failed')
  ) {
    mainFrames.set(targetId, root.id);
    const facts = frameFacts(root);
    const known = documents.get(targetId);
    if (
      !known?.denied ||
      replacedRoot(known, facts) ||
      known.url === facts.url ||
      known.url === facts.unreachableURL
    )
      applyDocumentUrl(targetId, rootEvidence(known, facts, known ?? facts));
  }
  walkFrameTree(targetId, tree.childFrames, onlyUnknown);
}

function walkFrameTree(targetId, nodes, onlyUnknown) {
  if (!Array.isArray(nodes)) return;
  for (const node of nodes) {
    const frame = node?.frame;
    if (typeof frame?.id !== 'string') continue;
    const kids = childFrames.get(targetId);
    const recover = kids?.get(frame.id)?.originRead === 'failed';
    if (recover || (!kids?.get(frame.id) && (!onlyUnknown || kids?.has(frame.id)))) {
      setChildFrame(targetId, frame.id, frameFacts(frame));
    }
    walkFrameTree(targetId, node.childFrames, onlyUnknown);
  }
}

function dropSubscribers(targetId) {
  let removed = false;
  for (const [id, sub] of subscribers) {
    if (sub.targetId !== targetId) continue;
    subscribers.delete(id);
    removed = true;
  }
  if (removed) release();
}

function endTabSession(targetId, sessionId) {
  if (typeof sessionId === 'string') {
    tabsBySession.delete(sessionId);
    networkless.delete(sessionId);
    recorders.delete(sessionId);
  }
  if (sessions.get(targetId) === sessionId || sessionId === undefined) {
    sessions.delete(targetId);
  }
  forgetDocument(targetId);
  dropSubscribers(targetId);
}

function onSessionEnded(message) {
  const sessionId = message?.params?.sessionId ?? message?.sessionId;
  if (typeof sessionId !== 'string') return;
  const targetId = tabsBySession.get(sessionId);
  if (targetId === undefined) return;
  endTabSession(targetId, sessionId);
}

function onTargetGone(targetId) {
  if (typeof targetId !== 'string') return;
  const sessionId = sessions.get(targetId);
  endTabSession(targetId, sessionId);
}

async function seedDocumentClass(client, targetId, sessionId) {
  if (documents.has(targetId)) return;
  const result = await client.send('Target.getTargets').catch(() => undefined);
  if (documents.has(targetId) || sessions.get(targetId) !== sessionId) return;
  const info = result?.targetInfos?.find((entry) => entry?.targetId === targetId);
  if (info) applyDocumentUrl(targetId, { url: info.url, type: info.type });
}

function onFrameNavigated(message) {
  const frame = message?.params?.frame;
  if (!frame || typeof frame !== 'object') return;
  const targetId = tabsBySession.get(message.sessionId);
  if (targetId === undefined) return;
  if (frame.parentId === undefined) {
    const known = documents.get(targetId);
    const facts = frameFacts(frame);
    if (
      known?.loaderId &&
      known.frameId === facts.frameId &&
      (!facts.loaderId || known.loaderId === facts.loaderId)
    ) {
      applyDocumentUrl(targetId, rootEvidence(known, facts, facts));
      return;
    }
    bumpDocumentGen(targetId);
    childFrames.delete(targetId);
    if (discovered) clearTabSockets(targetId);
    if (typeof frame.id === 'string') mainFrames.set(targetId, frame.id);
    applyDocumentUrl(targetId, facts);
    return;
  }
  if (typeof frame.id !== 'string') return;
  setChildFrame(targetId, frame.id, frameFacts(frame));
  scheduleFrameTreeRead(targetId);
}

function onFrameAttached(message) {
  const params = message?.params ?? {};
  const targetId = tabsBySession.get(message.sessionId);
  if (targetId === undefined) return;
  const frameId = typeof params.frameId === 'string' ? params.frameId : undefined;
  if (frameId === undefined) return;
  setChildFrame(targetId, frameId, null);
  scheduleFrameTreeRead(targetId);
}

function onFrameDetached(message) {
  const params = message?.params ?? {};
  const targetId = tabsBySession.get(message.sessionId);
  if (targetId === undefined) return;
  const frameId = typeof params.frameId === 'string' ? params.frameId : undefined;
  if (frameId === undefined) return;
  const kids = childFrames.get(targetId);
  if (!kids) return;
  kids.delete(frameId);
  if (kids.size === 0) childFrames.delete(targetId);
  scheduleFrameTreeRead(targetId);
}

function onNavigatedWithinDocument(message) {
  const params = message?.params ?? {};
  const targetId = tabsBySession.get(message.sessionId);
  if (targetId === undefined) return;
  const frameId = typeof params.frameId === 'string' ? params.frameId : undefined;
  const main = mainFrames.get(targetId);
  if (typeof params.url !== 'string') {
    scheduleFrameTreeRead(targetId);
    return;
  }
  if (frameId !== undefined && frameId !== main && frameId !== targetId) {
    const known = childFrames.get(targetId)?.get(frameId);
    if (!known?.denied && !known?.contentDenied)
      setChildFrame(targetId, frameId, { ...known, url: params.url });
    scheduleFrameTreeRead(targetId);
    return;
  }
  onTargetInfo({ targetId, type: 'page', url: params.url });
}

async function readSessionTree(client, targetId, sessionId, onlyUnknown = false) {
  const gen = documentGens.get(targetId);
  const prior = documents.get(targetId);
  const candidates = new Map(childFrames.get(targetId));
  const apply = (result) => {
    if (sessions.get(targetId) === sessionId && documentGens.get(targetId) === gen)
      applySessionTree(targetId, prior, candidates, result, onlyUnknown);
  };
  let received = false;
  let replyError;
  try {
    await client.send('Page.getFrameTree', {}, sessionId, undefined, (error, result) => {
      received = true;
      replyError = error;
      apply(error ? undefined : result);
    });
  } catch (error) {
    if (!received) apply(undefined);
    else if (error !== replyError) throw error;
  }
}

function applySessionTree(targetId, prior, candidates, result, onlyUnknown) {
  if (result === undefined) {
    const known = documents.get(targetId);
    applyDocumentUrl(
      targetId,
      { url: '', ...prior, originRead: 'failed' },
      known?.reported ?? known
    );
    for (const [id, facts] of candidates) {
      if (childFrames.get(targetId)?.get(id) === facts)
        setChildFrame(targetId, id, { url: '', ...facts, originRead: 'failed' });
    }
    return;
  }
  if (result?.frameTree) applyFrameTree(targetId, result.frameTree, { onlyUnknown });
  const known = documents.get(targetId);
  if (known?.originRead === 'failed')
    applyDocumentUrl(targetId, { ...known, originRead: 'ok' }, known.reported);
  for (const [id, facts] of candidates) {
    if (facts?.originRead === 'failed' && childFrames.get(targetId)?.get(id) === facts)
      setChildFrame(targetId, id, { ...facts, originRead: 'ok' });
  }
}

function onTargetInfo(info) {
  if (!info || typeof info.targetId !== 'string' || typeof info.url !== 'string') return;
  const known = documents.get(info.targetId);
  const reported = { url: info.url, type: info.type, securityOrigin: info.securityOrigin };
  if (known?.frameId || known?.originRead) {
    applyDocumentUrl(info.targetId, known, reported);
  } else {
    applyDocumentUrl(info.targetId, reported);
  }
}

function holdFrame(sessionId, targetId, key, raw) {
  const wanted = [...subscribers.values()].some(
    (sub) => sub.targetId === targetId && sub.urlMatch !== undefined
  );
  if (!wanted) return;
  const frames = held.get(key) ?? [];
  frames.push(raw);
  if (frames.length > HELD_FRAMES) frames.shift();
  held.set(key, frames);
  record(sessionId);
}

function record(sessionId) {
  if (recorders.has(sessionId)) return recorders.get(sessionId);
  const installing = openClient()
    .then((client) =>
      client.send('Runtime.evaluate', { expression: RECORDER, returnByValue: true }, sessionId)
    )
    .catch(() => undefined);
  recorders.set(sessionId, installing);
  return installing;
}

async function learnUrl(client, message) {
  if (discovered) return;
  const sessionId = message?.sessionId;
  const { requestId, response } = message?.params ?? {};
  const key = socketKey(sessionId, requestId);
  if (sockets.has(key) || !recorders.has(sessionId)) return;
  if (response?.opcode !== 1 || typeof response.payloadData !== 'string') return;
  await recorders.get(sessionId);
  const targetId = tabsBySession.get(sessionId);
  if (!targetId || forwardingRefusal(targetId)) return;
  const found = await client
    .send(
      'Runtime.evaluate',
      {
        expression: `globalThis.__sliccWsSent?.take(${JSON.stringify(response.payloadData)}) ?? null`,
        returnByValue: true,
      },
      sessionId
    )
    .catch(() => undefined);
  const url = found?.result?.value;
  if (typeof url !== 'string' || sockets.has(key)) return;
  sockets.set(key, url);
  const frames = held.get(key) ?? [];
  held.delete(key);
  if (isProtectedUrl(url, discovered)) return;
  for (const raw of frames) route(targetId, url, raw, (sub) => sub.urlMatch !== undefined);
}

function urlMatches(sub, url) {
  if (sub.urlMatch === undefined) return true;
  return typeof url === 'string' && sub.urlMatchRe.test(url);
}

function isPlainObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function subsetMatch(value, template) {
  for (const key of Object.keys(template)) {
    const expected = template[key];
    const actual = value[key];
    if (isPlainObject(expected)) {
      if (!isPlainObject(actual) || !subsetMatch(actual, expected)) return false;
    } else if (!Object.is(actual, expected)) {
      return false;
    }
  }
  return true;
}

function whereMatches(where, body) {
  if (!isPlainObject(where) || Object.keys(where).length === 0) return true;
  return isPlainObject(body) && subsetMatch(body, where);
}

function parseFrame(raw, parseAs) {
  if (parseAs === 'text') return raw;
  try {
    return JSON.parse(raw);
  } catch {
    return undefined;
  }
}

function project(body, fields) {
  if (!Array.isArray(fields) || fields.length === 0 || !isPlainObject(body)) return body;
  const out = {};
  for (const field of fields) if (field in body) out[field] = body[field];
  return out;
}

function targetIdOf(tab) {
  if (typeof tab === 'string') return tab;
  if (tab && typeof tab === 'object' && typeof tab.targetId === 'string') return tab.targetId;
  throw new TypeError('browser: expected a tab handle or targetId string');
}

function patternOf(value) {
  if (value === undefined) return undefined;
  if (value instanceof RegExp) return value.source;
  if (typeof value === 'string') return value;
  throw new TypeError('browser: url match must be a string or RegExp');
}

function compilePattern(source, label) {
  try {
    return new RegExp(source);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    throw new Error(`${label}: invalid url match regex: ${message}`);
  }
}

function hostnameOf(url) {
  try {
    return new URL(url).hostname;
  } catch {
    return null;
  }
}

function originOf(url) {
  try {
    return new URL(url).origin;
  } catch {
    return null;
  }
}

async function listTabs() {
  const client = await openClient();
  const result = await client.send('Target.getTargets');
  const infos = Array.isArray(result?.targetInfos) ? result.targetInfos : [];
  return infos
    .filter((info) => info && info.type === 'page' && typeof info.targetId === 'string')
    .map((info) => ({
      targetId: info.targetId,
      type: info.type,
      url: typeof info.url === 'string' ? info.url : '',
      title: typeof info.title === 'string' ? info.title : '',
    }));
}

export async function findTab(query) {
  return using(() => findTabNow(query));
}

async function matchingTab(matches) {
  const tabs = await listTabs();
  for (const info of tabs) {
    const decision = await tabDecision(info, { listed: true });
    if (decision.denied) continue;
    const tab = visibleTab(info, decision.origin);
    if (matches(tab.url)) return tab;
  }
  return null;
}

async function findTabNow(query = {}) {
  const domain = typeof query.domain === 'string' ? query.domain.toLowerCase() : undefined;
  const urlMatch = patternOf(query.urlMatch);
  if (domain === undefined && urlMatch === undefined) {
    throw new Error('browser.findTab: query requires `domain` or `urlMatch`');
  }
  const re = urlMatch === undefined ? undefined : compilePattern(urlMatch, 'browser.findTab');
  return matchingTab(
    (url) =>
      (domain === undefined || hostnameOf(url)?.toLowerCase() === domain) && (!re || re.test(url))
  );
}

export async function ensureTab(url, options) {
  return using(() => ensureTabNow(url, options));
}

async function ensureTabNow(url, options = {}) {
  if (typeof url !== 'string' || url.length === 0) {
    throw new TypeError('browser.ensureTab: url must be a string');
  }
  await openClient();
  refuseProtected(url, discovered);
  const matchUrl = patternOf(options.matchUrl);
  const re = matchUrl === undefined ? undefined : compilePattern(matchUrl, 'browser.ensureTab');
  const wanted = originOf(url);
  const match = await matchingTab((visible) =>
    re ? re.test(visible) : wanted && originOf(visible) === wanted
  );
  if (match) return match;
  const client = await openClient();
  const created = await client.send('Target.createTarget', {
    url: 'about:blank',
    background: true,
  });
  const targetId = created?.targetId;
  if (typeof targetId !== 'string' || targetId.length === 0) {
    throw new Error('Target.createTarget returned no targetId');
  }
  const { sessionId } = await sessionFor(targetId);
  try {
    if (url === 'about:blank') await waitForLoad(client, sessionId);
    else await navigateAndWait(client, sessionId, url);
    const live = (await listTabs()).find((tab) => tab.targetId === targetId);
    const { denied, origin } = await tabDecision(live, { listed: true });
    if (denied) throw new Error(denied);
    return visibleTab(live, origin);
  } catch (error) {
    await client.send('Target.closeTarget', { targetId }).catch(() => undefined);
    throw error;
  }
}

function evalSource(tab, source) {
  return evaluate(tab, source, false);
}

function evalSourceAsync(tab, source) {
  return evaluate(tab, source, true);
}

export { evalSource as eval, evalSourceAsync as evalAsync };

function evaluate(tab, source, awaitPromise, decodeJson = true) {
  return using(() => evaluateNow(tab, source, awaitPromise, decodeJson));
}

async function evaluateNow(tab, source, awaitPromise, decodeJson) {
  return withGuardedTab(tab, async () => {
    const { client, sessionId } = await sessionFor(targetIdOf(tab));
    const result = await client.send(
      'Runtime.evaluate',
      {
        expression: serializeEvalSource(source),
        returnByValue: true,
        awaitPromise,
      },
      sessionId
    );
    if (result?.exceptionDetails) {
      throw new Error(exceptionMessage(result.exceptionDetails));
    }
    const value = result?.result?.value;
    return decodeJson ? unwrapEvalResult(value) : value;
  });
}

export async function cookie(tab, name) {
  if (typeof name !== 'string') throw new TypeError('browser.cookie: name must be a string');
  return using(() => cookieNow(tab, name));
}

async function cookieNow(tab, name) {
  return withGuardedTab(tab, async () => {
    const { client, sessionId } = await sessionFor(targetIdOf(tab));
    const params = discovered ? { urls: [await urlOf(tab)] } : {};
    const result = await client.send('Network.getCookies', params, sessionId);
    const cookies = Array.isArray(result?.cookies) ? result.cookies : [];
    const visible = dropProtectedCookies(cookies, discovered);
    const hit = visible.find((item) => item && item.name === name);
    return hit && typeof hit.value === 'string' ? hit.value : null;
  });
}

export async function localStorage(tab, key) {
  if (typeof key !== 'string') throw new TypeError('browser.localStorage: key must be a string');
  const raw = await evaluate(
    tab,
    `(function(){try{var v=window.localStorage.getItem(${JSON.stringify(key)});return v===null?null:String(v);}catch(e){return null;}})()`,
    false,
    false
  );
  if (raw === null || raw === undefined) return null;
  return typeof raw === 'string' ? raw : String(raw);
}

function resolveFetchUrl(url, base) {
  try {
    return new URL(url, base).href;
  } catch {
    throw new TypeError(refusal('url.invalid'));
  }
}

async function baseUriOf(tab) {
  const { client, sessionId } = await sessionFor(targetIdOf(tab));
  const result = await client.send(
    'Runtime.evaluate',
    { expression: 'document.baseURI', returnByValue: true },
    sessionId
  );
  if (result?.exceptionDetails) {
    throw new Error(exceptionMessage(result.exceptionDetails));
  }
  const value = result?.result?.value;
  return typeof value === 'string' ? value : '';
}

async function evaluateFetchScript(tab, script) {
  const { client, sessionId } = await sessionFor(targetIdOf(tab));
  const result = await client.send(
    'Runtime.evaluate',
    {
      expression: serializeEvalSource(script),
      returnByValue: true,
      awaitPromise: true,
    },
    sessionId
  );
  if (result?.exceptionDetails) {
    throw new Error(exceptionMessage(result.exceptionDetails));
  }
  return unwrapEvalResult(result?.result?.value);
}

export async function fetch(tab, url, opts = {}) {
  if (typeof url !== 'string') throw new TypeError('browser.fetch: url must be a string');
  return using(async () => {
    await openClient();
    return withGuardedTab(tab, async () => {
      let absolute = url;
      if (discovered || !URL.canParse(url)) {
        const baseURI = await baseUriOf(tab);
        refuseProtected(baseURI, discovered);
        absolute = resolveFetchUrl(url, baseURI);
      }
      refuseProtected(absolute, discovered);
      const script = await buildBrowserFetchScript(absolute, opts);
      return evaluateFetchScript(tab, script);
    });
  });
}

function serializeEvalSource(source) {
  if (typeof source === 'function') return `(${source.toString()})()`;
  if (typeof source === 'string') return source;
  throw new TypeError('browser.eval/evalAsync: source must be a function or string');
}

function exceptionMessage(details) {
  const description = details.exception?.description;
  if (typeof description === 'string') return description;
  if (typeof details.text === 'string') return details.text;
  return 'evaluation failed';
}

function unwrapEvalResult(value) {
  if (typeof value !== 'string') return value;
  const first = tryParseJson(value);
  if (first === undefined) return value;
  if (first !== null && typeof first === 'object') return first;
  if (typeof first === 'string') {
    const trimmed = first.trim();
    if (trimmed.length > 0 && (trimmed[0] === '{' || trimmed[0] === '[')) {
      const second = tryParseJson(first);
      if (second !== null && typeof second === 'object') return second;
    }
    return first;
  }
  return value;
}

function tryParseJson(text) {
  const trimmed = text.trim();
  if (trimmed.length === 0) return undefined;
  const first = trimmed[0];
  const looksJson =
    first === '{' ||
    first === '[' ||
    first === '"' ||
    first === '-' ||
    (first >= '0' && first <= '9') ||
    trimmed === 'true' ||
    trimmed === 'false' ||
    trimmed === 'null';
  if (!looksJson) return undefined;
  try {
    return JSON.parse(trimmed);
  } catch {
    return undefined;
  }
}

function pageIsSettled(client, sessionId) {
  return client
    .send(
      'Runtime.evaluate',
      { expression: 'document.readyState', returnByValue: true },
      sessionId,
      1000
    )
    .then((result) => {
      const state = result?.result?.value;
      return state !== 'loading' && state !== 'interactive';
    })
    .catch((error) => {
      const message = error instanceof Error ? error.message : String(error);
      if (
        message.startsWith('Runtime.evaluate timed out') ||
        message.startsWith('Runtime.evaluate:')
      ) {
        return true;
      }
      throw error;
    });
}

function navigateAndWait(client, sessionId, url) {
  return new Promise((resolve, reject) => {
    let settled = false;
    let timer;
    const finish = (error) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      client.off('Page.loadEventFired', listener);
      if (error) reject(error);
      else resolve();
    };
    const listener = (message) => {
      if (typeof message?.sessionId === 'string' && message.sessionId !== sessionId) return;
      finish();
    };
    client.on('Page.loadEventFired', listener);
    timer = setTimeout(() => finish(), LOAD_TIMEOUT_MS);
    client.send('Page.navigate', { url }, sessionId).then(
      (result) => {
        if (result?.errorText) finish(new Error(`navigate: ${result.errorText}`));
        else if (!result?.loaderId) finish();
      },
      (error) => finish(error)
    );
  });
}

function waitForLoad(client, sessionId) {
  return new Promise((resolve, reject) => {
    let settled = false;
    let timer;
    const finish = (error) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      client.off('Page.loadEventFired', listener);
      if (error) reject(error);
      else resolve();
    };
    const listener = (message) => {
      if (typeof message?.sessionId === 'string' && message.sessionId !== sessionId) return;
      finish();
    };
    client.on('Page.loadEventFired', listener);
    timer = setTimeout(() => finish(), LOAD_TIMEOUT_MS);
    pageIsSettled(client, sessionId).then(
      (ready) => {
        if (ready) finish();
      },
      (error) => finish(error)
    );
  });
}

function unsupported(sink) {
  const error = new Error(`browser.websocket: ${sink} is only available inside SLICC`);
  error.code = 'ENOTSUP';
  return error;
}

function validateSink(forward) {
  if (!forward || typeof forward !== 'object' || typeof forward.sink !== 'string') {
    throw new Error('browser.websocket: forward.sink is required');
  }
  switch (forward.sink) {
    case 'webhook':
    case 'scoop':
      throw unsupported(forward.sink);
    case 'vfs':
      if (typeof forward.path !== 'string' || !path.isAbsolute(forward.path)) {
        throw new Error('browser.websocket: vfs sink path must be an absolute path');
      }
      return;
    case 'log':
      return;
    default:
      throw new Error(`browser.websocket: unknown sink "${forward.sink ?? ''}"`);
  }
}

function toInfo(sub) {
  const info = {
    id: sub.id,
    targetId: sub.targetId,
    forward: sub.forward,
    createdAt: sub.createdAt,
  };
  if (sub.urlMatch !== undefined) info.urlMatch = sub.urlMatch;
  if (sub.filter !== undefined) info.filter = sub.filter;
  return info;
}

function makeHandle(sub) {
  return {
    ...toInfo(sub),
    get dropped() {
      return sub.dropped;
    },
    async update(patch = {}) {
      if (patch.urlMatch === null) {
        delete sub.urlMatch;
        delete sub.urlMatchRe;
      } else if (patch.urlMatch !== undefined) {
        const next = patternOf(patch.urlMatch);
        sub.urlMatchRe = compilePattern(next, 'browser.websocket');
        sub.urlMatch = next;
      }
      if (patch.filter === null) delete sub.filter;
      else if (patch.filter !== undefined) sub.filter = patch.filter;
      return toInfo(sub);
    },
    async close() {
      if (!subscribers.has(sub.id)) return false;
      subscribers.delete(sub.id);
      await sub.writing;
      release();
      return true;
    },
  };
}

function deliver(sub, payload) {
  const line = typeof payload === 'string' ? payload : JSON.stringify(payload);
  if (sub.forward.sink === 'log') {
    console.log(line);
    return;
  }
  if (sub.forward.sink === 'vfs') {
    sub.writing = sub.writing
      .then(() => appendFile(sub.forward.path, `${line}\n`))
      .catch(() => undefined);
  }
}

export async function onDialog(tab, handler) {
  const targetId = targetIdOf(tab);
  if (handler !== null && typeof handler !== 'function') {
    throw new TypeError('browser.onDialog: handler must be a function or null');
  }
  if (handler === null) {
    clearHandler(targetId);
    return null;
  }
  return using(() =>
    withGuardedTab(tab, async () => {
      await sessionFor(targetId);
      if (!(await hold(endpoint, targetId))) {
        throw new Error(`browser.onDialog: could not watch the dialogs of tab ${targetId}`);
      }
      setHandler(targetId, handler);
      return {
        targetId,
        async close() {
          return clearHandler(targetId, handler);
        },
      };
    })
  );
}

export function dialogs(tab) {
  return dialogRecords(tab === undefined ? undefined : targetIdOf(tab));
}

export const websocket = {
  on(tab, opts = {}) {
    const targetId = targetIdOf(tab);
    const urlMatch = patternOf(opts.urlMatch);
    let selector;
    const builder = {
      filter(next) {
        if (typeof next === 'function' || typeof next === 'string') {
          throw new TypeError(
            'browser.websocket: filter must be a declarative JSON object, not a function or string'
          );
        }
        selector = next;
        return builder;
      },
      async forward(sink) {
        validateSink(sink);
        return using(() => targeting(tab, () => subscribe(sink)));
      },
    };
    async function subscribe(sink) {
      await openClient();
      await checkTab(tab, true, true);
      const urlMatchRe =
        urlMatch === undefined ? undefined : compilePattern(urlMatch, 'browser.websocket');
      const { sessionId } = await sessionFor(targetId);
      const denied = forwardingRefusal(targetId);
      if (denied) throw new Error(denied);
      if (networkless.has(sessionId)) {
        throw new Error(`browser.websocket: ${networkless.get(sessionId)}`);
      }
      if (urlMatch !== undefined && !discovered) await record(sessionId);
      const id = `wssub-${seq++}-${Date.now().toString(36)}`;
      const sub = {
        id,
        targetId,
        forward: sink,
        createdAt: new Date().toISOString(),
        writing: Promise.resolve(),
        dropped: 0,
        warnedUnknown: false,
      };
      if (urlMatch !== undefined) {
        sub.urlMatch = urlMatch;
        sub.urlMatchRe = urlMatchRe;
      }
      if (selector !== undefined) sub.filter = selector;
      subscribers.set(id, sub);
      return makeHandle(sub);
    }
    return builder;
  },
  async list() {
    return [...subscribers.values()].map((sub) => toInfo(sub));
  },
};

const browser = {
  version,
  findTab,
  ensureTab,
  eval: evalSource,
  evalAsync: evalSourceAsync,
  cookie,
  localStorage,
  fetch,
  websocket,
  onDialog,
  dialogs,
};

export default browser;
