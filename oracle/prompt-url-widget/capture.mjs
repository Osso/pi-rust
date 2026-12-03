// Run with the source checkout's tsx loader. Only temporary draft files are real.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const source = process.argv[2];
assert.equal(createHash('sha256').update(await readFile(source)).digest('hex'),
  '788941bfbd6e0d319c70a79e9beed1ca39521656ac43e2cf6efa31c5f23e02f1');
const { default: install } = await import(pathToFileURL(source));
const cases = JSON.parse(await readFile(new URL('cases.json', import.meta.url)));
const colors = { accent: '1;2;3', muted: '4;5;6', dim: '7;8;9' };
const theme = { fg: (color, text) => `\x1b[38;2;${colors[color]}m${text}\x1b[39m` };

async function capture(test, cwd) {
  const hooks = new Map();
  const trace = { widgets: [], names: [], commands: [] };
  let currentName = test.name;
  const release = Promise.withResolvers();
  const refreshed = Promise.withResolvers();
  const pi = {
    on: (key, handler) => hooks.set(key, handler),
    getSessionName: () => currentName,
    setSessionName: name => { currentName = name; trace.names.push(name); },
    exec: async (cmd, args) => {
      trace.commands.push([cmd, ...args]);
      await release.promise;
      return { code: test.code ?? 0, stdout: test.stdout ?? JSON.stringify(test.reply ?? {}) };
    },
  };
  const ui = { setWidget(key, factory) {
    assert.equal(key, 'prompt-url');
    if (!factory) { trace.widgets.push(null); return; }
    const component = factory({}, theme);
    assert.equal(component.handleInput, undefined);
    trace.widgets.push(component.render(24));
    if (trace.widgets.length === 2) refreshed.resolve();
  } };
  install(pi);
  assert.deepEqual([...hooks.keys()].sort(), ['before_agent_start', 'session_start']);
  const ctx = { cwd, hasUI: test.hasUI ?? true, ui, sessionManager: { getEntries: () => test.entries } };
  if (test.draft) await writeFile(join(cwd, 'draft.md'), test.draft);
  if (test.entries) await hooks.get('session_start')({}, ctx);
  else await hooks.get('before_agent_start')({ prompt: test.prompt }, ctx);
  if (test.afterPrompt) await hooks.get('before_agent_start')({ prompt: test.afterPrompt }, ctx);
  if (test.renameWhilePending) currentName = test.renameWhilePending;
  release.resolve();
  if (trace.widgets[0]) await refreshed.promise;
  trace.finalName = currentName ?? null;
  return trace;
}

const results = {};
for (const test of cases) {
  const cwd = await mkdtemp(join(process.cwd(), '.prompt-url-fixture-'));
  process.env.HOME = cwd;
  try { results[test.id] = await capture(test, cwd); }
  finally { await rm(cwd, { recursive: true, force: true }); }
}
console.log(JSON.stringify(results, null, 2));
