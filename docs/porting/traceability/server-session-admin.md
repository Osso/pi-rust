# `server-session-admin.ts`

Source: `packages/coding-agent/src/cli/server-session-admin.ts` at pin `4d836f6c5`. Session deletion is dispatched from `server-command.ts` and is included here because it is part of server session administration.

## Coverage matrix

| Frozen behavior | Rust mapping | Proof | Remaining |
| --- | --- | --- | --- |
| Rename a worker-owned session | `cli::server_session_admin::handle_rename_session` | The real-worker lifecycle test compares the pinned response and exact worker RPC frame for trimmed names, worker refusal and empty-name clearing. | None. |
| Rename an ended session in the control database | `write_session_name` from `handle_rename_session` | `session_admin_commands_match_frozen_responses_and_persistence` compares frozen responses and metadata for trimmed names and empty-name clearing. `session_admin_error_responses_match_frozen_handlers` covers invalid names, missing sessions and database update failure. `parity_rename_reports_where_to_rename_a_live_terminal_session` verifies the complete frozen `running` message for an external live session. | None. |
| Archive an ended transcript | `handle_archive_session`, `archive_persisted_session` | Frozen command and metadata comparisons cover success; command and real-worker tests cover missing, active-session and archive-target failure responses. | None. |
| Delete an ended session tree | `handle_delete_session`, `delete_session_tree` in `server_command_handlers` | Frozen command comparison covers success and metadata removal. `delete_failure_response_matches_the_frozen_command_handler` checks the frozen `delete_failed` response when trash leaves a non-unlinkable transcript path; `session_delete` tests cover partial deletion and metadata cleanup. | None. |
| List archived sessions | `handle_list_archived_sessions`, `archived_sessions`, `archived_session_summary` | `session_admin_commands_match_frozen_responses_and_persistence` compares the summary after archive. `archived_session_listing_omits_empty_and_resident_sessions` compares filtering and response values with the pinned command oracle (verification pending). | The 500-entry limit is not tested. |
| Unarchive an archived session | `handle_unarchive_session`, `restore_archived_session` | The command oracle test compares archive/list/unarchive responses and metadata in sequence. The error test compares invalid `sessionId` and missing-session errors (verification pending). | Restore failure has no dedicated server-command fixture. |

The source audit and focused wire/persistence tests close this row. Session archive and control-database formats remain owned by their storage modules.

## Test files

- `crates/pi-coding-agent/tests/server_command.rs` — frozen admin responses, persisted metadata, database/archive errors and delete failure response.
- `crates/pi-coding-agent/tests/bin/server_worker_lifecycle.rs` — worker rename RPC success, refusal and clear behavior against the pinned command oracle.
- `crates/pi-coding-agent/tests/session_delete.rs` and `repin_session_storage.rs` — frozen tree-deletion and storage behavior.
