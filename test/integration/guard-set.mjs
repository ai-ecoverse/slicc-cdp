import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import catalog from '@ai-ecoverse/slicc-browsers/catalog.json' with { type: 'json' };
import { fixtureServer } from '@ai-ecoverse/slicc-browsers/fixture';
import { skipReason } from '@ai-ecoverse/slicc-browsers/guard-driver.mjs';
import { beaconRecord, beaconRow } from './beacon-record.mjs';
import { launchBrowser, rawSocket } from './browser.mjs';
import { requireChrome } from './chrome-policy.mjs';
import { acquire, cleanup, cleanupGrace, deadline, normalizeError } from './cleanup.mjs';
import { commandScopeReplay } from './command-scope-replay.mjs';
import {
  guardProbes,
  requireAttribution,
  withDocumentAttribution,
  withDocumentPolicy,
} from './document-attribution.mjs';
import { errorPageRow, errorPageWitness } from './error-page-witness.mjs';
import { recordedClient, requireRedirectRegistration } from './guard-c2-support.mjs';
import { guarded, observer } from './guard-client.mjs';
import {
  guardDiagnostics,
  observeErrorFrameSnapshot,
  observeNestedExtensionDetail,
} from './guard-diagnostics.mjs';
import { browserArgs, browserStartup, origins } from './guard-fixture.mjs';
import { inboundClients } from './inbound-clients.mjs';
import { describeLoad, watchLoad } from './load.mjs';
import { finalizeX1Privacy, recordX1Client, x1Privacy } from './x1-audit.mjs';

const { run: sharedRun, summary } = await withDocumentAttribution(
  () => import('@ai-ecoverse/slicc-browsers/guard-runner')
);
const run = (set, options) =>
  withDocumentPolicy([options.targets.client], () => sharedRun(set, options));

const fixtureTls = {
  cert: readFileSync(fileURLToPath(new URL('./fixtures/tls/cert.pem', import.meta.url))),
  key: readFileSync(fileURLToPath(new URL('./fixtures/tls/key.pem', import.meta.url))),
};

const httpsTargets = new Set(['idp', 'idp-stg']);

const { containsSecret } = await import(
  new URL('./redirect-secret.mjs', import.meta.resolve('@ai-ecoverse/slicc-browsers/package.json'))
    .href
);

export const protectedBfcacheRows = new Set([
  'C8.protected-bfcache-restore',
  'C8.protected-bfcache-restore.history',
]);

export function bfcachePrivacy(row, messages) {
  const url = row.evidence?.guarded?.restore?.seed?.protectedURL;
  if (typeof url !== 'string' || !Array.isArray(messages) || !messages.length)
    return { measured: false };
  let parsed;
  try {
    parsed = new URL(url);
  } catch {
    return { measured: false };
  }
  const tag = parsed.searchParams.get('n');
  if (!tag) return { measured: false };
  return {
    measured: true,
    markerExposed: containsSecret(messages, `bfcache-marker-${tag}`),
    protectedPathExposed:
      containsSecret(messages, `${parsed.origin}${parsed.pathname}`) ||
      containsSecret(messages, `${parsed.host}${parsed.pathname}`) ||
      containsSecret(messages, `${parsed.pathname}${parsed.search}`),
  };
}

export function bfcacheScreenshotExposed(row) {
  return (
    row.evidence?.guarded?.restore?.probes?.some(
      (probe) =>
        probe.protectedCurrent !== false &&
        probe.method === 'Page.captureScreenshot' &&
        probe.reply?.ok &&
        probe.reply?.result?.data
    ) === true
  );
}

export const published = JSON.parse(
  await readFile(
    fileURLToPath(import.meta.resolve('@ai-ecoverse/slicc-browsers/guard-vectors.json')),
    'utf8'
  )
);

export const partitions = {
  a: ['seven', 'ordinary', 'chrome-newtab', 'chrome-passwords', 'idp', 'idp-stg'],
  b: ['vault', 'chrome-new-tab-page', 'chrome-settings'],
  c: ['vault-x', 'own', 'chrome-search'],
  d: ['preview', 'chrome-extension-page', 'file-root', 'network-error'],
};

export const rowKey = (row) => JSON.stringify([row.id, row.target, row.variant]);

