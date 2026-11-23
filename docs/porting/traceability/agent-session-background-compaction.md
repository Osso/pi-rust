# Traceability: `agent-session-background-compaction.ts`

Frozen source: `packages/coding-agent/src/core/agent-session-background-compaction.ts` in locked source tree `258073c32`. The extraction commit is `f873e39b5`. Rust keeps this logic in `crates/pi-coding-agent-core/src/core/agent_session.rs`.

The whole-module audit found matching start gates, generation and event order, cancellation, cache identity, installation, and idle scheduling. It found one discrepancy: frozen code clears a cache after retryable generation failure and sets a local 60-second retry deadline. Rust kept the failed cache and could start again immediately after `take_background_compaction()` cleared it. The local deadline is now represented in AgentSession state and checked with the shared rate-limit cooldown.

| Frozen behavior | Rust implementation | Evidence |
|---|---|---|
| Start during a current-model tool turn; honor the context threshold, foreground threshold, cache/busy state, and built-in/extension availability. | `start_background_compaction_during_tool_turn`, `start_background_compaction` | `background_compaction_cache_uses_the_compaction_hook`; source/call-site audit |
| Generate through the extension hook or local summarizer; emit start before generation and end after all outcomes. | `generate_background_compaction`, `generate_background_compaction_inner` | `background_compaction_cache_uses_the_compaction_hook`, `cancelled_background_compaction_still_emits_the_final_end_event`, `disabled_background_generation_without_extension_result_never_calls_provider_like_frozen` |
| Cancel and await pending generation; take only a ready, current cache. | `cancel_background_compaction`, `take_background_compaction` | `cancelling_background_compaction_waits_for_final_handler_settlement_like_frozen` |
| Accept an ancestor snapshot only while session, model, settings, prompt, thinking level, and extension-runner identity still match. | `background_compaction_matches_current_session`, `has_ready_background_compaction`, `install_background_compaction` | `ready_background_cache_installs_from_an_ancestor_and_preserves_new_tail_like_frozen`; [AgentSession trace](agent-session.md) |
| Retryable generation errors clear the cache and block a new background request for 60 seconds; a later start is allowed after expiry. Non-retryable errors keep a failed cache. | `background_compaction_retry_at_ms`, `background_compaction_retry_active`, `generate_background_compaction_inner` | `transient_background_failure_waits_before_restarting`; pre-fix RED: `/tmp/pi-rust-repin2/background-retry-red.log` (2 provider calls instead of 1); post-fix focused test passed 1/1 on 2026-11-23 |
| Schedule idle compaction for the latest eligible current-model assistant message and recheck session state under the turn-start lock. | `schedule_idle_compaction`, `find_idle_compaction_target`, `run_idle_compaction` | `idle_compaction_*` tests in `crates/pi-coding-agent/tests/agent_session.rs`; [idle-compaction trace](idle-compaction.md) |

The retry test gates provider calls and advances the local deadline directly, so it does not sleep for 60 seconds. The full `agent_session_compaction_extensions` target previously had 17 failures in other open lane rows; it is not evidence for this module. Run the focused retry and existing background tests before closing this row.

See the [feature contract](../../specs/agent-session-background-compaction.md), [idle-compaction contract](../../specs/idle-compaction.md), and [compaction-retry contract](../../specs/compaction-retry.md).
