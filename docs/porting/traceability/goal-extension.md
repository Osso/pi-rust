# Goal extension (`extensions/goal/src`)

Port group: `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/`.
Registered as `<first-party:goal>` through `core::extensions::loader::ExtensionRegistry`
(`bundled_extensions::register_bundled_extensions`).

The extension is a factory over the Rust `ExtensionApi`; the same events, tool,
command, renderers, and message/status payloads as the TypeScript source are
registered. TypeScript file → Rust module mapping is one file per module with
the source basename converted to snake_case.

## Mission shortcut at `73438708a`

The exact upstream revision includes `8c181332b` and `5608b414a`: `registerMissionCommand` rewrites only an exact trimmed `improve` argument to `set ${IMPROVEMENT_OBJECTIVE}` before the shared parser. Rust preserves the objective, usage error, command description, history payload, info notification, footer status, normal FollowUp, and goal replacement/schedule comparison. Native RED/GREEN tests: `mission_improve_starts_a_continuous_mission_with_set_payload`, `mission_improve_rejects_extra_arguments_without_changing_mission`, and `mission_improve_replaces_a_mission_but_preserves_a_working_goal`. The upstream `packages/coding-agent/CHANGELOG.md` entry has no tracked Rust asset mapping; it is not copied.

## Re-pin at `4d836f6c5`

Goal reviews now include active child agents as `activeAgents` (`id`, `name`, `type`, and `lifecycle`). A failed `list_agents` call does not stop the review; its message is sent as `activeAgentsError`. The evidence controller calls `goal_scheduling::list_active_child_agents`; `goal_extension::goal_reviews_include_active_agents_and_report_listing_errors` covers active filtering, exact payload fields, and listing failure.

## Re-pin at `258073c32`

