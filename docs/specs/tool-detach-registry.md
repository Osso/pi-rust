# Tool detach registry

## What it must do

- [x] `detachRunning` snapshots newest-first, stops at first true, and propagates a callback failure immediately. `detachAll` snapshots insertion order, attempts every result until a callback failure, then propagates it.
- [x] Preserve the 600000 default delay.
- [x] Handles bound to a model tool call (bash, pyrun_eval) report its id. `running_tool_call_ids` lists them in registration order; `detach_tool_call(id)` detaches only the handle with that id and reports `NotActive` (no such handle, including after completion unregistered it), `Declined` (the handle returned false) or `Detached`. RPC `detach_agent_tool` uses this; see [rpc-mode](rpc-mode.md).

## How it works

Use the existing `CallbackError` and process-uncaught authority only at a proven uncaught boundary. Do not introduce a carrier, panic propagation between callers, replacement runtime or fallback path. [Trace](../porting/traceability/tool-detach-registry.md).

## Implementation inventory

- `crates/pi-coding-agent-data/src/core/tool_detach_registry.rs`: callback/registry contract and timers.
- `crates/pi-coding-agent-core/src/core/{agent_session,agent_session_runtime}.rs`: direct forwarding.
- `crates/pi-coding-agent-tools/src/core/tools/bash.rs`, bundled Pyrun detached evaluation and interactive background shortcut: required callback consumers only.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/tool_detach_registry.rs` — detach order, registered handles and independent auto-detach timers.

## Known gaps (current cycle)

Node Overflow/Negative/NaN timer warnings are covered by the existing runtime-oddity gap (explicit supervisor disposition 2026-10-24). The requested shared delay authority retains its documented OS scheduling precision limitation. Native subscriptions are owned RAII values; built-in consumers retain them until the frozen unsubscribe boundary. Invalid JavaScript runtime input types are excluded by the existing typed-core policy.

- [ ] Detach callbacks and synchronous registry detach methods return `Result<_, CallbackError>`, retaining original Error branding/properties and arbitrary rejection values — no automated test since the TS oracle removal.
- [ ] AgentSession forwards those failures; restart forwards before either branch. Bash retains its existing abort/activation result. Pyrun lifecycle registration failure escapes outside its activation-write catch — no automated test since the TS oracle removal.
- [ ] Match Set identity for repeated registration of the same handle and remove it once — no automated test since the TS oracle removal.
- [ ] Keep registry state alive while its returned subscription remains alive — no automated test since the TS oracle removal.
- [ ] Accept binary64 delay values through `normalize_timeout_delay` — no automated test since the TS oracle removal.
- [ ] Timer callback failure retains the original throw and causes process exit 1 — no automated test since the TS oracle removal.
- [ ] Active default timers do not prevent process exit — no automated test since the TS oracle removal.
- [ ] Callback mutation during iteration must preserve the snapshot and callback failures must stop iteration — no automated test since the TS oracle removal.

## Out of scope

Unrelated AgentSession/runtime/Pyrun behavior, producer error representations, new dependencies, shared validation changes and live state.
