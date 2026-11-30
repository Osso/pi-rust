# `agent-session-tool-approval.ts` traceability

Source: `packages/coding-agent/src/core/agent-session-tool-approval.ts` (377 lines). Frozen approval cases: `packages/coding-agent/test/suite/agent-session-permission-approval.test.ts`, `packages/coding-agent/test/suite/agent-session-approval-deadline.test.ts`, and `packages/coding-agent/test/suite/tool-approval-authority.test.ts`. [Contract](../../specs/agent-session-tool-approval.md).

Rust: `crates/pi-coding-agent-core/src/core/agent_session.rs`; authority registration and dispatch are in `crates/pi-coding-agent-tools/src/core/extensions/{types,loader,runner}.rs`.

| Source symbol / branch | Rust item | Proof |
| --- | --- | --- |
| `_installAgentToolHooks` clears the thinking-phase deadline before review | `AgentSession::before_tool_call`; `clear_thinking_phase_deadline` | `pending_human_approval_does_not_count_against_thinking_phase_timeout` passes 1/1 after the deadline reset. |
| `reviewToolApproval`: standalone restriction, gate, authority, then policy | `AgentSession::before_tool_call` | `blocking_tool_gate_prevents_delegated_authority_dispatch` 1/1; `no_approval_authority_preserves_never_and_auto_approve_policies` 1/1 |
| `delegateToolApprovalsTo`: active runtime, first/same/conflicting registration, late registration | `ExtensionApi::delegate_tool_approvals_to`; live `ExtensionState` | `tool_approval_authority_routes_only_target_handlers_and_preserves_input_rewrites`; authority filter passes 3/3, including the fail-closed matrix |
| `emitToolApprovalAuthority`: one loaded target, target-only handler order, input rewrite, allow/block | `ExtensionRunner::emit_tool_approval_authority` | Authority filter passes 3/3 for target routing, rewrite, denial, and stop behavior |
| Invalid, empty, multiple, missing, handler-less, and throwing authorities | runner lookup; `HandlerError` propagation through `AgentSession::before_tool_call` | `tool_approval_authority_fails_closed_under_auto_approve`; authority filter passes 3/3 |
| `reviewToolGates` and gate failure/stop ordering | `ExtensionRunner::emit_tool_gates`; `AgentSession::before_tool_call` | `blocking_tool_gate_prevents_delegated_authority_dispatch` 1/1; gate rewrites pass in the authority filter (3/3); `gates_and_reviewers_patch_tool_input` 1/1 |
| `reviewAutoApprovedToolCall` | `review_auto_approved_tool_call` | `suite_core_1::approval_reviewer` passes 4/4; LLM reviewer filter passes 3/3; standalone approval test passes 1/1 |
| Hook reviewer: approval reviewers, permission prompt, and ordinary `tool_call` handlers | `create_tool_approval_hook_reviewer`; `review_registered_approval_reviewers` | Permission-prompt filter passes 5/5; core permission-prompt filter passes 23/23; `gates_and_reviewers_patch_tool_input` passes 1/1 |
| Human review: preset/UI selection, allow-once, allow-always, deny, UI errors, and pending-approval timeout | `create_tool_approval_human_reviewer`; `spawn_allow_always_agent`; AgentSession timeout lifecycle | `human_allow_always_spawns_the_permission_config_agent`, `human_denial_blocks_tool_execution`, `human_approval_ui_errors_abort_the_tool_call`, `pending_human_approval_does_not_count_against_thinking_phase_timeout`, and retry test; filter passes 5/5; core permission-prompt filter passes 23/23 |
| LLM review: read-only auto-approval, standalone denial, self-review skip, Supervisor payload/timeout, human escalation | `create_tool_approval_llm_reviewer`; `is_read_only_auto_approved` | `llm_reviewer_skips_self_review_for_supervisor_session` and `llm_approval_preserves_empty_current_user_request_in_supervisor_payload`; LLM reviewer filter passes 5/5; standalone denial passes 1/1; `suite_core_1::approval_reviewer` passes 4/4; `llm_approval_uses_frozen_supervisor_timeout_and_original_user_request` checks timeout, original request, and omitted absent-goal field |
| `findLastUserText` and permission-prompt protocol/schema detection | `find_last_user_text`; `is_permission_prompt_protocol_tool` | `llm_approval_uses_frozen_supervisor_timeout_and_original_user_request` asserts nonempty text; `llm_approval_preserves_empty_current_user_request_in_supervisor_payload` asserts the present empty value; permission-prompt filter passes 5/5 |

## Current checkpoint

Whole-module audit is closed. The deadline regression passes 1/1; authority tests pass 3/3; gate and no-authority tests pass 1/1 each; human, permission-prompt, LLM, Supervisor-reviewer, extension-reviewer, core permission-policy, and standalone groups pass 5/5, 5/5, 5/5, 4/4, 1/1, 23/23, and 1/1. The self-review skip has a RED/GREEN regression. Scoped Clippy passes for the core library and `agent_session` target; the tools library passed after master merge. Commit `84be247e8` is included in `1fa455606`; commits `fe63ac4ba` and `6312d7a2f` add the approval boundary tests and self-review fix. Formatting passes. The parent owns final integration verification.

## Gaps

No discrepancies or approved gaps remain in this module slice. Other session-runtime rows remain open.

Bug hunt 2026-11-30: tool approval passes the system desktop notifier (frozen `desktopNotifier: sendDesktopNotification`) to the MCP permission prompt handler; Rust passed none, so no "Pi permission approval needed" notification. The agents-core misnamed `NoopDesktopNotifier` (it sent notifications) became the shared `SystemDesktopNotifier`. Proof: `permission_prompt_sends_a_desktop_notification`.
- Bug-hunt fix (w33): an approval-reviewer `ask` that the human allows ends the review (`?? { block: false }`); Rust returned no result, so the orchestrator asked the human a second time. An empty ask reason adds no `Reason:` line. Test `an_empty_ask_reason_adds_no_reason_line_to_the_approval_title`.
