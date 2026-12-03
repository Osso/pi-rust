// Replay the same event payloads and wall clock as the native runner test.
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

const { default: install } = await import(pathToFileURL(process.argv[2]));
const fixture = new URL('../crates/pi-coding-agent-extensions/src/native_user_extensions/tps/sequence.json', import.meta.url);
const { events, steps } = JSON.parse(readFileSync(fixture, 'utf8'));
function load() {
  const handlers = new Map();
  install({ on(name, handler) { handlers.set(name, handler); } });
  return handlers;
}

const notices = [];
let now = 0;
let handlers = load();
const ctx = { hasUI: true, ui: { notify(text, level) { notices.push([now, level, text]); } } };
Date.now = () => now;
for (const [at, key] of steps) {
  now = at;
  if (key === 'reload') handlers = load();
  else if (key === 'headless' || key === 'ui') ctx.hasUI = key === 'ui';
  else {
    const event = events[key];
    await handlers.get(event.type)?.(event, ctx);
  }
}
console.log(JSON.stringify(notices, null, 2));
