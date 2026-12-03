import { cdpProxy } from './cdp-proxy.mjs';

const paths = new Set([
  '/top',
  '/same',
  '/nested',
  '/cross',
  '/miss',
  '/next',
  '/protected',
  '/descendant',
  '/recovered',
]);
const suffix = (id) => (typeof id === 'string' && /^[\w.-]+$/.test(id) ? id.slice(-8) : undefined);
const methodName = (name) => (/^[A-Z][A-Za-z0-9]*\.[A-Za-z0-9]+$/.test(name) ? name : '?');

function fixturePath(url) {
  if (typeof url !== 'string' || !URL.canParse(url)) return undefined;
  const { pathname } = new URL(url);
  return paths.has(pathname) ? pathname : undefined;
}

export async function evalFrameWire(wsUrl) {
  const pending = new Map();
  const targets = new Map();
  const recent = new Map();
  const transitions = new Map();
  const around = new Map();
  const seen = new Set();
  const start = performance.now();
  let seq = 0;
  let until = 0;
  const keep = (map, line, limit) => {
    map.set(seq, line);
    if (map.size > limit) map.delete(map.keys().next().value);
  };
  const proxy = await cdpProxy(wsUrl, {
    transform: null,
    observe(direction, msg, connection) {
      const key = `${connection}:${msg.id}`;
      const call = direction === 'client' ? msg : pending.get(key);
      const method = methodName(msg.method ?? call?.method);
      const p = msg.params ?? {};
      const r = msg.result ?? {};
      const sid = msg.sessionId ?? call?.sessionId;
      const sessionKey = (id) => `${connection}:${id}`;
      const child = r.sessionId ?? p.sessionId;
      const target =
        p.targetId ??
        p.targetInfo?.targetId ??
        r.targetInfo?.targetId ??
        call?.targetId ??
        targets.get(sessionKey(child)) ??
        targets.get(sessionKey(sid));
      if (direction === 'client') pending.set(key, { method, sessionId: sid, targetId: target });
      else if (msg.id !== undefined) pending.delete(key);
      if (child && target && ['Target.attachedToTarget', 'Target.attachToTarget'].includes(method))
        targets.set(sessionKey(child), target);
      const parts = [];
      const add = (name, val) => {
        if (val !== undefined) parts.push(`${name}=${val}`);
      };
      const doc = (frame) => {
        add('f', suffix(frame?.id));
        add('parent', suffix(frame?.parentId));
        add('l', suffix(frame?.loaderId));
        add('path', fixturePath(frame?.url));
        add('failed', fixturePath(frame?.unreachableUrl));
      };
      add('s', suffix(sid));
      add('child', suffix(child));
      add('t', suffix(target));
      add('f', suffix(p.frameId ?? p.context?.auxData?.frameId));
      add('l', suffix(p.loaderId));
      add('parent', suffix(p.parentFrameId ?? p.targetInfo?.parentFrameId));
      add('path', fixturePath(p.url ?? p.targetInfo?.url ?? r.targetInfo?.url ?? p.request?.url));
      if (p.frame || r.frameTree) doc(p.frame ?? r.frameTree.frame);
      if (r.frameTree?.childFrames?.length)
        add(
          'children',
          r.frameTree.childFrames
            .slice(0, 16)
            .map(({ frame }) => `${suffix(frame.id) ?? '?'}:${suffix(frame.loaderId) ?? '?'}`)
            .join(',')
        );
      add(
        'script',
        suffix(p.scriptId ?? p.data?.scriptId ?? p.callFrames?.[0]?.location?.scriptId)
      );
      if (Array.isArray(r.targetInfos))
        add(
          'targets',
          r.targetInfos
            .slice(0, 30)
            .map((i) => `${suffix(i.targetId) ?? '?'}:${fixturePath(i.url) ?? '-'}`)
            .join(',')
        );
      add('ctx', suffix(p.context?.uniqueId ?? p.uniqueContextId ?? p.executionContextUniqueId));
      if (Number.isSafeInteger(p.executionContextId ?? p.context?.id))
        add('num', p.executionContextId ?? p.context.id);
      if (typeof p.context?.auxData?.isDefault === 'boolean')
        add('default', p.context.auxData.isDefault);
      if (['swap', 'remove', 'instrumentation', 'other'].includes(p.reason))
        add('reason', p.reason);
      if (Number.isInteger(msg.error?.code)) add('code', msg.error.code);
      const kind =
        direction === 'client' ? 'call' : msg.method ? 'event' : msg.error ? 'error' : 'reply';
      seq++;
      const line = [
        `${seq}`,
        `+${Math.round(performance.now() - start)}ms`,
        `c${connection}`,
        kind,
        Number.isSafeInteger(msg.id) ? msg.id : '-',
        method,
        ...parts,
      ].join(' ');
      for (const path of ['/protected', '/recovered']) {
        if (!seen.has(path) && line.includes(path)) {
          seen.add(path);
          for (const [n, row] of recent) around.set(n, row);
          until = seq + 128;
        }
      }
      if (seq <= until) around.set(seq, line);
      keep(recent, line, 96);
      if (
        kind === 'event' &&
        /^(Target\.|Page\.frame|Runtime\.executionContext|Debugger\.(paused|resumed))/.test(method)
      )
        keep(transitions, line, 128);
    },
  });
  return {
    url: proxy.url,
    close: proxy.close,
    failure(error) {
      const lines = [...new Map([...around, ...transitions, ...recent])]
        .sort(([a], [b]) => a - b)
        .map(([, line]) => line);
      return new Error(
        `${error.message}\nholder wire (${lines.length}/${seq} messages):\n${lines.join('\n')}`,
        { cause: error }
      );
    },
  };
}
