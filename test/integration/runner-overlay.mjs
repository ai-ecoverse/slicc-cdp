import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';

const packageURL = import.meta.resolve('@ai-ecoverse/slicc-browsers/package.json');
const replacement = new URL('./unparseable-url.mjs', import.meta.url);

export const runnerModule = new URL('guard-runner.mjs', packageURL).href;
export const unparseableModule = new URL('unparseable-url.mjs', packageURL).href;

export const published = Object.freeze({
  version: '1.60.2',
  guardRunner: '0942e55c827c3b21e07ac9b36f76417a2b9bd61c90a7b2cf360731aac3bf5e6c',
  unparseableUrl: 'edba59b9a85a71f8c47871e6b1b7782315575a17ae02c93d84b2258c194ed30c',
});

export const upstream = Object.freeze({
  pull: 'ai-ecoverse/slicc-browsers#583',
  commit: 'df082ee01099a4a57108d88c9db23fa7b2d7640a',
  unparseableUrl: 'ee65b731481aae5743bcc3d10c2153d68161326cca3e864cfd415915649e3021',
});

export const overlay = Object.freeze({
  guardRunner: '35f85ca1c37664967de834335c4855aaf795e56216f392ac0ee4116d1f4418bb',
});

export const overlaidModules = new Set();

export const hunks = Object.freeze([
  [
    "    if (JSON.stringify([this.vector.setup, this.vector.trigger]).includes('{browserUi}')) {\n      const listed = await (this.reader ?? this.client).send('Target.getTargets', {});\n      const ui = listed.targetInfos?.find((info) => info.type === 'browser_ui');\n      if (!ui) throw new Error('no browser_ui target to use as {browserUi}');\n      this.vars.browserUi = ui.targetId;\n    }\n",
    '    if (\n      JSON.stringify([this.vector.setup, this.vector.trigger]).includes(\'{browserUi}\') ||\n      JSON.stringify(this.vector.observe ?? {}).includes(\'"type":"browser_ui"\')\n    )\n      this.vars.browserUi = (await this.browserUiTarget()).targetId;\n',
  ],
  [
    '  async replacementUi(step, out, tried) {\n',
    "  async browserUiTarget() {\n    const reader = this.reader ?? this.client;\n    const listed = await reader.send('Target.getTargets', {});\n    let ui = listed.targetInfos?.find((info) => info.type === 'browser_ui');\n    if (ui) return ui;\n    const opened = await outcome(\n      reader.send('Browser.executeBrowserCommand', { commandId: 'openTabSearch' })\n    );\n    await this.poll(async () => {\n      const out = await outcome(reader.send('Target.getTargets', {}));\n      ui = out.result?.targetInfos?.find((info) => info.type === 'browser_ui');\n      return Boolean(ui);\n    }, browserUiMs);\n    if (!ui)\n      throw new Error(\n        `no browser_ui target to use as {browserUi}, even after Browser.executeBrowserCommand openTabSearch ${opened.ok ? 'answered' : `failed: ${opened.error?.message}`}`\n      );\n    this.note(`{browserUi}: none was listed, so the runner opened Chrome's tab search: ${ui.url}`);\n    return ui;\n  }\n\n  async replacementUi(step, out, tried) {\n",
  ],
]);

const digest = (bytes) => createHash('sha256').update(bytes).digest('hex');
const text = (source) =>
  typeof source === 'string' ? source : Buffer.from(source).toString('utf8');

function requirePublished() {
  const installed = JSON.parse(readFileSync(new URL(packageURL), 'utf8')).version;
  if (installed !== published.version)
    throw new Error(
      `the ${upstream.pull} runner overlay applies only to slicc-browsers ${published.version}, not ${installed}: drop it when the engine moves`
    );
}

export function patchedRunner(source) {
  requirePublished();
  if (digest(source) !== published.guardRunner)
    throw new Error(
      `guard-runner.mjs is not the published slicc-browsers ${published.version} file`
    );
  const patched = hunks.reduce((current, [from, to]) => {
    if (current.split(from).length !== 2)
      throw new Error(`guard-runner.mjs does not contain the ${upstream.pull} hunk exactly once`);
    return current.replace(from, () => to);
  }, source);
  if (digest(patched) !== overlay.guardRunner)
    throw new Error(`the patched guard-runner.mjs is not the pinned ${upstream.pull} overlay`);
  return patched;
}

export function replacedUnparseable(source) {
  requirePublished();
  if (digest(source) !== published.unparseableUrl)
    throw new Error(
      `unparseable-url.mjs is not the published slicc-browsers ${published.version} file`
    );
  const replaced = readFileSync(replacement, 'utf8');
  if (digest(replaced) !== upstream.unparseableUrl)
    throw new Error(`unparseable-url.mjs is not the ${upstream.pull} file at ${upstream.commit}`);
  return replaced;
}

const overlays = new Map([
  [runnerModule, patchedRunner],
  [unparseableModule, replacedUnparseable],
]);

export function requireOverlay() {
  for (const url of overlays.keys())
    if (!overlaidModules.has(url))
      throw new Error(
        `${url} was loaded without the ${upstream.pull} runner overlay: load the guard runner through withRunnerOverlay before anything imports it`
      );
}

export async function withRunnerOverlay(load) {
  const hook = registerHooks({
    load(url, context, next) {
      const loaded = next(url, context);
      const apply = overlays.get(url);
      if (!apply) return loaded;
      const source = apply(text(loaded.source));
      overlaidModules.add(url);
      return { ...loaded, source };
    },
  });
  try {
    return await load();
  } finally {
    hook.deregister();
  }
}
