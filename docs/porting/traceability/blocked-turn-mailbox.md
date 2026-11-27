# Blocked-turn mailbox traceability

Pinned source: `packages/coding-agent/src/core/blocked-turn-mailbox.ts` at `4d836f6c5`.

| Frozen behavior | Rust mapping | Behavioral proof |
|---|---|---|
| Read the last user-message timestamp as the running turn start. | `core::blocked_turn_mailbox::turn_started_at` | `agent_session::interrupt::blocked_turn_interrupt_requires_a_fresh_message_from_the_configured_supervisor` checks an older interrupt does not stop a later turn. |
| Stop only a pending interrupt from the configured Supervisor main session and configured host, sent at or after the turn began. | `interrupt_stops_turn` and `read_blocked_turn_mailbox_action` | `blocked_turn_interrupt_requires_a_fresh_message_from_the_configured_supervisor` checks freshness, sender session, and local/remote host authorization; `relayed_supervisor_interrupt_is_authorized_by_the_configured_remote_host` exercises the relay. |
| If no authorized interrupt is pending, detach running tools when a steering message is waiting at a checkpoint. | `read_blocked_turn_mailbox_action` | Existing agent-session mailbox and tool-detach tests cover steering delivery; `supervisor_interrupt_stops_a_blocked_bash_turn_and_keeps_queued_follow_up` verifies the interrupt stops the active tool and retains queued follow-up input. |
| A blocked streaming turn stops, then drains the interrupt as a prompt; idle or stale interrupts remain ordinary pending messages. | `AgentSession::drain_runtime_mailbox_messages` and `is_runtime_mailbox_message_due` | `supervisor_interrupt_stops_a_blocked_bash_turn_and_keeps_queued_follow_up` observes the process exit and exact interrupt text in the next provider context; persistence and mail delivery are covered by `supervisor_mail::supervisor_interrupt_persistence_matches_frozen_source_bidirectionally`. |

No new dependency. The runtime integration does not cancel background jobs or child sessions; only the active turn's cancellation signal stops its running tool.