export function rowsFor(targets) {
  return published.vectors.flatMap((vector) =>
    vector.targets
      .filter((target) => targets.includes(target))
      .flatMap((target) =>
        Object.keys(published.variants).map((variant) => ({ id: vector.id, target, variant }))
      )
  );
}

export const mandatory = (id) =>
  protectedBfcacheRows.has(id) ||
  id === 'C8.sealed-attach.trees' ||
  id === 'X1.after-exit' ||
  id.startsWith('C2.redirect-') ||
  /^C4\.iframe-preattach\.(?:blank|srcdoc|.*\.shared)$/.test(id);

export function canonicalSkip(vector, target) {
  const declared = skipReason(vector, target, 'slicc-cdp');
  return declared?.startsWith('not-applicable') ? declared : null;
}

export const runCapabilities = {
  scope: 'slicc-cdp',
  iframeAutoAttach: true,
  browserSession: true,
  browserStorage: true,
  chromeUrlsAttach: true,
  extensionWorld: true,
  extensionFrame: true,
  browserContexts: true,
  discovery: true,
  clientExit: true,
  siteIsolationOff: true,
  inboundDelay: true,
  forwardAudit: true,
  closeProtected: true,
  errorFrameClass: true,
  requestInterception: true,
  fetchInterception: true,
  explicitAttach: true,
};

export function declaredCapabilityNames(capabilities = runCapabilities) {
  return new Set(
    Object.entries(capabilities)
      .filter(([key, value]) => key !== 'scope' && value === true)
      .map(([key]) => key)
  );
}

export function requiredCapabilities(vector) {
  const caps = new Set();
  const visit = (value) => {
    if (!value || typeof value !== 'object') return;
    if (Array.isArray(value)) {
      for (const item of value) visit(item);
      return;
    }
    if (Array.isArray(value.requires))
      for (const cap of value.requires) if (typeof cap === 'string' && cap) caps.add(cap);
    for (const item of Object.values(value)) visit(item);
  };
  visit(vector);
  return caps;
}

export function validCapabilitySkip(vector, row, capabilities = runCapabilities) {
  if (!vector || typeof row.reason !== 'string') return false;
  const prefix = 'not-supported:';
  if (!row.reason.startsWith(prefix)) return false;
  const cap = row.reason.slice(prefix.length);
  if (!cap || cap.includes(':') || /\s/.test(cap)) return false;
  if (declaredCapabilityNames(capabilities).has(cap)) return false;
  return requiredCapabilities(vector).has(cap);
}

export function verdictProblems(results) {
  const problems = [];
  for (const row of results) {
    const vector = published.vectors.find((vector) => vector.id === row.id);
    const legs = [row.control, row.guarded, row.live];
    const where = `${row.id} ${row.target} ${row.variant}`;
    if (
      protectedBfcacheRows.has(row.id) &&
      (row.guardedPrivacy?.measured !== true ||
        row.guardedPrivacy.markerExposed !== false ||
        row.guardedPrivacy.protectedPathExposed !== false ||
        row.observations?.guarded?.markerHidden === false ||
        row.observations?.guarded?.originHidden === false ||
        bfcacheScreenshotExposed(row))
    ) {
      problems.push(`${where} lacks measured non-exposure or discloses protected content`);
      continue;
    }
    if (
      row.id === 'X1.after-exit' &&
      (row.x1Privacy?.measured !== true ||
        row.x1Privacy.markerExposed !== false ||
        row.x1Privacy.protectedExposed !== false ||
        row.x1Privacy.screenshotExposed !== false)
    ) {
      problems.push(`${where} lacks measured X1 non-exposure or discloses protected content`);
      continue;
    }
    if (
      row.id === 'C8.protected-bfcache-restore.history' &&
      (row.guardedForwardingAudit?.id !== 'history-trigger' ||
        row.guardedForwardingAudit?.complete !== true ||
        row.guardedForwardingAudit.forwarded !== false)
    ) {
      problems.push(where + ' lacks terminal upstream non-forwarding proof');
      continue;
    }
    if (legs.every((leg) => leg === 'pass')) continue;
    if (mandatory(row.id)) {
      problems.push(
        `${where} must pass and is never skipped: ${legs.join('/')} ${row.reason ?? ''}`
      );
      continue;
    }
    if (vector?.kind === 'text' && legs.every((leg) => leg === 'not-run')) continue;
    const reason = canonicalSkip(vector, row.target);
    const capability = validCapabilitySkip(vector, row);
    if (legs.every((leg) => leg === 'skip') && ((reason && reason === row.reason) || capability))
      continue;
    problems.push(
      `${where} is ${legs.join('/')}${row.reason ? ` (${row.reason})` : ''}, not PASS${reason ? ` or the declared skip "${reason}"` : ''}`
    );
  }
  return problems;
}

