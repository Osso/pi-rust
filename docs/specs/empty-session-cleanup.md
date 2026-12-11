# Empty session cleanup

Port frozen `core/empty-session-cleanup.ts`. [Traceability](../porting/traceability/empty-session-cleanup.md).

## Requirements

- [x] Explicit removal returns for absent/empty control DB or session file, same resolved target,
  resident IDs/directories or any message entry.
  Test: `session_control_db::empty_cleanup_preserves_guarded_transcripts_and_metadata`.
- [x] An active [loop](loop.md) owned by the session protects its transcript from empty-session cleanup. A stopped or inherited loop does not (approved 2026-12-09).
  Test: `runtime_loop_restart::active_loop_keeps_empty_session_available_for_resume`.
- [x] A session that owns an unfinished detached job keeps its metadata in removal and in the sweep: the job's finish notice reads the row (a tool session's remote caller). The row becomes removable once the job finishes (QA r134, 2026-12-10).
  Test: `remote_job_notice::a_job_that_outlives_its_tool_worker_still_mails_the_remote_caller`.
- [x] Removal and the sweep delete every session-keyed control row (metadata, sandbox and network rows, multi-agent agents, runtime owners, terminal outbox, mailbox, counters), as session deletion does; a finished job's pending notice has no reader once its session is gone (QA r135 F2, 2026-12-10). They also delete the session-ID keyed `session_health` and `shared_channel_cursors` rows; session deletion does not, because a moved session keeps its ID (QA r136 F4).
  Tests: `session_control_db::part_7::empty_cleanup_sweep_removes_a_finished_jobs_rows_with_the_session`,
  `session_control_db::part_7::empty_cleanup_sweep_keeps_a_new_session_before_its_runtime_registers`.
- [x] A starting session is never swept. A main session's metadata written while it has no transcript
  carries, in the same transaction, a `session_health` claim: the writing process's PID at
  generation 0, unless a health row exists. The sweep keeps the session while that PID lives; the
  runtime's listener registration accepts its own claim and makes it generation 1; `list_sessions`
  does not retire a generation-0 claim (QA r136 F4, 2026-12-11).
  Test: `session_control_db::part_7::empty_cleanup_sweep_keeps_a_new_session_before_its_runtime_registers`.
- [x] (QA r137 F6) `list_sessions` writes a session's health only while the session has a metadata row, in the same statement, so a listing that read a session before its removal does not re-create its `session_health` row. The sweep also removes `session_health` rows of sessions without a metadata row whose PID is absent or not a live Pi process; a live session without metadata keeps its row.
  Tests: `session_control_db::part_7::list_sessions_does_not_recreate_health_for_a_session_removed_during_the_listing`,
  `session_control_db::part_7::empty_cleanup_sweep_removes_ended_health_rows_without_metadata`.
- [x] Otherwise remove control metadata first; unlink a still-existing transcript second. Preserve
  native failure records and prior side effects.
  Test: `session_control_db::empty_cleanup_removes_metadata_before_unlink_and_handles_missing_file`.
- [x] Sweep only DB-selected empty main candidates whose file is absent, which are not residents and
  whose health has no truthy live Pi PID.
  Test: `session_control_db::empty_cleanup_sweep_keeps_non_candidates_and_live_sessions`.
- [x] Select the complete abandoned set before removing any rows; return the number selected.
  Test: `session_control_db::empty_cleanup_sweep_selects_all_before_deleting_any`.
- [x] Runtime teardown calls removal after beforeInvalidate and before dispose; cleanup failure
  prevents disposal.
  Test: `agent_session_runtime::empty_cleanup_teardown_preserves_hook_order_and_prevents_disposal_on_failure`.
- [x] CLI startup calls sweep before session selection/name validation unless noSupervisor is set.
  Test: `startup_session_name::empty_cleanup_cli_sweeps_before_selection_and_name_validation_except_without_supervisor`.

## Tests

The removal guard test uses an in-memory session for the absent file case. Public session-manager
operations resolve file paths, so they do not expose an empty file path.

## Exclusions

Not general session deletion, archive policy or sweeping all files. Process liveness is the shared runtime-process authority. Runtime oddities follow [project rules](../../AGENTS.md).
