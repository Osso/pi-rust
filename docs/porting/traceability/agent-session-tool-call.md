# `agent-session-tool-call.ts` traceability

Frozen: `258073c32`, `packages/coding-agent/src/core/agent-session-tool-call.ts` (133 lines). Rust: `crates/pi-coding-agent-core/src/core/agent_session.rs`. [Contract](../../specs/agent-session-tool-call.md).

| Frozen branch | Rust item | Proof |
| --- | --- | --- |
| `callActiveTool`: reject standalone-disabled, inactive, recursive `pyrun_eval`, then unregistered tools | `resolve_active_tool_for_programmatic_call` uses the same order | `standalone_programmatic_call_rejects_disabled_tools_first` proves the standalone error wins for an inactive and unregistered `ask_supervisor`; `programmatic_tool_call_checks_active_state_before_argument_validation` proves recursive-call and inactive errors. The unregistered-only branch is source-audited, not directly exercised. |
| Use the supplied call ID or generate `pyrun:<tool>:<time>`; build a synthetic tool call | `AgentSession::call_active_tool`; `create_synthetic_tool_call` | Tests pass supplied IDs through to the after hook. The generated-ID format has no dedicated test. |
| Run `prepareArguments`, then validate the prepared tool arguments | `create_synthetic_tool_call`; `prepare_active_tool_call` | `programmatic_call_prepares_arguments_and_returns_block_error_results` proves preparation occurs before the gate and that its rewritten arguments reach execution. The validation test proves missing required arguments fail. A preparation-error case has no dedicated test. |
| Create the synthetic assistant message and call context | `synthetic_tool_call_assistant_message`; `prepare_active_tool_call` | Hook paths execute with this context. Exact assistant-message defaults and context fields have no direct assertions; the source and Rust construction were audited. |
| Run the before hook; on a block, return an error result with its reason and skip execution and the after hook. If the hook aborts the request signal, return `Operation aborted` and skip execution and the after hook. | `execute_active_tool_call`; existing `before_tool_call` flow | VERIFIED (2026-11-26): `tool_call::programmatic_call_does_not_execute_after_the_before_hook_aborts_its_signal` proves the error result, no tool execution, and no after hook; the preparation/block test proves block behavior. |
| Execute with validated arguments and signal; turn an execution failure into an error result | `execute_active_tool_call`; `create_tool_call_error_result` | `programmatic_call_converts_execution_errors_and_runs_after_hook` asserts the thrown `ToolError` becomes an error result and reaches the after hook. A tool result already marked as an error has no separate test. |
| Run the after hook with the final arguments and error state; apply optional result fields | `apply_after_tool_call_result` | Success and failure tests assert final input, error state, content, and details. The termination override and omitted-field preservation have no dedicated tests. |

## Current Rust behavior

Before the approval gates run, the programmatic call context captures only the latest user message. It does not copy unrelated conversation history. Approval decisions, argument preparation, validation and rewrites, and result handling are unchanged.

In the `agent_session` test target, `tool_call::programmatic_call_bounds_peak_memory_with_unrelated_history` measures peak RSS growth in an isolated process. It requires growth below 8 MiB with an existing assistant message containing 8 Mi UTF-16 code units.

## Audit result

The whole-module common-pin audit found no remaining discrepancy. The fixes add the missing after-hook call and convert tool execution failures into error results before running that hook. The hook receives the final arguments after gate rewrites. Re-pin e731 adds a post-hook signal check so a tool_call handler that aborts the turn prevents nested tool execution.

**VERIFIED:** `standalone_programmatic_call_rejects_disabled_tools_first` calls `ask_supervisor`, which is neither registered nor active in its fixture, and still receives the standalone-disabled error. This proves that the disabled-tool guard precedes active-tool and registry lookup.

The cases identified as lacking a dedicated test above are test-depth limits, not confirmed behavior differences. The branch order and result-field assignments match the frozen source by direct audit; the non-persistence row closes under the project whole-module-audit proof rule.

## Re-pin 293fea626 (`0cc3331b7`)

`RPC_TOOL_CALL_ID_PREFIX` identifies an external RPC `call_tool`; only that prefix permits a programmatic `pyrun_eval` call. Ordinary `pi.tools.call` retains the recursion guard. `rpc_programmatic_call_can_invoke_active_pyrun_without_relaxing_nested_calls` checks that the RPC call reaches the existing prepare/execute/result hooks with its supplied ID; the prior recursive-call rejection remains tested. The direct RPC success and inactive failure response lines are compared to the frozen harness. After integration, all six programmatic tool-call tests and both `call_tool` and information-command RPC differentials pass.

## Focused proof

VERIFIED (2026-11-26): `cargo test -p pi-coding-agent --test agent_session tool_call::programmatic_ -- --nocapture` passes 4/4, including the abort regression. `cargo clippy -p pi-coding-agent-core -p pi-coding-agent --all-targets -- -D warnings` passes. Formatting, source inventory, and `git diff --check` pass. No dependencies were added. Parent owns the final integration gate.