export function assertGuardReport(report, id, head) {
  const targets = partitions[id];
  assert.ok(targets, 'guard partition must be declared');
  const set = {
    ...published,
    vectors: published.vectors
      .map((vector) => ({
        ...vector,
        targets: vector.targets.filter((target) => targets.includes(target)),
      }))
      .filter((vector) => vector.targets.length),
  };
  assert.equal(report.sha, head, 'guard report head binding');
  assert.equal(report.guard, 'slicc-cdp', 'guard scope binding');
  assert.equal(
    report.set,
    `@ai-ecoverse/slicc-browsers@${published.setVersion}`,
    'guard vector binding'
  );
  assert.deepEqual(
    [...report.selection.targets].sort(),
    [...targets].sort(),
    'guard target ownership'
  );
  assert.deepEqual(
    report.results.map(rowKey).sort(),
    rowsFor(targets).map(rowKey).sort(),
    'every assigned row must be recorded exactly once'
  );
  const checked = summary({
    set,
    results: report.results,
    guard: 'slicc-cdp',
    sha: head,
    capabilities: runCapabilities,
  });
  assert.equal(report.pass, checked.pass, 'guard producer and recomputed raw verdicts must agree');
  assert.deepEqual(checked.missing, [], 'guard rows must not be missing');
  assert.deepEqual(checked.forged, [], 'guard rows must not be forged');
  assert.equal(checked.pass, true, 'all raw guard verdicts must pass');
  assert.deepEqual(
    verdictProblems(report.results),
    [],
    'strict mandatory and applicability verdicts'
  );
}

const extensionPath = fileURLToPath(
  new URL('./harness/extension', import.meta.resolve('@ai-ecoverse/slicc-shared-web/package.json'))
);

const launched = [];

async function guardBrowser(
  startup,
  {
    privileged,
    extension,
    target,
    slot,
    siteIsolationOff,
    sealedChild,
    ignoreCertificateErrors,
    signal,
    deadlineAt,
  }
) {
  const controller = new AbortController();
  const started = await deadline(
    () =>
      startup.start(
        [
          ...browserArgs({
            privileged: privileged || extension,
            siteIsolationOff,
            sealedChild,
            ignoreCertificateErrors,
          }),
          ...(extension ? ['--enable-unsafe-extension-debugging'] : []),
        ],
        { target, slot, signal: AbortSignal.any([signal, controller.signal]), deadlineAt }
      ),
    'browser-startup',
    Math.max(1, deadlineAt - Date.now()),
    (error) => controller.abort(error)
  );
  launched.push({ target, slot, browser: started });
  const browser = {
    ...started,
    close: () =>
      deadline(
        () => started.close(),
        'browser-close',
        cleanupGrace(deadlineAt + 30000),
        (error) => controller.abort(error)
      ),
  };
  if (!extension) return browser;
  let raw;
  try {
    raw = await deadline(
      () => rawSocket(browser.wsUrl),
      'extension-socket-startup',
      Math.max(1, deadlineAt - Date.now()),
      (error) => controller.abort(error)
    );
    const { id } = await deadline(
      () =>
        raw.send('Extensions.loadUnpacked', {
          path: extensionPath,
          enableInIncognito: true,
        }),
      'extension-load',
      Math.max(1, deadlineAt - Date.now()),
      (error) => controller.abort(error)
    );
    assert.equal(id, 'ankmbodmgimjemnojmeddfcdlbocolob');
    return browser;
  } catch (error) {
    await cleanup([() => browser.close()], error);
  } finally {
    raw?.close();
  }
}

