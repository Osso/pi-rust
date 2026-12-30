# Programmatic session tool calls

The frozen `coding-agent/src/core/agent-session-tool-call.ts` implements the `pi.tools.call` path for a session tool. See [flow notes](../wiki/systems/agent-session-tool-call.md) for how it works and [module traceability](../porting/traceability/agent-session-tool-call.md) for the parity proof.

## What it must do

- [x] Reject standalone-disabled tools, inactive tools, and recursive `pyrun_eval` calls before argument preparation. A `pyrun_eval` call with `host` set to another host is not recursive and runs there (2026-12-30), so a script can send data of its sandbox to an allowed host. External RPC `call_tool` uses the `rpc-tool:` call ID prefix and may call an active Pyrun tool. Return the matching error for each rejection.
- [x] Run tool argument preparation before schema validation. Pass before-hook input rewrites to execution.
- [x] (2026-12-12) Capture the latest user request for approval before running gates, without copying the rest of the conversation. A later assistant reply must not replace that request.
- [x] Return a tool error result when a before hook blocks execution. Do not execute the tool or run the after hook for a blocked call.
- [x] If a before-tool-call hook aborts the request signal, return an `Operation aborted` error result without executing the tool or running its after hook.
- [x] Convert tool execution failures into error results and still run the after hook with the error state.
- [x] Run the after hook for successful calls and apply its returned content, details, and error state.

## How it works

- [Programmatic tool-call flow notes](../wiki/systems/agent-session-tool-call.md)
- [Module traceability](../porting/traceability/agent-session-tool-call.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session/active_tool_call.rs` — checks call eligibility, prepares the synthetic call, runs hooks, executes the tool, and merges the after-hook result.
- `crates/pi-coding-agent/tests/agent_session_tool_call.rs` — tests the programmatic call boundary and hook lifecycle.
- `crates/pi-coding-agent/tests/agent_session.rs` — includes the focused tests and supplies the session fixture.

## Tests asserting this spec

- `agent_session/part_7.rs::programmatic_tool_call_approval_uses_latest_user_request_not_trailing_assistant` — the supervisor receives the second user request and denial prevents execution.
- `agent_session_tool_call.rs::programmatic_call_bounds_peak_memory_with_unrelated_history` — less than 8 MiB of Linux peak RSS growth for a call with an earlier 8 Mi UTF-16 unit assistant reply. The extension rewrites the input and result.
- `agent_session_tool_call.rs::standalone_programmatic_call_rejects_disabled_tools_first`
- `agent_session_tool_call.rs::programmatic_tool_call_checks_active_state_before_argument_validation`
- `agent_session_tool_call.rs::programmatic_call_prepares_arguments_and_returns_block_error_results`
- `agent_session_tool_call.rs::programmatic_call_does_not_execute_after_the_before_hook_aborts_its_signal`
- `agent_session_tool_call.rs::programmatic_call_converts_execution_errors_and_runs_after_hook`

## Known gaps (current cycle)

None. The traceability note lists branches with source-audit proof but no dedicated tests; the whole-module audit found no other behavior discrepancy.

## Out of scope

Session-wide approval policy and delegated approval authority are covered by [tool approval](agent-session-tool-approval.md). The session lifecycle and runtime events are covered by their own module rows.
