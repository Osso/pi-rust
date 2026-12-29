# Session move

`move_session` moves an idle session between `pi server` machines through the hub. This spec tracks the user-visible command, files, metadata, folder handling, and transfer protocol. See the [session-move traceability](../porting/traceability/server-move-source.md) and [session archive contract](session-archive.md).

## What it must do

### Transport
- [x] Run on the session's machine and send transcripts to the target through the hub link.
- [x] Accept target receive steps only through the hub-link request path.
- [x] Transfer large files in 1 MiB chunks, with an acknowledgement before the next chunk.
- [x] Reject a chunk with a wrong offset without changing its partial file. An incomplete commit and an abort discard the partial files and close the transfer.

### Eligibility
- [x] Refuse a session with a running turn with `not_idle` and leave it on its source machine.
- [x] Refuse a session that is compacting with `not_idle` and leave it on its source machine.
- [x] Refuse running sub-agents, background jobs, and sessions open in an external pi process with `not_idle` and a useful reason.
- [x] Stop an idle server-owned worker before the move.
- [x] Refuse an active target copy with `already_exists`.

### Copy and registration
- [x] Keep the session ID and metadata, transfer its transcript, and register it on the target.
- [x] Transfer sub-agent transcripts and update their parent paths.
- [x] Archive the source transcript after the target commits, and report the source and target paths.
- [x] When moving back, remove stale archived copies and their control rows before registering the incoming files.

### Large sessions
- [x] Above the full-copy byte limit, send a new transcript with an `older_history` root and the current branch from the latest compaction.
- [x] Send the sub-agent transcripts unchanged with the new main transcript. (2026-12-29)
- [x] Keep every archived copy on the receiving machine when the arriving transcript has an `older_history` root, because such an archive can be the only full transcript. (2026-12-29)
- [x] Refuse a large session without a compaction with `no_compaction`.

### Folder and dry run
- [x] Use an existing target folder without changing it when both machines share the folder path.
- [x] Create a missing non-repository folder and report that it is empty.
- [x] Refuse dirty repositories and local commits that are not on `origin/<branch>` with `unpublished_changes`.
- [x] Clone a clean, published ordinary checkout at the same path and branch on the target.
- [ ] If the target folder is missing and the linked checkout passes the origin, branch and publication checks, refuse reconstruction with `unsupported_worktree`.
- [ ] Reject a legacy `worktree` plan with `unsupported_worktree` before creating either folder.
- [x] With `dryRun: true`, perform the checks and return the plan without changing files or stopping the worker.

## How it works

- [Session move source trace](../porting/traceability/server-move-source.md)
- [Session move target trace](../porting/traceability/server-move-target.md)
- [Session archive](session-archive.md)

## Implementation inventory

- `crates/pi-coding-agent/src/cli/server_command_handlers.rs` — dispatches move commands.
- `crates/pi-coding-agent/src/cli/server_hub_requests.rs` — routes requests through the hub link.
- `crates/pi-coding-agent/src/cli/server_move_source.rs` — checks eligibility, plans, streams, and archives the source session.
- `crates/pi-coding-agent/src/cli/server_move_target.rs` — receives, rewrites, registers, and replaces archived copies.
- `crates/pi-coding-agent/src/cli/server_move_folder.rs` — plans and prepares the target folder.
- `crates/pi-coding-agent/src/cli/server_move_tail.rs` — writes a transcript from the latest compaction.
- `crates/pi-coding-agent/src/cli/server_daemon.rs`, `server_spoke_link.rs`, and `server_worker.rs` — route link frames and stop moved workers.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/server_remote/move_eligibility.rs` — `a_running_turn_is_not_moved`, `a_compacting_session_is_not_moved` and `sub_agents_background_jobs_and_external_writers_block_a_move` exercise real hub and spoke daemons, verify `not_idle` reasons, and check the source transcript remains and the target has no session.
- `crates/pi-coding-agent/tests/server_command/move_session.rs` — `move_streams_one_mebibyte_chunks_one_acknowledgement_at_a_time` records the source frames (chunks of 1 048 576, 1 048 576 and 12 346 bytes at contiguous offsets, never two target requests in flight); `move_receive_discards_partial_files_on_incomplete_commit_and_abort` asserts native protocol results and partial-file contents and cleanup.
- `crates/pi-coding-agent/tests/server_command/move_session.rs` — `move_refuses_legacy_worktree_plan_without_creating_a_folder` checks the error and verifies that neither target folder exists.
- `crates/pi-coding-agent/tests/server_command/move_session.rs` — `compacted_move_sends_sub_agents_and_its_return_keeps_the_full_archive` moves a compacted session with a sub-agent and sends the recorded transfer back.
- `crates/pi-coding-agent/tests/server_move_folder.rs` — `clean_repository_is_cloned_but_linked_worktree_is_refused` checks the cloned branch and contents and the refusal to recreate a linked worktree.
- `crates/pi-coding-agent/tests/server_move_tail.rs`

## Frozen behaviour kept

- The move transfers transcript files and session metadata, not multi-agent records or mailbox state (frozen `server-move-source.ts` has no such step).
- The target keeps open transfers only in memory. When the source stops before `commit` or `abort`, or the target daemon restarts, the `.move-temp-<transferId>` files stay on the target (frozen `server-move-target.ts` has no sweep). Changing this needs approval.

## Out of scope

- Moving a running session. Only idle sessions may move.
- Copying uncommitted repository changes. The move refuses these changes to avoid data loss.
