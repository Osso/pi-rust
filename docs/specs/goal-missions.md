# Goal missions

The goal mission feature keeps a user-owned continuous objective active across completed work. The Rust implementation follows the [goal extension source](../porting/source-lock.json); implementation notes live in the [goal extension traceability](../porting/traceability/goal-extension.md).

## What it must do

### Lifecycle
- [x] Register `/mission` for view, set, improve, pause, resume, and clear actions. Do not expose missions as a tool.
- [x] Accept `/mission improve` with no arguments (surrounding whitespace is ignored). Set the mission through the normal set command with this objective: `Continuously improve this repository. Fix bugs, improve readability, and refactor without separate approval. Preserve intended behavior. Before adding a feature or changing intended behavior, use ask_questions to get user approval.` Reject extra arguments with the normal set usage error, without changing mission or goal state.
- [x] Persist each mission change as a `mission` custom session-history entry. Restore the newest entry after session reopen and compaction; an entry without an objective clears the mission.
- [x] Show mission state separately from the active goal. Restore an unpaused mission as a goal unless active work or a user-paused goal must keep its place.
- [x] Keep mission goals continuous. Reject model completion with `Mission goals are continuous; only the user stops a mission.`; a Supervisor completion decision increments the continuation count instead of completing the mission.
- [x] Hand the mission to a goal after the working goal completes or is cleared. Preserve a running goal and a goal paused by the user.
- [x] `/mission set` amends the mission. An existing mission goal takes the new objective in place, keeps its creation time and continuation count, ends any pause, and starts one run. An ordinary (non-mission) goal stays as it is (user decision 2026-12-07; `goal_extension::mission_set_amends_and_resumes_a_user_paused_mission_goal`).
- [x] The footer `goal:`/`mission:` statuses, the startup goal notice and the `/goal` view show control characters in the objective or pause reason as spaces; the stored goal and the model's `<goal>` block keep the text unchanged (`goal_presentation::tests::displayed_goal_text_blanks_control_characters`, `mission::display_tests::mission_footer_status_blanks_control_characters`).
- [x] The running goal reaches the model as a hidden `goal_context` custom message holding the `<goal>` block, never through the system prompt, so a goal set, pause, completion or clear keeps the provider prompt cache (user decision 2026-12-18). `before_agent_start` sends it only when the session context does not already state that goal (same creation time, objective and mission flag): after a set or amend, and again after a compaction removed it. When no goal runs and the context last stated one, it sends one `goal_ended` notice instead (`goal_extension::part_2::sends_the_running_objective_as_a_context_message_once`).
- [x] A forked session takes the source session's unfinished goal, with its pause state, unless it already has a goal. This applies to `/fork` and to `pi --fork <session>` alike; `pi --fork` still starts as a startup runtime (QA r110; `main_process::cli_fork_keeps_the_unfinished_goal_of_the_source_session`).

- [x] `manage_goal` with action `set` trims and validates the objective, stores the remaining text unchanged, and returns `Goal set: <objective>`. It does not request Supervisor review, even when replacing an active goal (`goal_extension::part_2::manage_goal_set_preserves_trimmed_objective_without_supervisor_review`).
- [x] `/goal set <objective>` takes the rest of the line as plain text; words that start with `--` (for example `--verbose`) are part of the objective, and no word is parsed as a flag (user decision 2026-12-11, QA r141; `goal_extension::part_1::parses_goal_args_like_the_command_parser`).

### Follow-up coordination
- Preserve the approved goal and mission state during a [scheduled wait](idle-session-unload.md#review-of-a-scheduled-goal-wait) unless the idle Supervisor review changes it under normal goal rules. `wait` and review failure do not start the usual idle review timers.
- [x] Send at most one generic goal prompt per session until its run starts, and deliver it as `FollowUp`.
- [x] Do not start work during a run except while its `agent_end` handler is handing off the mission. Clear pending prompt state when a run starts and clear all coordinator state on shutdown.
- [x] When an active goal's model turn ends with a temporary provider error (rate limit, capacity, account cooldown, and since the user decision of 2026-12-28 also a lost connection or a server error; also a used-up usage limit when the provider states its reset time), show a paused status and continue after the provider's reported delay. Without a delay, retry after 30 seconds, doubling after each failed continuation up to 30 minutes. Keep one pending retry and reset backoff after a successful turn (user-approved 2026-12-09; `goal_extension::goal_provider_retry_waits_for_reported_delay_then_continues`, `goal_extension::goal_provider_retry_doubles_to_cap_across_continuation_turns`, `goal_extension::part_3::goal_continues_after_a_lost_provider_connection`, `goal_extension::part_3::goal_waits_for_the_stated_reset_of_a_usage_limit`).
- [x] When a Supervisor review of a goal fails (for example because the Supervisor host is off), try it again after 5 minutes, also for a completion that waits for child agents. A decision to wait and a review that the user cancelled keep the 55-minute delay (`goal_extension::part_2::an_idle_review_that_failed_is_tried_again_after_five_minutes`, `goal_scheduling.rs`).
- [x] When a session opens, an interrupted turn continues. When the last turn is complete and a goal is active, the generic goal continuation starts a turn as a user message, because some models refuse a request that ends with an assistant message. A complete turn without an active goal sends no model request (`server_daemon::owned_restore::daemon_restart_continues_a_goal_after_a_complete_turn_with_a_user_message`, `daemon_restart_sends_no_request_after_a_complete_turn_without_a_goal`).
- [x] Permanent model errors, such as a wrong key, an empty balance or an invalid request, still skip continuation with the existing error status (user-approved 2026-12-09; `goal_extension::goal_provider_retry_permanent_error_still_skips`).
- [x] Cancel a pending goal retry on new user input, pending messages, Escape or session abort; do not retry a goal that is no longer running (user-approved 2026-12-09; `goal_extension::goal_provider_retry_user_input_cancels_wait`, `goal_extension::goal_provider_retry_pending_messages_cancel_wait`, `goal_extension::goal_provider_retry_cooldown_text_and_escape`, `extension_context_supervisor_cancellation::abort_idle_session_cancels_extension_wait`).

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

## Proof limits (current cycle)

- Once a goal has continued, a turn with only successful empty `wait_agent` results and optional `end_turn` schedules the usual wait instead of another immediate Supervisor call. Ignore assistant and Supervisor messages for this check. Empty means no content and absent or `{}` details. Pending messages take precedence. A real wake during an internal wait triggers early review. An empty internal wait ends without polling and leaves the deadline in place.
- The generic 55-minute wait-review deadline is tested under paused Tokio time. The mission-specific completion-wait handoff and resident Supervisor's 15-minute timeout are source-audited but have no dedicated deadline-advance integration tests.

## Out of scope

- Independent asynchronous scheduler races are covered by the shared parity exclusions.
