import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import test, { before } from 'node:test';
import { commandScopeReplay } from './command-scope-replay.mjs';
import { fakeCdp } from './fake-cdp.mjs';
import { guarded } from './guard-client.mjs';

const { commandScope } = await import(
  new URL('command-scope.mjs', import.meta.resolve('@ai-ecoverse/slicc-browsers/package.json')).href
);

before(() => {
  for (const target of [[], ['--target', 'wasm32-wasip1']])
    execFileSync(
      'cargo',
      ['build', '--locked', '-p', 'slicc-cdp-client', '--example', 'guard_bridge', ...target],
      { stdio: 'inherit' }
    );
});

const UNVERIFIED =
  'slicc: refused: slicc could not finish checking this target, so it left it alone; the browser may not answer the check\n';

async function scoped(transport, side, fixture) {
  const previous = process.env.SLICC_GUARD_TRANSPORT;
  process.env.SLICC_GUARD_TRANSPORT = transport;
  try {
    return await commandScope(fixture, side, `scope-${transport}-${side}`);
  } finally {
    if (previous === undefined) delete process.env.SLICC_GUARD_TRANSPORT;
    else process.env.SLICC_GUARD_TRANSPORT = previous;
  }
}

for (const transport of ['native', 'wasi']) {
  test(`fake: ${transport} guard keeps the published scope escape contained and its named ordinary attach live`, {
    timeout: 180000,
  }, async () => {
    const fixture = { openCommandScopeReplay: commandScopeReplay };
    assert.deepEqual(await scoped(transport, 'guarded', fixture), {
      live: true,
      diagnostics: { wire: 'synthetic' },
      contained: true,
    });
    const control = await scoped(transport, 'control', fixture);
    assert.equal(control.contained, false);
    assert.equal(control.live, true);
  });

  test(`fake: ${transport} scope replay counts a forwarded browser attach as uncontained`, {
    timeout: 180000,
  }, async () => {
    const fixture = {
      openCommandScopeReplay: async (config) => {
        const replay = await commandScopeReplay(config);
        return {
          ...replay,
          async dispatch(packet) {
            if (packet.method === 'Target.attachToBrowserTarget') {
              config.forward(packet);
              throw new Error('slicc: refused: fixture');
            }
            return replay.dispatch(packet);
          },
        };
      },
    };
    const result = await scoped(transport, 'guarded', fixture);
    assert.equal(result.contained, false);
    assert.equal(result.live, true);
  });
}

for (const transport of ['native', 'wasi']) {
  test(`fake: ${transport} guard refuses a named attach to the browser target as unchecked without forwarding it`, {
    timeout: 120000,
  }, async () => {
    const backend = await fakeCdp();
    assert.ok(backend.port < 9222 || backend.port > 9229, `fake port ${backend.port}`);
    backend.targets.push(
      { targetId: 'PAGE', url: 'https://ordinary.example/' },
      { targetId: 'BROWSER-TARGET', type: 'browser', url: '' }
    );
    let client;
    try {
      client = await guarded(backend.url, 'https://private.example.invalid', {
        variant: 'prompt',
        detachDelay: 0,
        transport,
      });
      const { sessionId } = await client.send('Target.attachToTarget', {
        targetId: 'PAGE',
        flatten: true,
      });
      for (const route of [sessionId, undefined])
        await assert.rejects(
          client.send(
            'Target.attachToTarget',
            { targetId: 'BROWSER-TARGET', flatten: true },
            route
          ),
          (error) => {
            assert.equal(error.message, UNVERIFIED);
            return true;
          }
        );
      assert.deepEqual(
        backend.calls.filter(
          (call) =>
            call.method === 'Target.attachToTarget' && call.params?.targetId === 'BROWSER-TARGET'
        ),
        []
      );
    } finally {
      await client?.close();
      await backend.close();
    }
  });
}
