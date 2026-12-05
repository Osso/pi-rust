# Agent mailbox tools

Model tool arguments and runtime routing follow frozen `extensions/agents-core/src/mailbox-tools.ts`, `session-message-route.ts`, and `runtime.ts` at `4f9e6f8a4`. Direct main-child routing and attached-parent contact also follow `src/core/multi-agent-mailbox-state.ts` at `258073c32`; pending-message eligibility follows `src/core/session-control-db/runtime-mailbox-delivery.ts` at the same pin.

## What it must do

- [x] Expose exact frozen body/toHost schemas, descriptions, guidelines and registration order.
- [x] Send body verbatim; do not accept retired model-tool message arguments as a fallback.
- [x] Reject blank toHost, remote host without target session, and unknown local sessions before producing mailbox rows.
- [x] Persist remote messages locally with recipientHost and explicit recipient session/agent; report queued-for-relay.
- [x] Allow a direct main-thread child to address `main`; persist its pending message and enqueue runtime IPC for the parent session, while rejecting nested-child sends to `main`.
- [x] Let an attached agent with no `parentId` contact `main`. Preserve an explicit empty `parentId` as an empty target and validate the persisted parent-request target exactly.
- [x] Check for caller-eligible pending runtime messages without claiming them.
- [x] While a session streams without a delivery checkpoint, a pending steer whose target checkpoint is not `when_waiting` detaches running tools without delivering the steer. A `when_waiting` steer does not trigger detachment; the pending row remains until a valid checkpoint.
- [x] Reject main/supervisor routing to known local sessions with only child listeners.

## How it works

- [Routing traceability](../porting/traceability/session-message-route.md)
- [Runtime mailbox delivery](../porting/traceability/session-control-db.md#runtime-mailbox-delivery)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/mailbox_runtime.rs` — model adapters, source mailbox transport and enqueue.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/session_message_route.rs` — local/remote route validation.
- `crates/pi-coding-agent-storage/src/core/multi_agent_store.rs` — persisted direct mailbox messages, including the main-parent target exception.
- `crates/pi-coding-agent-storage/src/core/session_control_db/mailbox.rs` — canonical runtime-mailbox eligibility, claims and delivery.

## Tests asserting this spec

- `tests/question_relay.rs::mailbox_body_and_remote_host_are_literal_and_unknown_local_sessions_are_rejected`
- `tests/differential_agents_core_deterministic.rs::registration_metadata_matches_the_pinned_typescript_registration`
- `crates/pi-coding-agent/tests/repin_multi_agent_store.rs::main_child_mailbox_persistence_and_parent_ipc_match_frozen_both_ways`
- `crates/pi-coding-agent/tests/repin_multi_agent_store.rs::attached_parent_contact_and_explore_marker_roundtrip_both_ways`
- `crates/pi-coding-agent/tests/agents_core_runtime.rs::attached_parent_contact_uses_runtime_parent_identity_not_legacy_header`
- `crates/pi-coding-agent/tests/repin_control_mailbox.rs::pending_runtime_mailbox_check_matches_frozen_without_claiming`
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_detach.rs::pending_steer_detaches_running_tools_without_delivering_before_a_checkpoint`
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_detach.rs::when_waiting_steer_does_not_detach_tools_during_streaming`
- `crates/pi-coding-agent/tests/session_message_route.rs::local_remote_and_child_only_listener_routes_match_frozen_on_same_database` — frozen and native route helpers on one DB: unknown/known local session, literal current hostname, child-only listeners, added main listener, zero listeners.
- `crates/pi-coding-agent/tests/agents_core_runtime.rs::main_route_rejects_attached_child_session_and_keeps_direct_child_delivery` — tool-level child-only rejection for `main` and `supervisor`; nothing is queued.
- `crates/pi-coding-agent/tests/agents_core_runtime.rs::request_handler_send_does_not_invoke_tool_only_session_callback` — `pi.messages.send` skips the tool-only session-message callback, as frozen does.
- Pinned source test `packages/coding-agent/test/mailbox-child-to-main-parent.test.ts`

## Known gaps (current cycle)

None.

## Out of scope

- Actual cross-host transfer requires unported core host-relay modules; this slice proves the canonical outbound queue, not remote receipt.