The earlier `4f9e6f8a4` fallibility port remains in place: synchronous settings errors propagate through the native error-status scheduler and idle-goal selection callbacks ([native fallibility propagation](retry-delay.md#native-fallibility-propagation)). This slice adds the pinned mission lifecycle and goal-work coordinator, changes review evidence to include recent user messages and mailbox answers, moves the wait review to 55 minutes and resident Supervisor deadline to 15 minutes, and removes the renderer's horizontal spacer.

## Symbols and branches

| Source symbol / branch | Rust item | Tests |
|---|---|---|
| `parseGoalArgs`, unsupported flags, bare objective, control actions | `goal_args::parse_goal_args` | `goal_extension::parses_goal_args_like_the_command_parser`; differential `parse-args` |
| `parseGoal`, `parseGoalJson`, evidence filtering | `goal_parsing::{parse_goal, parse_goal_json}` | `parses_goal_json_and_drops_invalid_fields`; differential `parse-goal`, `parse-goal-json` |
| `deduplicateCurrentGoalScope` | `goal_objective::deduplicate_current_goal_scope` | `deduplicates_restated_goal_scope` (whole-clause overlap and trimming); differential `dedupe` |
| `goalFooterStatus`, `goalStartupMessage`, `goalViewMessage`, `goalSystemBlock` | `goal_presentation::*` | `presents_goal_status_and_system_block`; differential `present` |
| `findLastAssistantMessage`, abort/empty classification | `goal_turn::*` | `classifies_the_last_assistant_turn`; differential `turn` |
| `isStaleContextError` | `stale_context::is_stale_context_error` | used by the empty-response and error-status schedulers; behavioral coverage below |
| `loadOrMigrateGoal/Active/Running`, legacy migration, save/pause/resume/complete/clear | `goal_state::*` | command/tool tests in `goal_extension.rs`; in-memory and legacy paths |
| `Goal` JSON round-trip, field order, and optional `mission` marker | `goal_types::Goal` | differential `matches_typescript_goal_goal_value_serialization`; mission flag in lifecycle tests |
| `createGoalReviewEvidenceController`: latest 20 user messages, blocking answers, open nonblocking questions, active child agents or listing error, mailbox answers, durable events and prefix consumption | `goal_review_evidence::*` with `goal_scheduling::list_active_child_agents` | frozen `goal_review_evidence_matches_frozen_user_messages_mailbox_answers_and_consumption`; `goal_reviews_include_active_agents_and_report_listing_errors`; [evidence map](goal-review-evidence.md) |
| `withSupervisorReviewStatus`, resident review | `supervisor_review::*` | wrapper returns an `error` decision on review failure (traceability note: resident client is shared with `supervisor::client`) |
| `parseGoalArgs` command dispatch, set/view/pause/resume/clear | `index::handle_goal_command` | command tests |
| `GoalWorkStarter`: one outstanding FollowUp prompt, agent-start clearing, agent-end handoff window, shutdown clearing | `goal_work::GoalWorkStarter` | `goal_work_sends_one_pending_prompt_until_agent_start`; mission handoff tests; exact pinned continuation text |
| `registerMissionCommand` and mission set/view/pause/resume/clear, latest-history restoration, and goal handoff | `mission::MissionController` | mission lifecycle tests; `mission_history_custom_entries_match_frozen_source`; compacted/reopened restore tests |
| Continuous mission completion | `index::apply_completion_decision`, `run_complete_goal_action` | model completion rejection and Supervisor-completion continuation tests |
| `manageGoal` set/pause/resume/complete/clear/status | `index::manage_goal` | tool tests |
| Supervisor decision handling (idle + completion) | `index::apply_goal_idle_decision`, `apply_completion_decision` | agent-end, completion, and wait tests |
| Completion pause lifecycle: return `details.completionPaused`, clear an earlier completion wait, skip `agent_end` review only for the same paused goal, and clear the marker on the next `before_agent_start` | `index::register_manage_goal`, `register_agent_goal_handlers`, `GoalExtensionRuntime::completion_paused_goals` | `completion_pause_clears_prior_wait_and_suppresses_stale_review`; `completion_pause_does_not_suppress_review_for_a_replacement_goal` |
| Evidence scheduling, completion scheduling, empty-response retry, error-status settlement | `completion_scheduling`, `empty_response_scheduling`, `error_status_scheduling`, `goal_scheduling` | 52-test focused goal suite; `idle_review_with_wait_schedules_a_fifty_five_minute_review_status`; non-stale timer errors reach the process-level uncaught handler ([throw-audit](throw-audit.md)) |
| Session start/fork inheritance, shutdown, input/tool-result/mailbox evidence, agent start/end, before-agent-start injection | `index::register_*` | `session_start_restores_running_goal_and_requests_continuation`, mission restore/handoff tests, `injects_the_running_objective_into_the_system_prompt` |
| Supervisor status/message renderers, instruction wrapper, countdown formatting | `rendering::*` | module tests `wraps_and_unwraps_supervisor_instructions`, `formats_review_countdown`; `supervisor_message_renderer_does_not_insert_a_blank_line` |
| Countdown refresher | `wait_countdown::*` | exercised through status append/restore paths; timer behavior is OS-time dependent and not differentially compared |
| `appendGoalSchedulingError`, `createWaitStatusCallbacks` | `wait_status::*` | used by wait tests |
| `registerManageGoalTool` schema/description | `goal_tool::*` | `registers_manage_goal_and_goal_command_without_budget_fields`; mission remains command-only |

## Re-pin at `e731bb033`

`deduplicateCurrentGoalScope` now removes only later whole-clause copies of the current objective. A matching substring inside a longer clause stays intact, and the final reviewed objective is trimmed even when no whole-clause match exists. The Rust port uses `JsString` unit offsets for the same UTF-16 boundary checks. The behavior test includes the pinned regression: `Fix login; Fix login timeout in Firefox` must remain unchanged when the current objective is `Fix login`.

The generic continuation now uses the shared pinned `GENERIC_GOAL_CONTINUATION` text, including the `ask_questions` and plain-text blocker instruction. The constant is public so the interactive follow-up preview can classify the updated message in its owning crate. Goal tests assert the exact continuation delivered as a FollowUp.

## Supporting core changes

- `core::session_manager::SessionManager` gained the TS goal accessors
  (`setMetadataControlDbPath`, `getMetadataControlDbPath`,
  `getSessionGoalJson`, `getSessionGoalJsonForSession`,
  `setSessionGoalJson`, `clearSessionGoalJson`) backed by the existing
  `session_control_db` goal row. The metadata snapshot preserves the goal row,
  matching `writeMetadataSnapshot`.
- `core::event_bus::EventBus` requires `Send + Sync` so extension API values can
  be captured by the async handlers/timers the TS extension uses. This is a Rust
  concurrency requirement, not a semantic change.

## Gaps / discrepancies

- A legacy-goal deletion blocked by directory permissions still reports Rust I/O text. Frozen `clearGoal` (`0da55c1d3`) on Node 26.11.1 reports `EACCES, Permission denied: '<path>'` with syscall `rm`, not `unlink`.
- The generic 55-minute wait-review deadline is exercised under paused Tokio time and matches the frozen scheduler. The mission-specific completion-wait handoff and resident Supervisor's 15-minute timeout are source-audited; neither has a dedicated long-deadline integration test.
- `GoalExtensionOptions::review_goal` is the Rust seam replacing the TS optional `reviewGoal`; the resident Supervisor path calls the shared `supervisor::client`/`project_resolver` modules.
- Rendering uses `pi_tui` components; component-factory overloads are not part of the goal source and were not added.

## Re-pin management and mission audit (2026-11-24)

The complete frozen index and new `mission.ts`/`goal-work.ts` modules were compared with the native command, tool, lifecycle, persistence, and handoff paths. The 52 focused tests cover goal management outputs, mission lifecycle and continuous completion, one-prompt coordination, user-goal handoff, compacted/reopened mission restore, and mailbox review evidence. `mission_history_custom_entries_match_frozen_source` compares the persisted `mission` custom-entry payloads for set, pause, resume, and clear against the pinned TypeScript module; pause timestamps are checked for a UTC suffix and normalized for comparison. `mission_history_restores_from_a_compacted_reopened_transcript` and `paused_and_cleared_missions_survive_a_compacted_reopen` exercise persistence through a real Rust session compaction and reopen.

The goal renderer now matches the pinned no-spacer layout. The resident Supervisor request uses the pinned 15-minute timeout with no retry-attempt wrapper. The existing frozen resident-review tests cover cancellation registration and cleanup; they do not wait for the 15-minute deadline.

| Excluded branch | Classification |
| --- | --- |
| Node process/stdio fault shapes, pathological JSON and independent scheduler races | gap: repository parity policy; not pursued |
| Exact elapsed 15-minute Supervisor timeout and full 55-minute mission completion-wait handoff | source-audited; no long wall-clock test |

Proof: `/tmp/pi-rust-repin2/ext-b/goal-focused-tests-final3.log` (52 passed), `/tmp/pi-rust-repin2/ext-b/goal-clippy-final2.log`, and `/tmp/pi-rust-repin2/ext-b/goal-mission-differential-final.log`.

Rust-only reload leak fixed: retiring the old registration graph and making the idle, session-clear and completion scheduler backreferences weak releases the old goal extension; `reload_releases_self_capturing_extensions_and_goal_schedulers` verifies release after real reload.
