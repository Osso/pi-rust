# Session archive and deletion

Frozen contract: `4f9e6f8a4` plus deleted-control-data delta `04c240459`, `session-delete.ts` and `extensions/session-archive/src/index.ts`.

- `/archive`, `/delete`, `/unarchive` accept no arguments; require a control DB and persisted current session, with source notification strings.
- [x] A session path assigned before its first transcript write is not persisted; `/archive`, `/delete`, and `/unarchive` warn and stop.
- Unarchive changes metadata immediately, reporting already-unarchived sessions.
- Archive and confirmed delete request shutdown; only quit teardown executes the captured action, once, after final writes. Other shutdown reasons discard it. Failures print to stderr after TUI shutdown.
- [x] Before deleting, require and await `closeTranscript`; if it is absent, report the frozen error and leave the transcript untouched. The blocked-callback and missing-callback tests pass.
- [x] Re-pin 258073c32: confirm the active transcript-backed child count, request `agents:close-all`, and preserve the session when the request is unclaimed or returns active children.
- `/delete` confirmation names the number of active child agents with transcript paths and includes child sessions. After confirmation, the runtime requests closure of those children. If no agents runtime claims the request, or any child remains active, notify the user and do not request shutdown. Delete only after all children close.
- (Approved 2026-12-10, QA r135 F8) Every session delete (`/delete` and the session picker; Pi has no `pi sessions delete` command, QA r137 F5) stops the running background jobs (detached Bash/Pyrun) of the deleted session tree before it removes files and rows. A live runner gets the detached cancellation command (terminal notice suppressed) and the delete waits up to 10 s for the runner to exit; a runner that keeps running fails the delete and keeps the session. A job whose runner is already dead does not block the delete: dead-runtime recovery stops its payload group. The `/delete` confirmation names the jobs, e.g. "Stop the 1 running background job (bash_1), delete the current session and its child agent sessions, then quit." Tests: `detached_bash_runner::part_3::deleting_a_session_stops_its_running_background_job`, `detached_bash_runner::part_3::deleting_a_session_with_a_dead_runner_stops_the_orphaned_payload`, `session_archive::tests::delete_confirmation_names_the_background_jobs_it_stops`.
- (QA r137 F3) The `/delete` confirmation reads the jobs from the session tree's control rows that the delete stops, so a reopened session and its child sessions list their jobs too. Test: `session_delete_process::background_jobs::reopened_delete_confirmation_names_the_background_jobs_of_the_session_tree`.
- (QA r137 F4) A background job runner does not have the session open: the session picker delete (Ctrl+D) does not refuse a session whose jobs run, with a live or a dead runner, and stops the jobs like `/delete`. The picker still refuses a session open in a live Pi process, and picker archive still skips a session while its job runs. Tests: `detached_bash_runner::part_3::session_picker_delete_stops_running_background_jobs`, `detached_bash_runner::part_3::session_picker_archive_keeps_a_session_with_a_running_background_job`, `session_selector_mutations::delete_and_archive_refuse_a_session_open_in_a_live_process`.
- `pi --subagent-of <session-id>` stores the local session's transcript path as the child's parent, so `/delete` of the parent also removes that child; paths and unknown refs are stored as given (QA r117; `main_process::subagent_of_a_local_session_id_links_the_child_to_its_transcript`).
- Tree deletion enumerates descendants before root, batches by 64 KiB UTF-8 argv budget, invokes `trash --`, then unlinks files still present. Partial deletion cleans only removed transcripts’ control data: metadata, sandbox overrides, and multi-agent rows, including already-missing files. Unrelated sessions remain intact.

Deletion diagnostics match Node's Linux executable handling, including executable text without a shebang. Stderr is capped at 200 UTF-16 units before trimming/first-line selection. Public error values and JSON serialization preserve lone surrogate units; only final terminal stderr encoding replaces them as Node does.

## Server archived-session administration

