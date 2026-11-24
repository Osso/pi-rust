# `agent-session-tool-approval.ts` traceability

Source: `packages/coding-agent/src/core/agent-session-tool-approval.ts` (377 lines). Frozen approval cases: `packages/coding-agent/test/suite/agent-session-permission-approval.test.ts`, `packages/coding-agent/test/suite/agent-session-approval-deadline.test.ts`, and `packages/coding-agent/test/suite/tool-approval-authority.test.ts`. [Contract](../../specs/agent-session-tool-approval.md).

Rust: `crates/pi-coding-agent-core/src/core/agent_session.rs`; authority registration and dispatch are in `crates/pi-coding-agent-tools/src/core/extensions/{types,loader,runner}.rs`.

| Source symbol / branch | Rust item | Proof |
| --- | --- | --- |
| `_installAgentToolHooks` clears the thinking-phase deadline before review | `AgentSession::before_tool_call`; `clear_thinking_phase_deadline` | `pending_human_approval_does_not_count_against_thinking_phase_timeout` (pending; RED showed no tool execution after 60 seconds of waiting) |
| `reviewToolApproval`: standalone restriction, gate, authority, then policy | `AgentSession::before_tool_call` | `blocking_tool_gate_prevents_delegated_authority_dispatch`; delegated allow test (pending) |
| `delegateToolApprovalsTo`: active runtime, first/same/conflicting registration, late registration | `ExtensionApi::delegate_tool_approvals_to`; live `ExtensionState` | `tool_approval_authority_routes_only_target_handlers_and_preserves_input_rewrites` (late registration; pending); fail-closed matrix (pending) |
| `emitToolApprovalAuthority`: one loaded target, target-only handler order, input rewrite, allow/block | `ExtensionRunner::emit_tool_approval_authority` | delegated routing, rewrite, and denial tests (pending) |
| Invalid, empty, multiple, missing, handler-less, and throwing authorities | runner lookup; `HandlerError` propagation through `AgentSession::before_tool_call` | `tool_approval_authority_fails_closed_under_auto_approve` (pending) |
| `reviewToolGates` and gate failure/stop ordering | `ExtensionRunner::emit_tool_gates`; `AgentSession::before_tool_call` | blocking-gate test (pending); gate rewrite is checked by delegated routing test (pending) |
| `reviewAutoApprovedToolCall` | `review_auto_approved_tool_call` | `approval_reviewer.rs`; existing session approval tests |
| Hook reviewer: approval reviewers, permission prompt, and ordinary `tool_call` handlers | `create_tool_approval_hook_reviewer`; `review_registered_approval_reviewers` | `permission_prompt_tool_updates_input_before_execution`, `discovers_single_permission_prompt_protocol_tool`, `ambiguous_permission_prompt_tools_fall_back_to_native_approval`, `denied_permission_prompt_blocks_tool_execution`, `persisted_allow_rule_skips_permission_prompt_tool` |
| Human review: preset/UI selection, allow-once, allow-always, deny, UI errors, and pending-approval timeout | `create_tool_approval_human_reviewer`; `spawn_allow_always_agent`; AgentSession timeout lifecycle | `human_allow_always_spawns_the_permission_config_agent`, `human_approval_ui_errors_abort_the_tool_call`, `pending_human_approval_does_not_count_against_thinking_phase_timeout` (new test pending) |
| LLM review: read-only auto-approval, standalone denial, self-review skip, Supervisor payload/timeout, human escalation | `create_tool_approval_llm_reviewer`; `is_read_only_auto_approved` | `llm_approval_uses_frozen_supervisor_timeout_and_original_user_request` checks the timeout, request text, and omitted absent-goal wire field (pending); `approval_reviewer.rs` |
| `findLastUserText` and permission-prompt protocol/schema detection | `find_last_user_text`; `is_permission_prompt_protocol_tool` | Existing session and permission-prompt tests |

## Current checkpoint

Native authority registration, runner dispatch, and session ordering are implemented. The Supervisor payload omits absent `activeGoal` and `currentUserRequest` fields to match frozen JSON serialization. The frozen deadline test has a native RED; Rust now clears the deadline at tool-call entry. Focused proof for that fix and final checks are pending. Do not treat this row as closed until those commands pass and this table is reconciled with their output.

## Gaps

None approved. Any discrepancy found in the remaining whole-module review must be tested and fixed or recorded as an explicit gap before the coverage row is closed.
