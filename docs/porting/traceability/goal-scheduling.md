# Goal scheduling — re-pin `4d836f6c5`

The pin adds `listActiveChildAgents`: call `list_agents` for the main session, retain active child agents, and return their identity, display name, type, and lifecycle for goal-review evidence. Listing errors are converted by the evidence controller into `activeAgentsError` so they do not block review. `goal_extension::goal_reviews_include_active_agents_and_report_listing_errors` proves active filtering, field mapping, and the nonfatal error payload.

# Goal scheduling — re-pin `e731bb033`

The pin adds two observable wait rules. A successful `wait_agent` result with `details.timedOut === true` is only a wait-slice timeout: issue another wait with the same abort signal and keep the original 55-minute review deadline. A real wake claims the wait epoch and emits `onAgentWake`; when the parent turn is not idle, retain the wake evidence and retry review after the turn ends instead of reviewing during the run.

Native behavioral tests exercise a timed-out slice followed by the 55-minute deadline, and a real agent wake while the turn is active followed by review at idle. The existing frozen timeout/wake/error/clear matrices cover the prior scheduling contract; independent event-loop races and pathological result shapes remain repository-policy gaps.

# Goal scheduling — frozen `258073c32`

| Surface | Native map / proof | Status |
| --- | --- | --- |
| `captureEpoch` / `isEpochCurrent` / `clearSession` / `clearAll` | Per-session epochs; clear aborts pending decisions, reviews and agent-wait controllers. | proven |
| `waitForAgentsOrScheduleReview` | List error/zero/active branches; active waits receive the same `reviewAt` and a concurrent **55-minute** review timer. | timeout branch proven |
| `scheduleWaitReview` / `claimWaitReview` | Timer and agent wake compete for one epoch. The winner increments the epoch and aborts the other path before reviewing. Native running timer handle is removed before claiming so it cannot abort its own continuation. | frozen/native timeout-win matrix GREEN |
| `waitForAgentWake` / `startAgentWait` | Ignore aborted/stale responses; retain explicit tool errors, wake callback ordering and wake content. Errors report against the original `reviewAt` without rescheduling. | frozen/native wake/error proof GREEN |
| `deferReview` / `deferDecision` / retry / apply | Same-goal, idle/pending, epoch recheck and error paths retained; native context failures propagate. | frozen/native deferred-path proof GREEN |
| `reportError` failure | Frozen probe observes `unhandledRejection` with the exact status-append error from the detached wait catch. Root native adapter uses shared process-uncaught authority for this boundary only. | probe added |
| Runtime exclusions | Timer/microtask races, numeric overflow and exotic wrong-typed tool details follow the repository gap policy. | gap |

`goal_scheduling_review_timeout_wins_over_a_live_agent_wait` uses paused Tokio
time with an outstanding wait future. No review occurs after five virtual minutes;
the review runs at the 55-minute deadline while agents still wait. The frozen
fixture advances its fake timer through the same order, and the event lists match.

## Successor branch closure

`goal_scheduling_wait_wake_error_and_clear_match_frozen` proves no active agents,
list error, wait error retaining the original deadline, successful wake with null
details/content evidence, changed goal, and clear-all before a late wake.
`goal_agent_end_cancellation_and_deferred_paths_match_frozen` proves deferred
review/decision busy retry and epoch rejection; the completion matrix proves
session clear/guard invalidation. The detached report-error probe also passes.

Proof: `/tmp/pi-rust-repin2/ext-b/goal-focused-tests-final3.log` (52 focused goal
tests passed). Independent async races and numeric extremes remain gaps under the
repository parity policy; no new semantic gap was introduced.
