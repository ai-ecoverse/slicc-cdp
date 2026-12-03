import { createHash } from 'node:crypto';
import { cdpProxy } from './cdp-proxy.mjs';

const safeErrors = new Set([
  "slicc: refused: target is on seven's origin\n",
  'bridge evaluation navigated or superseded',
  'bridge evaluation timeout',
  'bridge document identity unavailable',
  'Cannot find context with specified id',
  'Execution context was destroyed.',
]);

export function diagnosticValue(value, key = '') {
  if (typeof value === 'string') {
    if (key === 'phase' && ['original', 'poll', 'superseded'].includes(value)) return value;
    if (key === 'side' && ['control', 'guarded'].includes(value)) return value;
    if (key === 'message') {
      return {
        kind: /refused/.test(value)
          ? 'refusal'
          : /navigated or superseded/.test(value)
            ? 'superseded'
            : /context.*(destroyed|specified id)/i.test(value)
              ? 'context'
              : 'error',
        ...(safeErrors.has(value) ? { text: value } : {}),
        sha256: createHash('sha256').update(value).digest('hex'),
        bytes: Buffer.byteLength(value),
      };
    }
    return {
      sha256: createHash('sha256').update(value).digest('hex'),
      bytes: Buffer.byteLength(value),
    };
  }
  if (Array.isArray(value)) return value.map((item) => diagnosticValue(item));
  if (value && typeof value === 'object')
    return Object.fromEntries(
      Object.entries(value).map(([name, item]) => [name, diagnosticValue(item, name)])
    );
  return value;
}

async function report(mismatch, summary) {
  try {
    await mismatch(summary);
  } catch {}
}

export function observeNestedExtensionDetail(send, mismatch) {
  return async (method, params, sessionId) => {
    if (method !== 'Target.getTargetInfo') return send(method, params, sessionId);
    try {
      return await send(method, params, sessionId);
    } catch (error) {
      const code = error?.cdp?.code;
      const message = typeof error?.message === 'string' ? error.message : '';
      const category = message.includes("can't keep seven's origin out")
        ? 'abandoned'
        : message.startsWith('slicc: refused:')
          ? 'guard-refusal'
          : message.startsWith('Target.getTargetInfo:')
            ? 'backend-error'
            : 'transport-error';
      await report(mismatch, {
        method,
        stage: 'error',
        ...(Number.isInteger(code) ? { code } : {}),
        category,
      });
      throw error;
    }
  };
}

export function observeErrorFrameSnapshot(send, mismatch) {
  return async (method, params, sessionId) => {
    if (method !== 'DOM.getDocument' || params?.depth !== 1) return send(method, params, sessionId);
    try {
      const result = await send(method, params, sessionId);
      if (result?.root?.nodeName !== '#document')
        await report(mismatch, {
          method,
          stage: 'reply',
          root: !!result?.root,
          document: false,
          category: 'unexpected-root',
        });
      return result;
    } catch (error) {
      const code = error?.cdp?.code;
      await report(mismatch, {
        method,
        stage: 'error',
        root: false,
        document: false,
        ...(Number.isInteger(code) ? { code } : {}),
        category: 'protocol-error',
      });
      throw error;
    }
  };
}

export const traceFragmentRow = ({ id, target, variant }) =>
  id === 'C8.protected-error-page.fragment' && target === 'seven' && variant === 'prompt';

const identityFields = new Set([
  'params',
  'result',
  'context',
  'auxData',
  'frameTree',
  'frame',
  'targetInfo',
  'request',
  'response',
  'header',
  'id',
  'sessionId',
  'targetId',
  'frameId',
  'parentId',
  'loaderId',
  'requestId',
  'executionContextId',
  'url',
  'urlFragment',
  'unreachableUrl',
  'securityOrigin',
  'origin',
  'sourceURL',
  'type',
]);

function fragmentValue(value) {
  if (!value || typeof value !== 'object') return diagnosticValue(value);
  return Object.fromEntries(
    Object.entries(value).map(([key, item]) =>
      identityFields.has(key)
        ? [key, fragmentValue(item)]
        : [diagnosticValue(key).sha256, diagnosticValue(JSON.stringify(item))]
    )
  );
}

export function reportDiagnostics(records, rows) {
  const failed = rows.some((row) => traceFragmentRow(row) && row.guarded === 'fail');
  return records
    .filter((record) => failed || !traceFragmentRow(record))
    .map(({ references, ...record }) => record);
}

export async function guardDiagnostics(wsUrl, metadata) {
  const record = { ...metadata, calls: [], events: [], wire: [], bridge: [], snapshots: [] };
  let order = 0;
  const stamp = () => ({ at: Date.now(), order: ++order });
  const summarize = traceFragmentRow(metadata) ? fragmentValue : diagnosticValue;
  const methods = new Map();
  const proxy = await cdpProxy(wsUrl, {
    observe: (direction, message) => {
      if (direction === 'client' && message.id !== undefined)
        methods.set(message.id, message.method);
      record.wire.push({
        ...stamp(),
        direction,
        ...(direction === 'browser' && message.id !== undefined
          ? { responseTo: methods.get(message.id) }
          : {}),
        message: {
          ...summarize(message),
          ...(message.method ? { method: message.method } : {}),
        },
      });
    },
  });
  return {
    record,
    url: proxy.url,
    onMessage: (message) => {
      if (message.event)
        record.events.push({
          ...stamp(),
          event: { ...summarize(message.event), method: message.event.method },
        });
      if (message.diagnostic) record.bridge.push({ ...summarize(message.diagnostic), ...stamp() });
    },
    wrap: (client, role = 'client') => {
      const calls = role === 'observer' ? (record.observerCalls ??= []) : record.calls;
      const send = client.send;
      client.send = async (method, params = {}, sessionId) => {
        if (
          role === 'observer' &&
          method !== 'Page.getFrameTree' &&
          method !== 'Target.getTargetInfo'
        )
          return send(method, params, sessionId);
        const call = {
          id: calls.length + 1,
          ...stamp(),
          method,
          params: summarize(params),
          sessionId: summarize(sessionId),
        };
        calls.push(call);
        try {
          const result = await send(method, params, sessionId);
          call.result = summarize(result);
          return result;
        } catch (error) {
          call.error = summarize(error.cdp ?? { message: error.message });
          throw error;
        } finally {
          call.finished = Date.now();
          call.finishedOrder = ++order;
        }
      };
    },
    snapshot: (details) => record.snapshots.push({ ...summarize(details), ...stamp() }),
    close: proxy.close,
  };
}
