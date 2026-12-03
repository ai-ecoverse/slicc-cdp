import assert from 'node:assert/strict';
import { once } from 'node:events';
import test from 'node:test';
import { evalFrameWire } from './eval-frame-wire.mjs';
import { fakeCdp } from './fake-cdp.mjs';

test('eval frames wire: failure orders calls, replies and events and shows only fixture paths and id suffixes', async (t) => {
  const sessionId = 'hiddenPrefixSESSION01';
  const targetId = 'hiddenPrefixTARGET01';
  const frame = {
    id: targetId,
    loaderId: 'hiddenPrefixLOADER01',
    url: 'https://secret.example/recovered?token=secret',
  };
  const childFrames = [{ frame: { id: 'hiddenPrefixCHILD001', loaderId: 'hiddenPrefixCHLDLOAD' } }];
  const fake = await fakeCdp({
    intercept(message, send) {
      if (message.method === 'Target.attachToTarget')
        send({ id: message.id, result: { sessionId } });
      else if (message.method === 'Page.getFrameTree') {
        send({ sessionId, method: 'Page.frameNavigated', params: { frame } });
        send({
          sessionId,
          method: 'Runtime.executionContextCreated',
          params: {
            context: {
              id: 23,
              uniqueId: 'hiddenPrefixUNIQUE01',
              auxData: { isDefault: true, frameId: targetId },
            },
          },
        });
        send({ sessionId, id: message.id, result: { frameTree: { frame, childFrames } } });
      } else send({ id: message.id, error: { code: -32000, message: 'secret' } });
      return true;
    },
  });
  t.after(() => fake.close());
  const wire = await evalFrameWire(fake.url);
  t.after(() => wire.close());
  const ws = new WebSocket(wire.url);
  t.after(() => ws.close());
  await once(ws, 'open');
  const reply = (id) =>
    new Promise((resolve) => {
      const listener = ({ data }) => {
        const msg = JSON.parse(data);
        if (msg.id !== id) return;
        ws.removeEventListener('message', listener);
        resolve(msg);
      };
      ws.addEventListener('message', listener);
    });
  const call = (message) => {
    const response = reply(message.id);
    ws.send(JSON.stringify(message));
    return response;
  };
  assert.deepEqual(
    (await call({ id: 1, method: 'Target.attachToTarget', params: { targetId, flatten: true } }))
      .result,
    { sessionId }
  );
  assert.deepEqual((await call({ id: 2, method: 'Page.getFrameTree', sessionId })).result, {
    frameTree: { frame, childFrames },
  });
  assert.equal(
    (
      await call({
        id: 3,
        method: 'Page.navigate',
        sessionId,
        params: { url: 'https://secret.example/private' },
      })
    ).error.message,
    'secret'
  );
  const lines = wire.failure(new Error('timeout')).message.split('\n');
  const times = lines.slice(2).map((line) => Number(line.match(/^\d+ \+(\d+)ms /)[1]));
  assert.deepEqual(
    times,
    times.toSorted((a, b) => a - b)
  );
  assert.deepEqual(
    lines.map((line) => line.replace(/ \+\d+ms /, ' ')),
    [
      'timeout',
      'holder wire (8/8 messages):',
      '1 c1 call 1 Target.attachToTarget t=TARGET01',
      '2 c1 reply 1 Target.attachToTarget child=ESSION01 t=TARGET01',
      '3 c1 call 2 Page.getFrameTree s=ESSION01 t=TARGET01',
      '4 c1 event - Page.frameNavigated s=ESSION01 t=TARGET01 f=TARGET01 l=LOADER01 path=/recovered',
      '5 c1 event - Runtime.executionContextCreated s=ESSION01 t=TARGET01 f=TARGET01 ctx=UNIQUE01 num=23 default=true',
      '6 c1 reply 2 Page.getFrameTree s=ESSION01 t=TARGET01 f=TARGET01 l=LOADER01 path=/recovered children=CHILD001:CHLDLOAD',
      '7 c1 call 3 Page.navigate s=ESSION01 t=TARGET01',
      '8 c1 error 3 Page.navigate s=ESSION01 t=TARGET01 code=-32000',
    ]
  );
});
