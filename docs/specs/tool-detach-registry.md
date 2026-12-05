# Tool detach registry

## What it must do

- [x] `detachRunning` snapshots newest-first, stops at first true, and propagates a callback failure immediately. `detachAll` snapshots insertion order, attempts every result until a callback failure, then propagates it.
- [x] Preserve the 600000 default delay.
- [x] Handles bound to a model tool call (bash, pyrun_eval) report its id. `running_tool_call_ids` lists them in registration order; `detach_tool_call(id)` detaches only the handle with that id and reports `NotActive` (no such handle, including after completion unregistered it), `Declined` (the handle returned false) or `Detached`. RPC `detach_agent_tool` uses this; see [rpc-mode](rpc-mode.md).
- [x] Detach callbacks and synchronous registry detach methods return `Result<_, CallbackError>`, retaining original Error branding/properties and arbitrary rejection values.
- [x] AgentSession forwards those failures; restart forwards before either branch. Bash retains its existing abort/activation result. Pyrun lifecycle registration failure escapes outside its activation-write catch.
- [x] Match Set identity for repeated registration of the same handle and remove it once.
- [x] Keep registry state alive while its returned subscription remains alive.
- [x] Accept binary64 delay values through `normalize_timeout_delay`.
- [x] Timer callback failure retains the original throw and causes process exit 1.
- [x] Active default timers do not prevent process exit.
- [x] Callback mutation during iteration must preserve the snapshot and callback failures must stop iteration.

## How it works

Use the existing `CallbackError` and process-uncaught authority only at a proven uncaught boundary. Do not introduce a carrier, panic propagation between callers, replacement runtime or fallback path. [Trace](../porting/traceability/tool-detach-registry.md).

## Implementation inventory

- `crates/pi-coding-agent-data/src/core/tool_detach_registry.rs`: callback/registry contract and timers.
- `crates/pi-coding-agent-core/src/core/{agent_session,agent_session_runtime}.rs`: direct forwarding.
- `crates/pi-coding-agent-tools/src/core/tools/bash.rs`, bundled Pyrun detached evaluation and interactive background shortcut: required callback consumers only.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/tool_detach_registry.rs` — detach order, registered handles and independent auto-detach timers.
- `crates/pi-coding-agent/tests/tool_detach_registry.rs::callback_errors_preserve_rejections_and_stop_both_iterations` — retains branded and arbitrary errors and stops both iterations.
- `crates/pi-coding-agent/tests/tool_detach_registry.rs::duplicate_handle_has_one_membership_and_either_subscription_removes_it` — one entry per handle identity.
- `crates/pi-coding-agent/tests/tool_detach_registry.rs::subscription_keeps_registry_alive_after_original_owner_drops` — timer fires while only the subscription is retained.
- `crates/pi-coding-agent/tests/tool_detach_registry.rs::registry_accepts_binary64_timer_delays` — short, negative, nonfinite, and overflowing delays invoke the callback.
- `crates/pi-coding-agent/tests/tool_detach_registry.rs::default_active_timer_does_not_prevent_process_exit` — child exits naturally with an active timer.
- `crates/pi-coding-agent/tests/tool_detach_registry.rs::timer_callback_rejection_exits_with_original_throw` — child exits 1 with the original callback error.
- `crates/pi-coding-agent/tests/tool_detach_registry.rs::callbacks_mutate_membership_without_changing_current_snapshot` — both directions retain removed entries and defer added entries.
- `crates/pi-coding-agent/tests/agent_session_runtime.rs::detach_callback_rejection_reaches_session_and_blocks_either_restart_branch` — direct calls and both restart branches preserve rejection before teardown.
- `crates/pi-coding-agent-tools/src/core/tools/bash.rs::detach_handle_tests::bash_detach_aborts_once_and_reports_runner_activation` — aborts once and returns the activation state.
- `crates/pi-coding-agent/tests/detached_pyrun_evaluation.rs::detach_registration_conflict_escapes_before_activation_write` — real persisted duplicate child rejects before activation and leaves the runner alive.

## Known gaps (current cycle)

Node Overflow/Negative/NaN timer warnings are covered by the existing runtime-oddity gap (explicit supervisor disposition 2026-10-24). The requested shared delay authority retains its documented OS scheduling precision limitation. Native subscriptions are owned RAII values; built-in consumers retain them until the frozen unsubscribe boundary. Invalid JavaScript runtime input types are excluded by the existing typed-core policy.

## Out of scope

Unrelated AgentSession/runtime/Pyrun behavior, producer error representations, new dependencies, shared validation changes and live state.
