# Goal missions

The goal mission feature keeps a user-owned continuous objective active across completed work. The Rust implementation follows the [goal extension source](../porting/source-lock.json); implementation notes live in the [goal extension traceability](../porting/traceability/goal-extension.md).

## What it must do

### Lifecycle
- [ ] Register `/mission` for view, set, pause, resume, and clear actions. Do not expose missions as a tool.
- [ ] Persist each mission change as a `mission` custom session-history entry. Restore the newest entry after session reopen and compaction; an entry without an objective clears the mission.
- [ ] Show mission state separately from the active goal. Restore an unpaused mission as a goal unless active work or a user-paused goal must keep its place.
- [ ] Keep mission goals continuous. Reject model completion with `Mission goals are continuous; only the user stops a mission.`; a Supervisor completion decision increments the continuation count instead of completing the mission.
- [ ] Hand the mission to a goal after the working goal completes or is cleared. Preserve a running goal and a goal paused by the user.

### Follow-up coordination
- [ ] Send at most one generic goal prompt per session until its run starts, and deliver it as `FollowUp`.
- [ ] Do not start work during a run except while its `agent_end` handler is handing off the mission. Clear pending prompt state when a run starts and clear all coordinator state on shutdown.

## How it works

- [Goal extension traceability](../porting/traceability/goal-extension.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/mission.rs` — mission history, commands, and goal handoff.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/goal_work.rs` — per-session follow-up prompt coordination.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/index.rs` — extension lifecycle and goal/mission integration.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/goal_state.rs` — durable goal creation and continuation updates.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/goal_types.rs` and `goal_presentation.rs` — mission marker and system instructions.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/goal_extension.rs`
- `crates/pi-coding-agent/tests/goal_rendering.rs`
- `crates/pi-coding-agent/tests/goal_scheduling.rs`

## Known gaps (current cycle)

- [ ] Run the mission lifecycle, persistence, handoff, and single-prompt tests against the Rust implementation.
- [ ] Verify mission scheduling, completion-wait handoff, and later-pin source oracles.

## Out of scope

- Independent asynchronous scheduler races are covered by the shared parity exclusions.
