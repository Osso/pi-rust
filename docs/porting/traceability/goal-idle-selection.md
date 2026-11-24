# Goal idle selection traceability

Source: `packages/coding-agent/extensions/goal/src/goal-idle-selection.ts`, frozen pin `258073c32`. Rust: `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/goal_idle_selection.rs`.

| Frozen export / branch | Native proof |
|---|---|
| `selectGoalForIdleReview`: absent goal returns before pending check | Ten-case real frozen differential, null-goal case |
| Pending messages clear retry and return before terminal-status handling | Pending normal/empty/error/aborted cases |
| Aborted clears/reports the exact message | No-pending aborted case |
| Error clears/schedules the exact status | No-pending error case |
| Empty assistant schedules retry | No-pending empty case |
| Nonempty/no assistant clears and returns the goal | Normal and no-assistant cases |

Test: `suite_extensions::goal_idle_selection::goal_idle_selection_matches_frozen_pending_and_terminal_order`; oracle: `oracle/goal-idle-selection-oracle.ts`. Results and observable callback order compare against the real unmodified pinned export. The old pending-input status message was deleted rather than retained as alternate behavior.

Proof: `/tmp/pi-rust-repin2/ext-b/goal-focused-tests-final3.log` (52 focused goal tests passed). Pathological inputs/runtime fault shapes follow the shared parity exclusions. The containing index row owns live-context callback and persistence wiring.
