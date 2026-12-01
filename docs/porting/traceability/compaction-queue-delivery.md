# Compaction queue delivery

Ported from `coding-agent/src/modes/interactive/compaction-queue-delivery.ts` to `crates/pi-coding-agent-interactive/src/modes/interactive/compaction_queue_delivery.rs`, called by `interactive_mode.rs`.

## Behavior mapping

| Frozen behavior | Rust mapping | Proof |
|---|---|---|
| Visit queued messages in order; deliver extension commands one at a time and report each delivery error without stopping the queue. | `deliver_compaction_queue_prompts`, `deliver_one`, and `deliver_remaining`. | `rejected_prompts_and_failed_deliveries_do_not_drop_later_messages` |
| Start an ordinary prompt with its queued steering/follow-up mode. Continue only after preflight accepts; if the prompt resolves without a callback, treat it as accepted. | `start_prompt_task`, `report_prompt_completion`, and `prompt_compaction_queue_message`. | The helper test covers successful completion without a callback. `native_audit_compaction_flush_delivers_after_a_rejected_command` covers a valid follow-up after an unknown slash command rejects before preflight. |
| If a prompt rejects before acceptance, report that entry and continue. If it rejects after acceptance, restore the original compaction batch and clear the session queue. | `report_prompt_completion` reports the accepted state; `create_compaction_queue_prompt_error_handler` chooses per-entry reporting or whole-batch restoration. | `accepted_prompt_failure_is_reported_after_following_messages_are_delivered`; `native_audit_compaction_flush_reports_prompt_rejected_before_acceptance` |
| After acceptance, deliver every remaining message independently, including later extension commands. | `deliver_remaining` calls the message-specific delivery callback and continues after each error. | `rejected_prompts_and_failed_deliveries_do_not_drop_later_messages` |
| At `0da55c1d3`, `interactive-mode.ts:4944–4951` calls `steer` and `followUp` without an images argument. | `deliver_compaction_message` passes `None` for both modes instead of `&[]`. | `compaction_queue_delivery_preserves_absent_images_in_input_hooks` checks both modes through a real registered input hook. |

The helper depends on a live session and preflight callback, so it has no standalone TS oracle. The module audit and native behavior tests are the proof for this non-persistence row. No new dependency was added.

## Verification

VERIFIED: focused Rust helper tests pass 2/2. The unknown-command integration test and preflight-rejection test pass 1/1 each. `cargo fmt --all -- --check` and `cargo clippy -p pi-coding-agent-interactive --all-targets -- -D warnings` pass. Source inventory passes for 866 rows / 205,667 lines. Logs: `/tmp/pi-rust-repin3/modes/compaction-queue-helper.log`, `/tmp/pi-rust-repin3/modes/compaction-queue-rejected-command.log`, and `/tmp/pi-rust-repin3/modes/compaction-queue-rejected-auth.log`.
