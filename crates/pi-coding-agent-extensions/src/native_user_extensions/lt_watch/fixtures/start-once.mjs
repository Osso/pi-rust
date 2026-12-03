// Run one real TypeScript session against the Rust test's loopback server and private HOME.
import install from './lt-watch.ts';
const [, , sessionId, origin] = process.argv;
const handlers = new Map();
const messages = [];
const fetch = globalThis.fetch;
globalThis.fetch = (url, init) => {
  if (new URL(url).origin !== origin || new URL(url).hostname !== '127.0.0.1') {
    throw new Error('The fixture only accepts its loopback tracker');
  }
  return fetch(url, init);
};
install({
  on: (name, handler) => handlers.set(name, handler),
  sendMessage: (...args) => messages.push(args),
});
await handlers.get('session_start')({}, { sessionManager: { getSessionId: () => sessionId }, hasUI: false });
await handlers.get('session_shutdown')({});
console.log(JSON.stringify(messages));