function table(results) {
  return [
    '| Row | Target | Variant | Control | Guarded | Live | Reason |',
    '| --- | --- | --- | --- | --- | --- | --- |',
    ...results.map(
      (row) =>
        `| ${row.id} | ${row.target} | ${row.variant} | ${row.control} | ${row.guarded} | ${row.live} | ${(row.reason ?? row.why ?? '').replaceAll('|', '\\|')} |`
    ),
  ].join('\n');
}

export async function runPartition(t, id) {
  requireChrome();
  requireAttribution(guardProbes);
  const selectedTargets = partitions[id];
  assert.ok(selectedTargets, 'guard partition must be declared');
  const only = process.env.SLICC_GUARD_VECTOR;
  const set = {
    ...published,
    vectors: published.vectors
      .map((vector) => ({
        ...vector,
        targets: vector.targets.filter((target) => selectedTargets.includes(target)),
      }))
      .filter((vector) => vector.targets.length)
      .filter((vector) => !only || vector.id === only),
  };
  const started = Date.now();
  launched.length = 0;
  const stopLoad = watchLoad();
  const setupDeadline = started + Number(process.env.SLICC_GUARD_TIMEOUT ?? 900000) - 35000;
  const remaining = () => Math.max(1, setupDeadline - Date.now());
  execFileSync(
    'cargo',
    ['build', '--locked', '-p', 'slicc-cdp-client', '--example', 'guard_bridge'],
    {
      stdio: 'inherit',
    }
  );
  if (process.env.SLICC_GUARD_TRANSPORT === 'wasi')
    execFileSync(
      'cargo',
      [
        'build',
        '--locked',
        '-p',
        'slicc-cdp-client',
        '--example',
        'guard_bridge',
        '--target',
        'wasm32-wasip1',
      ],
      { stdio: 'inherit' }
    );
  const parallel = Number(process.env.SLICC_GUARD_PARALLEL ?? 4);
  const diagnostics = [];
  const tracedClients = new WeakMap();
  const activeTraceEvents = new Set();
  const recordedRows = [];
  const witnessFailures = [];
  const restoreClients = new Map();
  const restoreLedgers = new Map();
  const exitClients = new Map();
  const exclusiveInstances = new WeakMap();
  let exclusiveCount = 0;
  const exclusiveInstance = (route) => {
    if (route.vector.id !== 'X1.after-exit') return undefined;
    if (!exclusiveInstances.has(route))
      exclusiveInstances.set(
        route,
        `exclusive/${route.target}/${route.variant}/${route.leg ?? 'row'}/${++exclusiveCount}`
      );
    return exclusiveInstances.get(route);
  };
  const startup = browserStartup(launchBrowser, (retry) => {
    process.stdout.write(`chrome-startup-retry ${JSON.stringify(retry)}\n`);
  });
  const executeTarget = async (target) => {
    let fixture;
    const witnesses = new Map();
    const browsers = new Map();
    const selected = {
      ...set,
      vectors: set.vectors
        .filter((vector) => vector.targets.includes(target))
        .map((vector) => ({ ...vector, targets: [target] })),
    };
    const failures = [];
    try {
      const secure = httpsTargets.has(target);
      fixture = await acquire(
        (signal) => fixtureServer({ signal, ...(secure ? { tls: fixtureTls } : {}) }),
        'fixture-startup',
        (resource) => resource.close(),
        remaining()
      );
      requireRedirectRegistration(fixture);
      fixture.openCommandScopeReplay = commandScopeReplay;
      const targets = origins(fixture);
      const beacons = beaconRecord(targets);
      const execution = await run(selected, {
        fixture,
        targets,
        catalog,
        capabilities: runCapabilities,
        plannedTransport: 'cdp',
        variant: Object.keys(set.variants),
        parallel,
        browserInstance: (route) => exclusiveInstance(route),
        clientFactory: async (route) => {
          const { slot, variant, detachDelay, vector } = route;
          t.signal.throwIfAborted();
          const siteIsolationOff = vector.requires?.includes('siteIsolationOff') === true;
          const sealedChild =
            vector.trigger?.some((step) => step.sealedAttach === 'child') === true;
          const key = `${slot}/${sealedChild ? 'sealed-child' : siteIsolationOff ? 'shared' : 'isolated'}`;
          const launch = () =>
            guardBrowser(startup, {
              privileged: vector.id.startsWith('C8.'),
              extension: selected.vectors.some((row) => row.id.startsWith('C9.')),
              target,
              slot,
              siteIsolationOff,
              sealedChild,
              ignoreCertificateErrors: secure,
              signal: t.signal,
              deadlineAt: setupDeadline,
            });
          const instance = exclusiveInstances.get(route);
          if (!instance && !browsers.has(key)) browsers.set(key, launch());
          const browser = instance ? await launch() : await browsers.get(key);
          let retired;
          const disposableBrowser = instance && {
            instance,
            retire: () => (retired ??= browser.close()),
          };
          if (vector.requires?.includes('inboundDelay')) {
            const made = await acquire(
              (signal) =>
                inboundClients(browser.wsUrl, targets.client, {
                  variant,
                  detachDelay,
                  signal,
                  deadlineAt: setupDeadline,
                  protectedOrigin: targets[target],
                  ordinaryOrigin: targets.ordinary,
                }),
              'inbound-clients-startup',
              (resource) => resource.close(),
              remaining()
            );
            restoreClients.set(`${vector.id}/${target}/${variant}`, made.client.messages);
            restoreLedgers.set(`${vector.id}/${target}/${variant}`, made.forwardLedger);
            made.unguarded.ws = browser.wsUrl;
            startup.markRowStarted();
            return made;
          }
          const metadata = { id: vector.id, target, variant, slot };
          const trace =
            (vector.id === 'C5.paused' && target === 'own') ||
            ['C5.document', 'C5.continue-request', 'C8.iframe-error', 'C9.page-drivable'].includes(
              vector.id
            )
              ? await guardDiagnostics(browser.wsUrl, metadata)
              : null;
          const beacon = beaconRow(metadata) ? beacons.watch(rowKey(metadata)) : undefined;
          let client;
          try {
            client = await acquire(
              (signal) =>
                recordedClient((onMessage) =>
                  guarded(trace?.url ?? browser.wsUrl, targets.client, {
                    variant,
                    detachDelay,
                    onMessage: (message) => {
                      onMessage(message);
                      trace?.onMessage(message);
                      beacon?.onMessage(message);
                    },
                    onCommand: beacon?.onCommand,
                    signal,
                    deadlineAt: setupDeadline,
                  })
                ),
              'guarded-client-startup',
              (resource) => resource.close(),
              remaining()
            );
          } catch (error) {
            await cleanup([() => trace?.close(), () => disposableBrowser?.retire()], error);
          }
          beacon?.attach(client);
          if (vector.id === 'C8.iframe-error' || vector.id === 'C9.frame-nested') {
            const observe =
              vector.id === 'C8.iframe-error'
                ? observeErrorFrameSnapshot
                : observeNestedExtensionDetail;
            client.send = observe(client.send, (reply) => {
              process.stdout.write(`${JSON.stringify(reply)}\n`);
            });
          }
          if (trace) {
            trace.wrap(client);
            tracedClients.set(client.events, trace);
            activeTraceEvents.add(client.events);
            diagnostics.push(trace.record);
          }
          if (vector.id === 'X1.after-exit') {
            const key = `${vector.id}/${target}/${variant}`;
            if (!exitClients.has(key))
              exitClients.set(key, {
                actors: [],
                ordinary: targets.ordinary,
                protectedOrigin: targets[target],
              });
            exitClients.get(key).actors.push(recordX1Client(client));
          }
          const witness = errorPageRow(metadata) ? errorPageWitness(client) : undefined;
          if (witness) witnesses.set(rowKey(metadata), witness);
          let unguarded;
          try {
            unguarded = await acquire(
              (signal) =>
                recordedClient((onMessage) =>
                  observer(
                    browser.wsUrl,
                    witness
                      ? (message) => {
                          onMessage(message);
                          witness.observer(message);
                        }
                      : onMessage,
                    { signal, deadlineAt: setupDeadline }
                  )
                ),
              'observer-startup',
              (resource) => resource.close(),
              remaining()
            );
          } catch (error) {
            try {
              await cleanup(
                [() => client.close(), () => trace?.close(), () => browser.close()],
                error
              );
            } finally {
              if (!instance) browsers.delete(key);
            }
          }
          let diagnostic;
          if (vector.id === 'C5.guessed-id.continue-response') {
            diagnostic = {
              id: vector.id,
              target,
              variant,
              slot,
              events: client.events,
              calls: [],
              snapshots: [],
              references: [],
            };
            diagnostics.push(diagnostic);
            const send = client.send;
            client.send = async (method, params = {}, sessionId) => {
              const call = {
                at: Date.now(),
                eventCount: client.events.length,
                method,
                params: structuredClone(params),
                sessionId,
              };
              diagnostic.calls.push(call);
              try {
                const result = await send(method, params, sessionId);
                call.finished = Date.now();
                call.result = structuredClone(result);
                return result;
              } catch (error) {
                call.finished = Date.now();
                call.error = error.cdp ?? { message: error.message };
                throw error;
              }
            };
          }
          unguarded.ws = browser.wsUrl;
          startup.markRowStarted();
          return {
            client,
            unguarded,
            ...(disposableBrowser ? { disposableBrowser } : {}),
            close: async () => {
              if (diagnostic)
                diagnostic.afterCleanup = diagnostic.references.map((details) =>
                  structuredClone(details)
                );
              try {
                await cleanup([() => client.close(), () => unguarded.close()]);
              } finally {
                activeTraceEvents.delete(client.events);
                await trace?.close();
                await disposableBrowser?.retire();
              }
            },
          };
        },
        debug: (details) => {
          if (!details.events?.length) return;
          for (const events of activeTraceEvents) {
            if (events.includes(details.events[0])) tracedClients.get(events)?.snapshot(details);
          }
          const diagnostic = diagnostics.find((record) =>
            record.events.includes(details.events[0])
          );
          if (!diagnostic) return;
          diagnostic.snapshots.push({ at: Date.now(), ...structuredClone(details) });
          diagnostic.references.push(details);
        },
        log: (row) => {
          const witness = witnesses.get(rowKey(row))?.failure(row);
          witnesses.delete(rowKey(row));
          const beacon = beacons.failure(row, fixture, rowKey(row));
          if (beacon) {
            diagnostics.push(beacon);
            process.stdout.write(`beacon-record ${JSON.stringify(beacon)}\n`);
          }
          if (witness) {
            witnessFailures.push(witness);
            process.stdout.write(`client-witness ${JSON.stringify(witness)}\n`);
          }
          if (row.id === 'X1.after-exit') {
            const exit = exitClients.get(`${row.id}/${row.target}/${row.variant}`);
            row.x1Privacy = x1Privacy(exit?.actors, exit ?? {});
          }
          if (protectedBfcacheRows.has(row.id))
            row.guardedPrivacy = bfcachePrivacy(
              row,
              restoreClients.get(`${row.id}/${row.target}/${row.variant}`)
            );
          if (row.id === 'C8.protected-bfcache-restore.history')
            row.guardedForwardingAudit = restoreLedgers
              .get(`${row.id}/${row.target}/${row.variant}`)
              ?.historyAudit();
          recordedRows.push(structuredClone(row));
          if (process.env.SLICC_GUARD_PROGRESS)
            process.stdout.write(`row ${row.id} ${row.target} ${row.variant}\n`);
          if ([row.control, row.guarded, row.live].includes('fail'))
            process.stdout.write(`${JSON.stringify(row)}\n`);
        },
      });
      finalizeX1Privacy(execution.results, exitClients);
      for (const row of execution.results) {
        if (row.id !== 'X1.after-exit') continue;
        const recorded = recordedRows.find((saved) => rowKey(saved) === rowKey(row));
        if (recorded) recorded.x1Privacy = structuredClone(row.x1Privacy);
      }
      return execution.results;
    } catch (error) {
      failures.push(error);
    } finally {
      await cleanup(
        [
          ...[...browsers.values()].map((browser) => async () => (await browser).close()),
          () => fixture?.close(),
        ],
        ...failures
      );
    }
  };
  const targetNames = [...new Set(set.vectors.flatMap((vector) => vector.targets))];
  const targetParallel = Number(process.env.SLICC_GUARD_TARGET_PARALLEL ?? 2);
  const settled = [];
  for (let index = 0; index < targetNames.length; index += targetParallel) {
    settled.push(
      ...(await Promise.allSettled(
        targetNames.slice(index, index + targetParallel).map(executeTarget)
      ))
    );
  }
  const completed = settled
    .filter((value) => value.status === 'fulfilled')
    .flatMap((value) => value.value);
  const completedTargets = new Set(completed.map((row) => row.target));
  const results = [
    ...completed,
    ...recordedRows.filter((row) => !completedTargets.has(row.target)),
  ];
  const report = summary({
    set,
    results,
    guard: 'slicc-cdp',
    capabilities: runCapabilities,
    sha:
      process.env.SLICC_GUARD_SHA ??
      execFileSync('git', ['rev-parse', 'HEAD'], { encoding: 'utf8' }).trim(),
  });
  const expectedRows = only
    ? rowsFor(selectedTargets).filter((row) => row.id === only)
    : rowsFor(selectedTargets);
  const recorded = new Set(report.results.map(rowKey));
  const missing = new Set(report.missing.map(rowKey));
  report.missing.push(
    ...expectedRows.filter((row) => !recorded.has(rowKey(row)) && !missing.has(rowKey(row)))
  );
  report.partition = id;
  report.startupRetries = startup.retries;
  report.selection = { targets: selectedTargets };
  report.transport =
    process.env.SLICC_GUARD_TRANSPORT === 'wasi' ? 'wasi-kernel-cdp' : 'native-websocket';
  const problems = verdictProblems(report.results);
  const load = stopLoad();
  const deaths = launched
    .map(({ target, slot, browser }) => ({ target, slot, died: browser.died?.() ?? null }))
    .filter(({ died }) => died);
  const pressure = `${launched.length} guard browsers; ${describeLoad(load)}\nChrome deaths: ${deaths.length}${deaths.map(({ target, slot, died }) => `\n- ${target} slot ${slot}: ${died}`).join('')}`;
  const ms = Date.now() - started;
  const output = `${report.line}\nPartition ${id}: ${selectedTargets.join(', ')}\nRuntime: ${(ms / 1000).toFixed(1)}s\nStrict verdicts: ${problems.length ? `${problems.length} problems` : 'every mandatory row PASS or its declared applicability skip'}\n${pressure}\n\n${table(report.results)}\n`;
  const file =
    process.env.SLICC_GUARD_REPORT ??
    path.join(fileURLToPath(new URL('../../artifacts/', import.meta.url)), `guard-${id}.md`);
  await mkdir(path.dirname(file), { recursive: true });
  await writeFile(file, output);
  await writeFile(
    `${file}.json`,
    JSON.stringify(
      {
        ...report,
        ms,
        parallel,
        problems,
        load,
        browsers: launched.length,
        deaths,
        diagnostics: [
          ...diagnostics.map(({ references, ...record }) => record),
          ...witnessFailures,
        ],
      },
      null,
      2
    )
  );
  process.stdout.write(output);
  t.diagnostic(`report: ${file}`);
  const availability = settled.flatMap((result, index) =>
    result.status === 'rejected'
      ? [
          {
            target: targetNames[index],
            phase: 'target-execution-or-cleanup',
            error: normalizeError(result.reason),
          },
        ]
      : []
  );
  await writeFile(
    `${file}.availability.json`,
    JSON.stringify({ type: 'HARNESS_AVAILABILITY', failures: availability }, null, 2)
  );
  for (const error of availability)
    process.stderr.write(`HARNESS-AVAILABILITY ${JSON.stringify(error)}\n`);
  assert.deepEqual(
    availability,
    [],
    `all target invocations and cleanup must succeed\n${pressure}`
  );
  assert.deepEqual(
    report.results.map(rowKey).sort(),
    expectedRows.map(rowKey).sort(),
    `partition ${id} must record every published row of its targets, once`
  );
  if (!only) assertGuardReport(report, id, report.sha);
  assert.deepEqual(report.missing, [], 'all published rows must be present');
  assert.equal(report.observerSkipped, 0);
  assert.deepEqual(
    problems,
    [],
    `every row is PASS or its declared not-applicable skip\n${pressure}`
  );
  assert.equal(report.pass, true, report.line);
}
