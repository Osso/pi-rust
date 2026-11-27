# Supervisor interrupt traceability

Pinned source: `packages/coding-agent/src/supervisor/interrupt.ts` at `4d836f6c5`.

| Frozen behavior | Rust mapping | Behavioral proof |
|---|---|---|
| `isSupervisorInterrupt` recognizes messages by the `supervisor_interrupt:` persisted message-ID prefix. | `pi-coding-agent-tools::supervisor::interrupt::is_supervisor_interrupt` | `supervisor_mail::supervisor_interrupt_persistence_matches_frozen_source_bidirectionally` verifies the stored ID prefix and payload. |
| `isAuthorizedSupervisorInterrupt` requires the configured Supervisor main session and the configured local/remote sender host. | `is_authorized_supervisor_interrupt` | `agent_session::interrupt::blocked_turn_interrupt_requires_a_fresh_message_from_the_configured_supervisor`; `relayed_supervisor_interrupt_is_authorized_by_the_configured_remote_host`. |
| `sendSupervisorInterrupt` trims the reason, builds the fixed body and pending main-to-main message, stores it under `supervisor-mail`, and queues remote targets for relay. | `send_supervisor_interrupt`, `STORE_PATH`, `enqueue_stored_runtime_mailbox_message` | `supervisor_mail::supervisor_interrupt_persistence_matches_frozen_source_bidirectionally` compares the source and native persisted message payload and relay row. `supervisor_session::interrupt_session_tool_queues_a_remote_interrupt_with_the_reason` checks the user-visible route message and validation errors. |

No new dependency. IDs and timestamps are normalized only in the persistence comparison because each producer uses its runtime's random UUID and clock.
