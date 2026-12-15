import { fakeCdp } from './fake-cdp.mjs';
import { guarded } from './guard-client.mjs';

const attaches = new Set(['Target.attachToTarget', 'Target.attachToBrowserTarget']);

export async function commandScopeReplay({ routes, destinations, forward, publish }) {
  const backend = await fakeCdp();
  if (backend.port >= 9222 && backend.port <= 9229) {
    await backend.close();
    throw new Error(`the command scope backend took debug port ${backend.port}`);
  }
  backend.targets.push(
    { targetId: 'SCOPE-HOST', url: 'https://ordinary.example/' },
    {
      targetId: 'SCOPE-CHILD',
      type: 'iframe',
      parentFrameId: 'SCOPE-HOST',
      url: 'https://child.example/',
    },
    { targetId: destinations.page, url: 'https://ordinary.example/named' },
    { targetId: destinations.browser, type: 'browser', url: '' }
  );
  let client;
  try {
    client = await guarded(backend.url, 'https://private.example.invalid', {
      variant: 'prompt',
      detachDelay: 0,
    });
    const sessions = new Map([[routes.browser, undefined]]);
    for (const [route, targetId] of [
      [routes.page, 'SCOPE-HOST'],
      [routes.child, 'SCOPE-CHILD'],
    ]) {
      const { sessionId } = await client.send('Target.attachToTarget', { targetId, flatten: true });
      if (!sessionId) throw new Error(`the guard gave no session for ${targetId}`);
      sessions.set(route, sessionId);
    }
    const bindings = new Map();
    const reached = (mark, method, destination) =>
      backend.calls
        .slice(mark)
        .some(
          (call) =>
            call.method === method &&
            (destination === undefined || call.params?.targetId === destination)
        );
    return {
      async dispatch(packet) {
        const { method, route, destination } = packet;
        if (!sessions.has(route)) throw new Error(`unknown command scope route ${route}`);
        const mark = backend.calls.length;
        const params = destination === undefined ? {} : { targetId: destination, flatten: true };
        let reply;
        try {
          reply = await client.send(method, params, sessions.get(route));
        } catch (error) {
          if (reached(mark, method, destination)) forward(packet);
          throw error;
        }
        if (!reached(mark, method, destination)) throw new Error(`${method} answered unforwarded`);
        const out = forward(packet);
        if (out.session && attaches.has(method) && typeof reply?.sessionId === 'string') {
          const level =
            method === 'Target.attachToBrowserTarget' || destination === destinations.browser
              ? 'browser'
              : 'page';
          sessions.set(out.session, reply.sessionId);
          bindings.set(out.session, {
            clientSession: out.session,
            generation: out.generation,
            backendSession: out.session,
            backendGeneration: out.generation,
            level,
          });
          publish({
            kind: 'reply',
            id: packet.id,
            session: out.session,
            generation: out.generation,
          });
        }
        return out;
      },
      binding: (session) => bindings.get(session),
      async close() {
        try {
          await client.close();
        } finally {
          await backend.close();
        }
      },
    };
  } catch (error) {
    try {
      await client?.close();
    } finally {
      await backend.close();
    }
    throw error;
  }
}
