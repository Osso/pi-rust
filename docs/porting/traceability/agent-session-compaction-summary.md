# agent-session-compaction-summary.ts traceability

Frozen source: `packages/coding-agent/src/core/agent-session-compaction-summary.ts` at pin `258073c32` (77 lines).

Rust:
- `crates/pi-coding-agent-core/src/core/agent_session.rs`
- `crates/pi-coding-agent-tools/src/core/compaction.rs`
- `crates/pi-coding-agent-storage/src/core/session_manager.rs`
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs`

## Whole-module audit

| Frozen export or branch | Rust behavior | Proof |
|---|---|---|
| `updateCompactionSummary` | Persist the summary edit; only after a successful write, remove and abort any background cache; rebuild active messages from the updated branch. | `updating_compaction_summary_aborts_pending_background_cache` fails before the cache invalidation fix and passes after it. It observes the aborted signal in the extension event and checks active messages against the rebuilt branch. `update_compaction_summary_returns_the_persistence_error` checks that a failed write is reported. |
| `abortCompactionSummaryMaterialization` | Abort the active materialization controller, if one exists. | `abort_compaction_summary_materialization_aborts_the_provider_request` blocks a real faux-provider request, aborts it through the session API, and checks the `Aborted` result and cleared busy state. |
| Entry and checkpoint validation | Reject a missing entry, a non-compaction entry, a missing provider-native checkpoint, or a provider/API mismatch before a provider request. Rust's typed checkpoint format has only `OpenAIResponsesInput`; other runtime format strings are not representable through this API. | `materialize_compaction_summary_validates_the_entry_and_active_model`; `materialization_requires_a_native_checkpoint`; `differential_compaction_generation::materialization_matches_frozen_checkpoints_requests_and_outcomes`. |
| Provider-native materialization | Pass the checkpoint through the request, return plaintext or an aborted result, and leave the stored compaction entry unchanged. | `materialize_compaction_summary_keeps_the_persisted_entry_unchanged`; `materializes_native_context_and_returns_the_summary`; `materialization_reports_aborted_responses`; frozen request/outcome differential. |
| Running guard and cleanup | Reject a second active materialization and clear the busy controller after authentication failure, success, or abort. | `abort_compaction_summary_materialization_aborts_the_provider_request`; `materialize_compaction_summary_validates_the_entry_and_active_model`; `materialization_auth_failure_clears_busy_state_and_permits_retry`. |

## Current proof and open target results

`cargo test -p pi-coding-agent --test agent_session_compaction_extensions updating_compaction_summary_aborts_pending_background_cache -- --nocapture` passes 1/1 after a RED run. The `agent_session` wrapper tests pass 4/4 with the `compaction_summary` filter; materialization lifecycle tests pass 2/2; `suite_session_1` materialization tests pass 4/4, including the frozen differential. `cargo fmt --all -- --check` passes.

VERIFIED: the full `agent_session_compaction_extensions` target returned 23 passed, 7 failed, and 1 ignored after the cache fix. The failing tests are `auto_compaction_hook_abort_discards_result_before_persistence_like_frozen`, `manual_compaction_preflight_cancel_reports_cancelled`, `auto_compaction_hook_duration_includes_extension_work_like_frozen`, `percentage_threshold_counts_messages_after_the_usage_anchor_like_frozen`, `saved_events::auto_saved_event_is_awaited_and_controller_lives_through_completion_like_frozen`, `next_turn_refresh_compacts_percentage_context_before_returning_snapshot_like_frozen`, and `saved_events::auto_cancel_keeps_controller_during_completion_like_frozen`. Their causes and ownership remain open for the broader `agent-session.ts` and background-compaction audits; this target is not green.
