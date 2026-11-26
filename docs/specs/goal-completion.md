# Goal completion

The goal completion scheduler in `packages/coding-agent/extensions/goal/src/completion-scheduling.ts` reviews submitted completion reports and can defer a completion decision. See [goal completion scheduling](../wiki/systems/goal-completion.md) for how it works.

## What it must do

### Completion wait
- [ ] On initial and repeated wait decisions, preserve the submitted completion report in the persisted `supervisor-status` message with the wait reason and scheduled review time.

## How it works

- [Goal completion scheduling](../wiki/systems/goal-completion.md)
- [Completion-scheduling traceability](../porting/traceability/completion-scheduling.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/completion_scheduling.rs` — schedules completion reviews and builds wait-status messages.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/wait_status.rs` — records wait messages and review deadlines.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/goal_extension.rs::completion_wait_keeps_report_visible_and_prevents_idle_review_replacement`
- `crates/pi-coding-agent/tests/goal_scheduling.rs::goal_completion_scheduling_decision_matrix_matches_frozen`

## Known gaps (current cycle)

- [ ] Run the persisted-status regression and source/native decision matrix, then close the re-pin row.

## Out of scope

- Timer races and pathological input values remain outside this user-observable re-pin, as recorded in `AGENTS.md`.
