# `server-session-admin.ts`

Source: `packages/coding-agent/src/cli/server-session-admin.ts` at pin `4d836f6c5`. Session deletion is dispatched from `server-command.ts` and is included here because it is part of server session administration.

## Coverage matrix

| Frozen behavior | Rust mapping | Proof | Remaining |
| --- | --- | --- | --- |
| Rename a worker-owned session | `cli::server_session_admin::handle_rename_session` | The real-worker lifecycle test compares the pinned response and exact worker RPC frame for trimmed names, worker refusal and empty-name clearing. | None. |
| Rename an ended session in the control database | `write_session_name` from `handle_rename_session` | `session_admin_commands_match_frozen_responses_and_persistence` compares frozen responses and metadata for trimmed names and empty-name clearing. `session_admin_error_responses_match_frozen_handlers` covers invalid names, missing sessions and database update failure. `parity_rename_reports_where_to_rename_a_live_terminal_session` verifies the complete frozen `running` message for an external live session. | None. |
| Archive an ended transcript | `handle_archive_session`, `archive_persisted_session` | `archived_session_admin_commands_match_frozen_responses_and_persistence` compares archive response and persisted metadata; `session_admin_error_responses_match_frozen_handlers` covers archive failure responses. | None. |
| Delete an ended session tree | `handle_delete_session`, `delete_session_tree` in `server_command_handlers` | Frozen command comparison covers success and metadata removal. `delete_failure_response_matches_the_frozen_command_handler` checks the frozen `delete_failed` response when trash leaves a non-unlinkable transcript path; `session_delete` tests cover partial deletion and metadata cleanup. | None. |
| List archived sessions | `handle_list_archived_sessions`, `archived_sessions`, `archived_session_summary` | `archived_session_admin_commands_match_frozen_responses_and_persistence` compares the summary after archive. `archived_session_listing_omits_empty_and_resident_sessions` compares empty/resident filtering and response values with the pinned command oracle. | The approved delta proof below covers the list cap, ordering and visible duplicate IDs. |
| Unarchive an archived session | `handle_unarchive_session`, `restore_archived_session` | `archived_session_admin_commands_match_frozen_responses_and_persistence` compares the successful response and metadata relocation. `session_admin_error_responses_match_frozen_handlers` compares invalid `sessionId` and missing-session errors. The daemon proof below covers restore failure and publication. | None. |

The archived-session list/unarchive slice has focused frozen response and persistence proof. **VERIFIED (current checkout):** the combined `session_admin_commands_match_frozen_responses_and_persistence` test fails later at unrelated `answer-retry`; the focused archived-admin tests pass. Session archive and control-database formats remain owned by their storage modules.

## Approved delta `06688e713`

`archived_sessions` now filters empty and resident archive rows before passing their IDs to `list_visible_session_ids_among`. The IDs returned by that function seed the deduplication set; the first eligible archive in storage order wins. All eligible candidates are considered before the 500-entry list cap; unarchive uses the uncapped sequence. `list_archived_session_summaries` reads health before candidate resolution, as the source does. The list handler retains the existing control DB connection through `respond`, with RAII release on success or error. Unarchive retains the existing restore, publish and ordinary summary steps.

| Behavior | Proof in `server_command::archive_list` |
|---|---|
| Empty or disjoint eligible archive IDs skip unrelated runtime reconciliation | `archive_list_delta_empty_candidates_skip_unrelated_reconciliation`, `archive_list_delta_filters_eligibility_before_active_visibility` compare actual approved command frames and the persisted unrelated listener. Both failed before production changes. The disjoint case includes empty/resident archive overlaps and an active sub-agent with no active main copy. |
| Visible active copies hide the archive; an empty ended active copy does not; newest archive wins | `archive_list_delta_visible_duplicates_and_newest_restore_bidirectionally` compares active/archived lists and `not_found`, restores the exact newest transcript in both runtimes and cross-reads relocated metadata. |
| List cap after filtering and deduplication; unrestricted restore | `archive_list_delta_caps_only_the_list_after_eligibility_and_deduplication` uses 501 distinct eligible IDs, an extra duplicate, and ineligible archives; both runtimes restore the omitted oldest ID. |

`server_daemon::daemon_unarchive_failure_preserves_archive_and_retry_publishes_update` uses a SQLite refusal to exercise `unarchive_failed` after the restore starts. The approved command oracle gives the same error. The socket test checks that the failure leaves the archive transcript and metadata intact, with no active copy, session event or revision change. A successful retry sends one `session_updated` with the next revision and the returned ended-session summary before the reply on the same socket. The reply bounds the event check without waiting for a poll tick.

[Delta lock, fixture, exact proof logs and exclusions](../deltas/archive-list.json). No change to the archive format, response fields, restore failure path or publish-update contract.

## Test files

- `crates/pi-coding-agent/tests/server_command.rs` (`support/archive_list.rs` for `06688e713`) — frozen and approved rename/archive/list/unarchive responses, persisted metadata, filtering, database/archive errors, and delete failure response.
- `crates/pi-coding-agent/tests/server_daemon.rs` — restore failure, archive retention and successful restore publication over the real daemon socket.
- `crates/pi-coding-agent/tests/bin/server_worker_lifecycle.rs` — worker rename RPC success, refusal and clear behavior against the pinned command oracle.
- `crates/pi-coding-agent/tests/session_delete.rs` and `repin_session_storage.rs` — frozen tree-deletion and storage behavior.
