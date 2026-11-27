# coding-agent debug-repl traceability

Pinned source: `packages/coding-agent/src/core/debug-repl.ts` at `532f7d12cd19235081bd4d6e425bde185652d86f`.

Status: **gap** — user decision 2026-10-18.

The module evaluates arbitrary JavaScript against a `node:vm` context (`createContext`, `runInContext`, `new Script` for the incompleteness check, `util.inspect` for rendering) and exposes `pi.agent`, `pi.runtime`, `pi.services`, `pi.session`, `pi.store`. The Rust port has no JavaScript engine, and the exposed values are live JavaScript objects (agent, session, store) that cannot cross a typed Rust boundary.

Pinned deltas:

- `8f108f353` uses `StringDecoder("utf8")` for socket input. **VERIFIED (pinned source test):** `decodes a UTF-8 character split across socket reads` sends the two bytes of `é` in separate writes and checks code point 233.
- `3cb132a6a` parses with `new Script(expression)` before evaluation and only wraps matching top-level-await syntax errors. **VERIFIED (pinned source tests):** a runtime-thrown await-like `SyntaxError` increments its counter once, and `await Promise.resolve(4);` returns 4.
- **VERIFIED (Node v26.13.0):** the focused pinned `debug-repl.test.ts` file passes 5/5; log: `/tmp/pi-rust-repin3/core-session/debug-repl-source-tests.log`.

No Rust implementation or test for this module's JavaScript execution and socket REPL exists. The socket transport, handshake validation, audit trail, and prompt state machine are also not ported because they support in-process JavaScript evaluation. The Rust port has no approved JavaScript engine dependency; the gap remains under the 2026-10-18 user decision.

Consequences:

- `/debug` REPL attachment remains unavailable in the Rust port.
- The coverage row records `gap`; the separate debug-extension controller remains implemented and tested.
- No other module depends on this file.
