# Goal idle selection traceability

Source: `packages/coding-agent/extensions/goal/src/goal-idle-selection.ts`, frozen pin `258073c32`. Rust: `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/goal_idle_selection.rs`.

| Frozen export / branch | Native proof |
|---|---|
| `selectGoalForIdleReview`: absent goal returns before pending check | Ten-case real frozen differential, null-goal case |
| Pending messages clear retry and return before terminal-status handling | Pending normal/empty/error/aborted cases |
| Aborted clears/reports the exact message | No-pending aborted case |
| Non-capacity error clears retry and schedules the exact skip status | `goal_extension::goal_provider_retry_non_capacity_error_still_skips` |
| Rate limit, capacity, or account cooldown schedules continuation with provider delay or capped exponential backoff (user-approved 2026-12-09) | `goal_extension::goal_provider_retry_waits_for_reported_delay_then_continues`, `goal_extension::goal_provider_retry_doubles_to_cap_across_continuation_turns` |
| Pending retry is cancelled on user input, queued messages, Escape or session abort | `goal_extension::goal_provider_retry_user_input_cancels_wait`, `goal_extension::goal_provider_retry_pending_messages_cancel_wait`, `goal_extension::goal_provider_retry_cooldown_text_and_escape`, `extension_context_supervisor_cancellation::abort_idle_session_cancels_extension_wait` |
| Empty assistant schedules retry | No-pending empty case |
| Nonempty/no assistant clears and returns the goal | Normal and no-assistant cases |

Historical proof: `suite_extensions::goal_idle_selection::goal_idle_selection_matches_frozen_pending_and_terminal_order`. The provider-capacity retry is a subsequent Rust behavior change; the current behavioral tests are in `suite_extensions::goal_extension`.

Proof: `/tmp/pi-rust-repin2/ext-b/goal-focused-tests-final3.log` (52 focused goal tests passed). Pathological inputs/runtime fault shapes follow the shared parity exclusions. The containing index row owns live-context callback and persistence wiring.
