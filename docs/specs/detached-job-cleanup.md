# Detached job cleanup

Detached job cleanup prunes terminal and foreground job artifacts. The pinned source is `packages/coding-agent/src/core/detached-job-cleanup.ts`; see the [detached job system wiki](../wiki/systems/detached-job-cleanup.md) for design details and [cleanup traceability](../porting/traceability/detached-job-cleanup.md) for the Rust mapping.

## What it must do

- [x] Count one directory once when a terminal row and a foreground completion marker both identify it; duplicate discovery must not trigger byte-cap deletion.
- [x] A job directory without a completion marker is pruned 24 h after its last write unless its own session (the `detached-jobs/<session>` name) still has a control row for that job ID. Job IDs repeat across sessions, so another session's `bash_1` does not keep it (QA r137 F8: folders of deleted sessions stayed forever). Test: `detached_job_cleanup::an_expired_orphan_job_directory_is_pruned_even_when_another_session_has_the_same_job_id`.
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
