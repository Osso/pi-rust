# AgentSession tool approval

The frozen `coding-agent/src/core/agent-session-tool-approval.ts` module routes tool calls through gates, delegated extension authority, approval reviewers, and policy. See [approval flow notes](../wiki/systems/agent-session-tool-approval.md) for how it works and [module traceability](../porting/traceability/agent-session-tool-approval.md) for parity proof.

## What it must do

- [x] Clear the thinking-phase deadline before `before_tool_call` awaits approval, so a pending human decision does not abort the run.
- [x] Run tool gates before delegated authority. A blocking gate must prevent authority handlers from running; gate input rewrites must reach later review and execution.
- [x] A live extension API stores its first delegated path. Re-registering the same path leaves it unchanged; a different path records a conflict. Registrations made by event handlers after factory return remain visible.
- [x] With one valid registration, resolve the target against the runner cwd, require a loaded extension with `tool_call` handlers, and run only those handlers in registration order.
- [x] Preserve handler input rewrites. A blocking result stops later handlers; otherwise, delegated review allows the tool without running ordinary approval policy.
- [x] Missing, empty, conflicting, unloaded, handler-less, or throwing authorities fail closed, including under auto-approve. No registration keeps existing policy behavior.
- [x] Preserve approval-review behavior for permission-prompt tools, registered reviewers, human choices, read-only LLM auto-approval, Supervisor requests, and escalation.
- [x] If a call requires review and no hook, LLM, or human reviewer authorizes it, deny it with a reason visible to the model. An unset approval configuration uses auto-approve, not human review. The Supervisor does not review its own calls. Tests: `main_process::print_ask_me_denies_write_without_a_human_reviewer`, `main_process::print_unset_approval_settings_allow_write`, `agent_session::llm_reviewer_skips_self_review_for_supervisor_session` (user-approved 2026-12-09, QA r57 DK-01).
- [x] The human approval dialog offers exactly `Allow once` and `Deny`; any other answer, including a dismissed dialog, denies the call. There is no persistent "Allow always" rule; sandbox profiles are the persistent restriction (user decision 2026-12-06).
- [x] Dismiss a pending human approval dialog when the run aborts, so `abort` settles the turn without running the tool.
- [x] Omit absent optional Supervisor payload fields; preserve an empty `currentUserRequest` value and the frozen approval timeout.

## How it works

- [Approval flow notes](../wiki/systems/agent-session-tool-approval.md)
- [Module traceability](../porting/traceability/agent-session-tool-approval.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session/tool_approval.rs` — approval sequencing, reviewer construction, request payloads, and thinking-timeout deadline.
- `crates/pi-coding-agent-tools/src/core/extensions/types.rs` — live authority registration state and `ExtensionApi` method.
- `crates/pi-coding-agent-tools/src/core/extensions/loader.rs` — registration initialization and shared path options.
- `crates/pi-coding-agent-tools/src/core/extensions/runner/emission.rs` — target lookup and handler dispatch.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session.rs::pending_human_approval_does_not_count_against_thinking_phase_timeout`
- `crates/pi-coding-agent/tests/rpc_mode_wire_b.rs::rpc_abort_cancels_a_pending_tool_approval`
- `crates/pi-coding-agent/tests/agent_session.rs::human_approval_offers_allow_once_or_deny_and_runs_the_tool_once`
- `crates/pi-coding-agent/tests/agent_session.rs::human_approval_ui_errors_abort_the_tool_call`
- `crates/pi-coding-agent/tests/agent_session.rs::human_denial_blocks_tool_execution`
- `crates/pi-coding-agent/tests/agent_session.rs::tool_approval_authority_routes_only_target_handlers_and_preserves_input_rewrites`
- `crates/pi-coding-agent/tests/agent_session.rs::tool_approval_authority_fails_closed_under_auto_approve`
- `crates/pi-coding-agent/tests/agent_session.rs::tool_approval_authority_denies_auto_approve_and_stops_later_handlers`
- `crates/pi-coding-agent/tests/agent_session.rs::blocking_tool_gate_prevents_delegated_authority_dispatch`
- `crates/pi-coding-agent/tests/agent_session.rs::no_approval_authority_preserves_never_and_auto_approve_policies`
- `crates/pi-coding-agent/tests/agent_session.rs::llm_approval_uses_frozen_supervisor_timeout_and_original_user_request`
- `crates/pi-coding-agent/tests/agent_session.rs::llm_reviewer_skips_self_review_for_supervisor_session`
- `crates/pi-coding-agent/tests/agent_session.rs::llm_approval_preserves_empty_current_user_request_in_supervisor_payload`
- `crates/pi-coding-agent/tests/suite_core_4.rs::permissions_prompt` — 23 policy and prompt tests.
- `crates/pi-coding-agent/tests/suite_core_1.rs::approval_reviewer` — 4 Supervisor review tests.
- `crates/pi-coding-agent/tests/extensions.rs::gates_and_reviewers_patch_tool_input`.
- `crates/pi-coding-agent/tests/standalone_worker_sdk.rs::standalone_llm_approval_blocks_write_without_contacting_supervisor_or_mutating_policy`.

## Out of scope

Loading TypeScript extensions remains the existing approved deviation. The Extensions lane owns session-archive `/delete`; the CLI lane owns the stale Supervisor oracle import.
