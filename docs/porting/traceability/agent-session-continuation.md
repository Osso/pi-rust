# `agent-session-continuation.ts` traceability

Frozen module: `packages/coding-agent/src/core/agent-session-continuation.ts`.

## Exports and branches

| Frozen behavior | Rust mapping | Proof |
|---|---|---|
| `shouldContinueInterruptedSession` scans trailing `self_restart` messages. It returns true when a trailing notice has `details.interruptedRun === true`; otherwise it ignores those notices and evaluates the remaining messages. | `crates/pi-coding-agent-core/src/core/agent_session.rs::should_continue_interrupted_session` | VERIFIED (2026-11-26): `cargo test -p pi-coding-agent --test suite_session_1 session_continuation::` passes 9/9, including true and false restart markers. |
| A remaining user message continues. An aborted assistant continues. A length-stopped assistant is terminal even if it has tool calls, because those calls did not run. An unfinished tool batch continues unless it contains `resume_session`; a completed successful `end_turn` batch does not. A trailing tool result uses its preceding assistant tool batch. | `find_trailing_assistant_tool_batch`, `is_completed_end_turn_batch`, and `should_continue_interrupted_session` in `agent_session.rs` | Same 9/9 focused continuation tests; the new length-stop test uses a tool call that otherwise requires continuation. |
| `continueRestoredSession` consumes an extension continuation request or checks restored messages, then starts `continue()` asynchronously and writes a failure to stderr. | `rpc_mode.rs::start_opened_session` (renamed from `resume_interrupted_session` in `4ea5b2d77`; it now delivers mail queued while the session was closed after the continuation); interactive resume uses `interactive_mode.rs::continue_interrupted_resumed_session`; both consume the request and call the shared predicate before continuing. | `differential_rpc_mode::rpc_mode_continues_an_interrupted_restored_session` passes 1/1 (`rpc-interrupted-restored-session.log`); native predicate tests above. |

## Continuation caller

VERIFIED (static Rust audit): `AgentSession::continue_run` flushes pending run messages, then checks `agent.message_count() == 0` and returns successfully for empty history. This check reads only the stored length. Nonempty history still proceeds through authentication, last-assistant compaction checking and continuation in the existing order.

## Restart-state producer

`AgentSessionRuntime::restart_unlocked` captures `is_streaming()` before tool detachment and teardown. It passes the value in `ProcessRestartOptions.interrupted_run`; an in-process `self_restart` notice stores `{ "interruptedRun": <bool> }` in `details`. The process restarter receives `true` while a Faux provider response is held, and the in-process notice test checks the persisted details shape. The default process adapter still needs the storage-owned `SelfRestartRequest` → environment → notice carrier before process-restart continuation is complete; see [runtime traceability](agent-session-runtime.md#pinned-interrupted-run-continuation-2026-11-23).

Current proof logs:

- `/tmp/pi-rust-repin2/session-runtime2/restart-continuation-green.log`
- `/tmp/pi-rust-repin2/session-runtime2/restart-notice-details-green-final.log`
- `/tmp/pi-rust-repin2/session-runtime2/process-restart-active-run-green-final.log`

The exact process handoff remains in progress; do not treat the module-level predicate proof as end-to-end exec-restart proof.
