# Scheduled goal agent-end — frozen `258073c32`

Whole export/branch audit: `runScheduledGoalAgentEnd` captures the review epoch
before `handleGoalAgentEnd`, forwards event/context/review/select/same-goal/apply,
and wires epoch/deferDecision/deferReview to the same scheduler. The supplied
empty-response scheduler remains unused in the frozen export. Native wrappers
propagate `Result` from context and scheduler callbacks rather than defaulting a
failure to `false`.

`goal_agent_end_cancellation_and_deferred_paths_match_frozen` uses real TS and
Rust schedulers. It compares no goal, immediate apply, changed goal, epoch
cancellation during review, pending-before-review, and pending-after-review.
Deferred cases first fire while busy, then apply/review when idle with no pending
messages. No native epoch/timer behavior is stubbed.

Proof: `/tmp/pi-rust-repin2/ext-b/goal-focused-tests-final3.log` (52 focused goal
tests passed). Scheduling interleavings outside the controlled ordering and
pathological input shapes follow the repository parity exclusions.

Approved `4f65f9034` adds a regression assertion, not a scheduling change. `server_remote/turn_activity.rs::turn_activity_delta_goal_continuation_keeps_one_busy_interval` exercises `/mission set`, a completed answer, the Supervisor's complete review and the continued model request in a real daemon/worker. It checks one additional continuation prompt, `agent_end` followed by `agent_start` before final settlement, the unchanged busy timestamp, and the final idle publication. [Delta proof](../deltas/turn-activity.json).
