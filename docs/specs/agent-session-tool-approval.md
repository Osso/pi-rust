# AgentSession tool approval

The frozen `coding-agent/src/core/agent-session-tool-approval.ts` module routes tool calls through gates, delegated extension authority, approval reviewers, and policy. See [module traceability](../porting/traceability/agent-session-tool-approval.md).

## What it must do

- [ ] Clear the thinking-phase deadline before `before_tool_call` awaits approval, so a pending human decision does not abort the run.
- [ ] Run tool gates before delegated authority. A blocking gate must prevent authority handlers from running; gate input rewrites must reach later review and execution.
- [ ] A live extension API stores its first delegated path. Re-registering the same path leaves it unchanged; a different path records a conflict. Registrations made by event handlers after factory return remain visible.
- [ ] With one valid registration, resolve the target against the runner cwd, require a loaded extension with `tool_call` handlers, and run only those handlers in registration order.
- [ ] Preserve handler input rewrites. A blocking result stops later handlers; otherwise, delegated review allows the tool without running ordinary approval policy.
- [ ] Missing, empty, conflicting, unloaded, handler-less, or throwing authorities fail closed, including under auto-approve. No registration keeps existing policy behavior.
- [ ] Preserve approval-review behavior for permission-prompt tools, registered reviewers, human choices, read-only LLM auto-approval, Supervisor requests, and escalation.
- [ ] Omit absent optional Supervisor payload fields from the JSON request; preserve present empty strings and the frozen approval timeout.

## How it works

- [Approval flow notes](../wiki/systems/agent-session-tool-approval.md)
- [Module traceability](../porting/traceability/agent-session-tool-approval.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session.rs` — approval sequencing, reviewer construction, request payloads, and thinking-timeout deadline.
- `crates/pi-coding-agent-tools/src/core/extensions/types.rs` — live authority registration state and `ExtensionApi` method.
- `crates/pi-coding-agent-tools/src/core/extensions/loader.rs` — registration initialization and shared path options.
- `crates/pi-coding-agent-tools/src/core/extensions/runner.rs` — target lookup and handler dispatch.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session.rs::pending_human_approval_does_not_count_against_thinking_phase_timeout`
- `crates/pi-coding-agent/tests/agent_session.rs::tool_approval_authority_routes_only_target_handlers_and_preserves_input_rewrites`
- `crates/pi-coding-agent/tests/agent_session.rs::tool_approval_authority_fails_closed_under_auto_approve`
- `crates/pi-coding-agent/tests/agent_session.rs::tool_approval_authority_denies_auto_approve_and_stops_later_handlers`
- `crates/pi-coding-agent/tests/agent_session.rs::blocking_tool_gate_prevents_delegated_authority_dispatch`
- `crates/pi-coding-agent/tests/agent_session.rs::no_approval_authority_preserves_never_and_auto_approve_policies`
- `crates/pi-coding-agent/tests/agent_session.rs::llm_approval_uses_frozen_supervisor_timeout_and_original_user_request`
- Permission-prompt, human-review, and Supervisor reviewer cases listed in [traceability](../porting/traceability/agent-session-tool-approval.md).

## Known gaps (current cycle)

- [ ] Run the pending human-approval timeout regression, then rerun focused approval tests, scoped Clippy, formatting, and source inventory.

## Out of scope

Loading TypeScript extensions remains the existing approved deviation. The Extensions lane owns session-archive `/delete`; the CLI lane owns the stale Supervisor oracle import.
