# Agent mailbox tools

Model tool arguments and runtime routing follow frozen `extensions/agents-core/src/mailbox-tools.ts`, `session-message-route.ts`, and `runtime.ts` at `4f9e6f8a4`. Direct main-child routing also follows `src/core/multi-agent-mailbox-state.ts` at `258073c32`. Pending-steer tool detachment follows `src/core/agent-session.ts` at `258073c32`.

## What it must do

- [x] Expose exact frozen body/toHost schemas, descriptions, guidelines and registration order.
- [x] Send body verbatim; do not accept retired model-tool message arguments as a fallback.
- [x] Reject blank toHost, remote host without target session, and unknown local sessions before producing mailbox rows.
- [x] Persist remote messages locally with recipientHost and explicit recipient session/agent; report queued-for-relay.
- [x] Allow a direct main-thread child to address `main`; persist its pending message and enqueue runtime IPC for the parent session, while rejecting nested-child sends to `main`.
- [ ] While a session streams without a delivery checkpoint, a pending steer whose target checkpoint is not `when_waiting` detaches running tools without delivering the steer. A `when_waiting` steer does not trigger detachment; the pending row remains until a valid checkpoint.
- [ ] Reject main/supervisor routing to known local sessions with only child listeners.

## How it works

- [Routing traceability](../porting/traceability/session-message-route.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/mailbox_runtime.rs` — model adapters, source mailbox transport and enqueue.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/session_message_route.rs` — local/remote route validation.
- `crates/pi-coding-agent-storage/src/core/multi_agent_store.rs` — persisted direct mailbox messages, including the main-parent target exception.

## Tests asserting this spec

- `tests/question_relay.rs::mailbox_body_and_remote_host_are_literal_and_unknown_local_sessions_are_rejected`
- `tests/differential_agents_core_deterministic.rs::registration_metadata_matches_the_pinned_typescript_registration`
- `crates/pi-coding-agent/tests/repin_multi_agent_store.rs::main_child_mailbox_persistence_and_parent_ipc_match_frozen_both_ways`
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_detach.rs::pending_steer_detaches_running_tools_without_delivering_before_a_checkpoint`
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_detach.rs::when_waiting_steer_does_not_detach_tools_during_streaming`
- Pinned source test `packages/coding-agent/test/mailbox-child-to-main-parent.test.ts`

## Known gaps (current cycle)

- [ ] Local hostname/child-only listeners/callback behavior need focused branch proof.

## Out of scope

- Actual cross-host transfer requires unported core host-relay modules; this slice proves the canonical outbound queue, not remote receipt.
