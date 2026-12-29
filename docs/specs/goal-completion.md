# Goal completion

The goal completion scheduler in `packages/coding-agent/extensions/goal/src/completion-scheduling.ts` reviews submitted completion reports and can defer a completion decision. See [goal completion scheduling](../wiki/systems/goal-completion.md) for how it works.

## What it must do

### Completion wait
- [x] On initial and repeated wait decisions, preserve the submitted completion report in the persisted `supervisor-status` message with the wait reason and scheduled review time.
- [x] A completion review that fails (for example the Supervisor cannot start) shows `Goal review failed: <reason>` with the submitted report in the `supervisor-status` message, the same as the tool result; it is never shown as `Completion report rejected` (QA r141 F1; `goal_extension::part_3::a_failed_completion_review_is_not_shown_as_a_rejected_report`). The submitted report is reviewed again after 5 minutes, also when the first review failed (2026-12-29).
- [x] A completion decision is not used when input arrived during the review, because the reviewer did not see that input, or when the goal changed. The tool result says which case occurred, that the completion was not recorded, and what to do next (`goal_extension::part_3::a_completion_interrupted_by_input_says_to_complete_again`, `::a_completion_of_a_goal_replaced_during_review_says_the_goal_changed`).

### Author of the objective
- [x] The goal context of an objective set with `manage_goal` says that the agent wrote it, that its own limits are not user decisions, and that a scope change by the user needs a corrected goal. A goal from `/goal`, a mission and a goal saved before this field keep their text (`goal_extension::part_2::the_goal_context_says_when_the_agent_wrote_the_objective`).

## How it works

- [Goal completion scheduling](../wiki/systems/goal-completion.md)
- [Completion-scheduling traceability](../porting/traceability/completion-scheduling.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/completion_scheduling.rs` — schedules completion reviews and builds wait-status messages.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/wait_status.rs` — records wait messages and review deadlines.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/goal_extension.rs::completion_wait_keeps_report_visible_and_prevents_idle_review_replacement` — verifies the initial and repeated wait status entries retain the submitted report and review time.
- `crates/pi-coding-agent/tests/goal_scheduling.rs::goal_completion_scheduling_decision_matrix` — verifies the scheduled review outcomes for complete, continue, wait, pause, and error decisions.

## Known gaps (current cycle)

- None identified for this contract.

## Out of scope

- Timer races and pathological input values remain outside this user-observable re-pin, as recorded in `AGENTS.md`.
