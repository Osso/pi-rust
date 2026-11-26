# Completion scheduling — frozen 4f9e6f8a4

All exports and branches audited against the frozen file. Native `CompletionWaitScheduler` retains wait/clear/guard methods; fallible context actions return Result instead of being silently defaulted.

| Branch | Native behavior | Proof |
| --- | --- | --- |
| wait/scheduleCompletionReview | VERIFIED: same message, `reviewAt` and `displayId` for agent-wait and scheduled status; wake clears countdown for the current session. Re-pin `4d545b507` also retains the submitted report in each wait message. | VERIFIED: persisted-status regression and six-decision source/native matrix. |
| complete/continue/wait/pause | VERIFIED: clear scheduler first; invoke exact callback, retain `displayId`, and consume evidence afterwards. | VERIFIED: `goal_scheduling::goal_completion_scheduling_decision_matrix_matches_frozen`. |
| error/set | VERIFIED: exact grouped failure status; return without consuming evidence. | VERIFIED: `goal_scheduling::goal_completion_scheduling_decision_matrix_matches_frozen`. |
| createReviewGuard | VERIFIED: capture epoch once; check live context/epoch on every invocation. | VERIFIED: `goal_scheduling::goal_completion_scheduling_decision_matrix_matches_frozen`. |
| review payload | VERIFIED: `objective`, `completionReport`, and `wakeEvidence` are forwarded to `goal_completion_review`. | VERIFIED: retained focused tests and `goal_scheduling::goal_completion_scheduling_decision_matrix_matches_frozen`. |

VERIFIED: the six-decision completion/wake matrix and submitted-report status regression pass. Runtime scheduling races and pathological inputs use the repository gap policy.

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

**VERIFIED:** Source commit `4d545b507` adds a shared completion-wait message that includes the wait reason and submitted completion report; both initial and repeated wait decisions use it, and its regression asserts `Waiting: child proof running\n\nSubmitted report:\ndone` with the scheduled `reviewAt`.

**VERIFIED:** Rust builds the same message in `completion_scheduling.rs`; `goal_extension::completion_wait_keeps_report_visible_and_prevents_idle_review_replacement` passed 1/1 and asserts the persisted message plus string `reviewAt`. **VERIFIED:** `goal_scheduling::goal_completion_scheduling_decision_matrix_matches_frozen` passed 1/1 against the e731 source and covers the repeated wait branch. Logs: `/tmp/pi-rust-repin3/cli-ext/completion-wait-status-test-final.log`, `/tmp/pi-rust-repin3/cli-ext/completion-scheduling-matrix.log`.
