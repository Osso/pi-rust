# Completion scheduling — frozen 4f9e6f8a4

All exports and branches audited against the frozen file. Native `CompletionWaitScheduler` retains wait/clear/guard methods; fallible context actions return Result instead of being silently defaulted.

| Branch | Native behavior | Proof |
| --- | --- | --- |
| wait/scheduleCompletionReview | Same message, reviewAt and displayId for agent-wait and scheduled status; wake clears countdown for the current session. Re-pin `4d545b507` also retains the submitted report in each wait message. | Existing matrix plus the new persisted-status regression; proof pending. |
| complete/continue/wait/pause | Clear scheduler first; invoke exact callback, retain displayId, consume evidence afterwards. | integration pending |
| error/set | Exact grouped failure status; return without consuming evidence. | integration pending |
| createReviewGuard | Capture epoch once; check live context/epoch on every invocation. | integration pending |
| review payload | objective/completionReport/wakeEvidence forwarded to goal_completion_review. | retained native focused tests; new matrix pending |

The six-decision completion/wake branch matrix is green. This re-pin remains partial until the submitted-report status assertion passes. Runtime scheduling races and pathological inputs use the repository gap policy.

## Successor branch proof

`goal_completion_scheduling_decision_matrix_matches_frozen` runs all six decisions
through the actual frozen scheduler and native paused-time scheduler. It compares
initial/succeeding grouped status, review payload, evidence consumption (absent for
error/set), complete/continue callbacks and epoch guard invalidation. Generic wait
wake/error/clear differentials cover the shared agent-wake callbacks. Result: GREEN
(`/tmp/bundled3-completion-matrix2.log`, included in 35-test goal integration proof).
Runtime timer/microtask races and numeric extremes are a gap under repository policy.

## Re-pin `4d545b507`: preserve the submitted report in wait status

Spec: [Goal completion](../../specs/goal-completion.md).

**VERIFIED:** Source commit `4d545b507` adds a shared completion-wait message that includes the wait reason and submitted completion report; both initial and repeated wait decisions use it. The source regression asserts `Waiting: child proof running\n\nSubmitted report:\ndone` with the scheduled `reviewAt`.

**UNVERIFIED:** Rust now builds the same message in `completion_scheduling.rs`. `goal_extension::completion_wait_keeps_report_visible_and_prevents_idle_review_replacement` asserts the persisted status entry, and `goal_scheduling::goal_completion_scheduling_decision_matrix_matches_frozen` compares repeated wait behavior against the e731 source. Both tests are pending.
