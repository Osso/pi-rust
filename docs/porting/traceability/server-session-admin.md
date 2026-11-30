# `server-session-admin.ts`

Source: `packages/coding-agent/src/cli/server-session-admin.ts` at pin `4d836f6c5`. Session deletion is dispatched from `server-command.ts` and is included here because it is part of server session administration.

## Coverage matrix

| Frozen behavior | Rust mapping | Proof | Remaining |
| --- | --- | --- | --- |
| Rename a worker-owned session | `cli::server_session_admin::handle_rename_session` | The real-worker lifecycle test compares the pinned response and exact worker RPC frame for trimmed names, worker refusal and empty-name clearing. | None. |
| Rename an ended session in the control database | `write_session_name` from `handle_rename_session` | `session_admin_commands_match_frozen_responses_and_persistence` compares frozen responses and metadata for trimmed names and empty-name clearing. `session_admin_error_responses_match_frozen_handlers` covers invalid names, missing sessions and database update failure. `parity_rename_reports_where_to_rename_a_live_terminal_session` verifies the complete frozen `running` message for an external live session. | None. |
| Archive an ended transcript | `handle_archive_session`, `archive_persisted_session` | `archived_session_admin_commands_match_frozen_responses_and_persistence` compares archive response and persisted metadata; `session_admin_error_responses_match_frozen_handlers` covers archive failure responses. | None. |
| Delete an ended session tree | `handle_delete_session`, `delete_session_tree` in `server_command_handlers` | Frozen command comparison covers success and metadata removal. `delete_failure_response_matches_the_frozen_command_handler` checks the frozen `delete_failed` response when trash leaves a non-unlinkable transcript path; `session_delete` tests cover partial deletion and metadata cleanup. | None. |
| List archived sessions | `handle_list_archived_sessions`, `archived_sessions`, `archived_session_summary` | `archived_session_admin_commands_match_frozen_responses_and_persistence` compares the summary after archive. `archived_session_listing_omits_empty_and_resident_sessions` compares empty/resident filtering and response values with the pinned command oracle. | The 500-entry limit, ordering across multiple candidates, and active duplicate-ID filtering are not separate assertions. |
| Unarchive an archived session | `handle_unarchive_session`, `restore_archived_session` | `archived_session_admin_commands_match_frozen_responses_and_persistence` compares the successful response and metadata relocation. `session_admin_error_responses_match_frozen_handlers` compares invalid `sessionId` and missing-session errors. | Restore failure and published update events have no dedicated server-command assertion. |

The archived-session list/unarchive slice has focused frozen response and persistence proof. **VERIFIED (current checkout):** the combined `session_admin_commands_match_frozen_responses_and_persistence` test fails later at unrelated `answer-retry`; the focused archived-admin tests pass. Session archive and control-database formats remain owned by their storage modules.

## Test files

- `crates/pi-coding-agent/tests/server_command.rs` — frozen rename/archive/list/unarchive responses, persisted metadata, filtering, database/archive errors, and delete failure response.
- `crates/pi-coding-agent/tests/bin/server_worker_lifecycle.rs` — worker rename RPC success, refusal and clear behavior against the pinned command oracle.
- `crates/pi-coding-agent/tests/session_delete.rs` and `repin_session_storage.rs` — frozen tree-deletion and storage behavior.
