# Detached job cleanup

Detached job cleanup prunes terminal and foreground job artifacts. The pinned source is `packages/coding-agent/src/core/detached-job-cleanup.ts`; see the [detached job system wiki](../wiki/systems/detached-job-cleanup.md) for design details and [cleanup traceability](../porting/traceability/detached-job-cleanup.md) for the Rust mapping.

## What it must do

- [x] Count one directory once when a terminal row and a foreground completion marker both identify it; duplicate discovery must not trigger byte-cap deletion.
- [x] A job directory without a completion marker is pruned 24 h after its last write unless its own session (the `detached-jobs/<session>` name) still has a control row for that job ID. Job IDs repeat across sessions, so another session's `bash_1` does not keep it (QA r137 F8: folders of deleted sessions stayed forever). Test: `detached_job_cleanup::an_expired_orphan_job_directory_is_pruned_even_when_another_session_has_the_same_job_id`.
- [x] A session runs the cleanup in the background after its runtime is ready, so the cleanup does not delay the start. `--help`, the listing commands and standalone workers do not run it. The recovery of dead job runners does not run it either; the next session start does. Tests: `main_process::part_4::expired_job_directories_are_pruned_by_a_session_and_not_by_help`, `main_process::part_4::a_session_answers_before_the_job_cleanup_is_finished`.
- [x] The cleanup never delays a session, also with a large backlog: it runs on its own thread at session start and after the delivery of a background job result, at most once at a time for each control database in a process, and not again in the 10 minutes after it ended (2027-01-02: each finished job read all job directories; 45 of 162 busy samples of one session process). Test: `detached_job_cleanup::a_second_cleanup_within_ten_minutes_does_not_read_the_job_directories_again`. A closing session waits 5 s at most for it. Test: `terminal_outbox_delivery::agents_core_factory_root_controls_terminal_artifact_cleanup`.
- [x] A deletion that a process exit interrupted (`.cleanup-<job>-<UUID>`) is finished by the next cleanup; a directory that a live process uses gets its name back. Test: `detached_job_cleanup::a_deletion_that_a_process_exit_interrupted_is_finished_by_the_next_cleanup`.
- [x] A running job stays, whatever its age and size: a background job by its control row, a foreground job by its live process. The 2 GiB limit removes only finished jobs, the oldest first. Test: `detached_job_cleanup::a_running_job_of_a_moved_history_stays_when_the_project_is_over_the_two_gib_cap`.
- [x] A job directory that a live process uses (working directory, executable or open file in it) is never deleted. The check looks each directory up in the sorted set of live paths; it does not compare every directory with every open file (aso, 2026-12-25: 15,128 directories and up to 431,967 open files delayed a session start by 128 s). Tests: `detached_job_cleanup::process_references::tests`.
- [x] Each cleanup removes the foreground bridge request and response files of every job that has a completion marker or whose recorded runner is proven dead, without an age limit, because they hold raw tool results. It keeps them when the state of the runner is unknown. Test: `detached_job_cleanup::removes_recent_bridge_files_of_ended_jobs_and_keeps_those_of_a_running_job` (2026-12-25).
- [x] The cleanup covers `detached-jobs` in the agent directory, in each of its session directories and next to the transcript of every session in the control database. The last group includes the history of a moved project (`.pi-move-*`), which is outside the agent directory (vermintide-reference, 2026-12-26: about 36,500 job directories, 1.89 GB, were never removed). Test: `detached_job_cleanup::expired_jobs_of_a_moved_history_are_pruned_and_its_transcripts_stay`.
- [x] Locate job output under the original session basename when the transcript path ends in the archive suffix, for both agent-root and session-local storage.

## How it works

- [Detached job system wiki](../wiki/systems/detached-job-cleanup.md)
- [Detached job cleanup traceability](../porting/traceability/detached-job-cleanup.md)

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/detached_job_cleanup.rs` — discovers, selects, and removes artifact directories.
- `crates/pi-coding-agent-storage/src/core/session_archive_storage.rs` — defines archived transcript path handling.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/detached_job_cleanup.rs::terminal_and_foreground_entries_count_one_directory_once_toward_the_byte_cap`
- `crates/pi-coding-agent/tests/detached_job_cleanup.rs::archived_session_jobs_are_pruned_under_agent_and_session_roots`

## Known gaps (current cycle)

None. Focused cleanup tests pass; see traceability logs.

## Out of scope

- Other retention rules and process-reference behavior are tracked in the cleanup traceability and existing tests.

Unowned foreground directories with no completion marker become candidates 24 hours after the latest write to the directory or any immediate entry. Never prune recent unowned directories or a markerless directory whose job ID has any agent row. Existing live-process reference protection applies.