For cancellation on archive or delete, see [Scheduled self-resume](idle-session-unload.md#scheduled-self-resume).

- [x] `archive_session {sessionId}` archives an unloaded ordinary or managed session without starting a worker. Success clears `unloaded` and moves the session from the active list to the archive list. Messages do not wake an archived session.
- [x] For a managed project session, archive and restore use a private project helper operation. The server resolves the saved project and transcript from `sessionId`, not from a caller-supplied path. Keep the session from waking while the helper operation is in progress. Do not report success before the helper completes.
- [x] `delete_session` of an ended managed session runs `pi --project-archive delete` in the project sandbox, because the saved transcript path does not exist on the host. The helper deletes the transcript, its sub-agent sessions and their metadata. The server then removes its control data and the saved record. A helper failure returns `delete_failed` and keeps the session listed. A transcript that is already gone counts as deleted, so that a stale record can be removed; a transcript without metadata must name the same session ID. Tests: `file_manager_pilot::managed_delete_removes_the_host_file_and_the_saved_record`, `project_archive::delete_*`.
- [x] A project move transfers transcripts without control rows. For a session in a moved history (`.pi-move-*`), delete also finds its sub-agent sessions through the `parentSession` transcript headers. A fork has its own control row and stays. Test: `project_archive::delete_removes_moved_sub_agents_without_metadata_and_all_session_files`.
- [x] Every session delete also removes the background job output (`detached-jobs/<session>`) of each deleted transcript, both beside the transcript (Pyrun) and in the agent directory (Bash), and (2026-12-29) the files that clients sent (`attachments/<session>`). Same test.
- [x] `unarchive_session {sessionId}` restores an archived ordinary or managed session to `ended` without `unloaded` and without starting a worker. A restored session does not wake on a message.

- [x] `list_archived_sessions` returns archived session summaries in the specified shape, including
  health defaults, `ended` status, `eligibleToReceive: false`, `owner: external`, and no attachment.
  `server_command::archive::native_gap_archive_summary_shape`.
- [x] The list and unarchive exclude empty, resident and sub-agent archive rows before resolving
  active visibility. `server_command::archive::native_gap_archive_filters_list_and_restore`.
- [x] Hide an archived copy only when the same ID is visible in the ordinary active list. An empty,
  ended active copy alone does not hide it. Keep the newest eligible archive once, in descending
  modified time, updated time and path order. `server_command::archive::native_gap_archive_visibility_and_order`.
- [x] Cap the list at 500 after filtering and deduplication. Unarchive is not capped. Do not
  reconcile active directory state if no eligible archive ID intersects the active main-session
  index. `server_command::archive::native_gap_archive_cap_after_filtering_and_deduplication` and
  `server_command::archive::native_gap_archive_disjoint_ids_do_not_retire_listeners`.
- [x] `unarchive_session` validates `sessionId` and reports `not_found` for an unavailable archived ID.
  `server_command::archive::native_gap_unarchive_validates_id_and_reports_missing`.
- [x] `unarchive_session` restores the transcript and metadata, and returns the restored summary.
- [x] Unarchive publishes the update events and reports `unarchive_failed` when restore fails;
  a failed restore publishes nothing and keeps the archive.
- [x] Only a regular file at the restore path counts as an already restored transcript. A directory
  or other occupant fails the restore and keeps the archive and its archived flag for a retry.
  `idle_session_archive::restore_keeps_the_archive_when_a_directory_occupies_the_restore_path`.

Tests: `server_daemon::session_admin::native_gap_session_admin_updates_listing_and_disk` checks the archive
response, archive listing ID, and restored transcript bytes.
`session_control_db::session_metadata_round_trips_and_archives` checks metadata archive/unarchive.
`server_daemon::session_admin::daemon_unarchive_failure_preserves_archive_and_retry_publishes_update` forces a
restore failure, then retries and checks the single `session_updated` frame.

Approved delta `06688e713`: [live proof and scope](../porting/deltas/archive-list.json).

Proof and remaining limits: [archive trace](../porting/traceability/session-archive.md), [server admin trace](../porting/traceability/server-session-admin.md), [delete trace](../porting/traceability/session-delete.md).
