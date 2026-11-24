# Tool approval authority

Rust-native extension ports can delegate approval review to the `tool_call` handlers of one loaded extension. The frozen contract is `coding-agent/src/core/agent-session-tool-approval.ts`; see [module traceability](../porting/traceability/agent-session-tool-approval.md).

## What it must do

- [ ] A live extension API stores its first delegated path. Re-registering the same path leaves it unchanged; a different path records a conflict.
- [ ] A registration made by an extension handler after its factory returns is visible to the runner.
- [ ] Tool gates run before delegated review. A blocking gate prevents authority handlers from running.
- [ ] With one valid registration, resolve the target against the runner cwd, require a loaded extension with `tool_call` handlers, and run only those handlers in registration order.
- [ ] Preserve handler input rewrites. A blocking result stops later handlers; otherwise, the delegated review allows the tool without running the ordinary approval policy.
- [ ] Missing, empty, conflicting, unloaded, handler-less, or throwing authorities fail closed, including under auto-approve.
- [ ] With no registration, keep the existing approval-policy behavior.

## How it works

- [Authority dispatch notes](../wiki/systems/tool-approval-authority.md)
- [Module traceability](../porting/traceability/agent-session-tool-approval.md)

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/extensions/types.rs` — live registration state and `ExtensionApi` method.
- `crates/pi-coding-agent-tools/src/core/extensions/loader.rs` — registration initialization and shared path options.
- `crates/pi-coding-agent-tools/src/core/extensions/runner.rs` — target lookup and handler dispatch.
- `crates/pi-coding-agent-core/src/core/agent_session.rs` — gate, authority, and policy ordering.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session.rs::tool_approval_authority_routes_only_target_handlers_and_preserves_input_rewrites`
- `crates/pi-coding-agent/tests/agent_session.rs::tool_approval_authority_fails_closed_under_auto_approve`
- `crates/pi-coding-agent/tests/agent_session.rs::tool_approval_authority_denies_auto_approve_and_stops_later_handlers`
- `crates/pi-coding-agent/tests/agent_session.rs::blocking_tool_gate_prevents_delegated_authority_dispatch`
- `crates/pi-coding-agent/tests/agent_session.rs::no_approval_authority_preserves_never_and_auto_approve_policies`

## Known gaps (current cycle)

- [ ] Run the focused authority tests, scoped Clippy, formatting, and source inventory after the implementation commit.

## Out of scope

This contract applies to Rust-native extension ports. Loading TypeScript extensions remains the existing approved deviation. Ordinary approval-policy behavior is not redesigned here.
