# Session move

`move_session` moves an idle session between `pi server` machines through the hub. This spec tracks the user-visible command, files, metadata, folder handling, and transfer protocol. See the [session-move traceability](../porting/traceability/server-move-source.md) and [session archive contract](session-archive.md).

## What it must do

### Transport
- [x] Run on the session's machine and send transcripts to the target through the hub link.
- [x] Accept target receive steps only through the hub-link request path.
- [ ] Transfer large files in 1 MiB chunks, with an acknowledgement before the next chunk.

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
- [x] Refuse a large session without a compaction with `no_compaction`.

### Folder and dry run
- [x] Use an existing target folder without changing it when both machines share the folder path.
- [x] Create a missing non-repository folder and report that it is empty.
- [x] Refuse dirty repositories and local commits that are not on `origin/<branch>` with `unpublished_changes`.
- [x] Clone a clean repository or its worktree at the same path and branch on the target.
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

- `crates/pi-coding-agent/tests/server_remote.rs` — includes `a_running_turn_is_not_moved`, `a_compacting_session_is_not_moved` and `sub_agents_background_jobs_and_external_writers_block_a_move`, each on a native and a frozen hub with exact `not_idle` reasons.
- `crates/pi-coding-agent/tests/server_move_folder.rs`
- `crates/pi-coding-agent/tests/server_move_tail.rs`

## Known gaps (current cycle)

- [ ] Tests do not yet assert the exact 1 MiB chunk acknowledgement boundary or incomplete-transfer cleanup.
- [ ] The move transfers transcript files and session metadata, but it does not transfer multi-agent records or mailbox state.
- [ ] Temporary files can remain on the target if the source stops during a transfer.

## Out of scope

- Moving a running session. Only idle sessions may move.
- Copying uncommitted repository changes. The move refuses these changes to avoid data loss.
