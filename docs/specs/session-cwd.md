# Session cwd

Recover a session whose stored working directory no longer exists. [Branch matrix and proof](../porting/traceability/session-cwd.md).

## What it must do

### Lookup and errors

- [x] Find the nearest existing directory, following directory symlinks but rejecting regular files as candidates; ignore only ENOENT/ENOTDIR during ascent.
- [x] Propagate other stat failures with exact Node error class, UTF-16 message and native properties.
- [x] Preserve `MissingSessionCwdError` name, UTF-16 message, issue fields and original native error type/source through CallbackError.
- [x] Format errors/prompts with empty-string truthiness and exact UTF-16.

### Reopen and resume

- [x] Main `--session` opens another project's original session without prompting or forking; archived selection restores through the control DB before open.
- [x] `--session <id|prefix>` falls back to archived sessions after plain local and global matches, then restores the selected archive before open (Supervisor-approved 2026-12-07). `--fork <id|prefix>` uses the same lookup and copies an archived match without restoring it (`main_process::session_id_prefix_opens_and_restores_an_archived_session`, `main_process::fork_by_id_prefix_copies_an_archived_session_without_restoring_it`).
- [x] Bare compressed transcript names count as paths even when absent. Native main regressions assert both boundaries.

- [x] Reject absent/empty session-file names before reopen I/O; open with the explicit control DB, preserve the selected cwd even when indexed cwd differs, preserve the optional session directory and persist the selected cwd. [Approved delta](../porting/deltas/reopen-session-cwd.json).

- [x] Skip recovery for absent/empty session-file names and empty/existing stored cwd values before examining the fallback.
- [x] A stored cwd that exists but is not a directory (for example replaced by a regular file) is missing and goes through the same recovery as a deleted cwd. Test: `session_cwd::treats_a_saved_cwd_replaced_by_a_file_as_missing`.
- [x] Resume prompts use the caught MissingSessionCwdError issue, even if the session file changes before the catch; never reopen the file to reconstruct the error.

## How it works

- [Session cwd traceability](../porting/traceability/session-cwd.md)
- [SessionManager option-truthiness audit](../porting/traceability/session-manager.md#common-pin-truthiness-audit-2026-10-23)

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/session_cwd.rs` — lookup, native errors, formatting and reopen.
- `crates/pi-coding-agent-storage/src/core/session_manager.rs` — delegated constructor/listing truthiness and cwd authority.
- `crates/pi-coding-agent/src/main_runner.rs`, `crates/pi-coding-agent-core/src/core/agent_session_runtime.rs`, `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs` — fallible callers and resume dispatch.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/session_cwd.rs` — real filesystem and metadata boundaries.
- `crates/pi-coding-agent/tests/support/runtime_reopen_cwd.rs` — conflicting indexed cwd, selected cwd and explicit DB.
- `crates/pi-coding-agent/tests/session_cwd.rs::cwd_recovery_skips_empty_or_existing_inputs_before_fallback_stat`: absent/empty session file, empty/existing cwd with an invalid fallback.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests.rs::gap_interactive_resume_uses_caught_cwd_issue_after_transcript_changes`: rewrites the transcript after the switch rejects but before delivery, checks the original confirmation text and verifies cancellation leaves the outgoing session unchanged.

## Known gaps (current cycle)

- [x] Recorded gap (OS fault shape, parity bar 2026-10-25): the fixed-point “No existing directory found” guard has source-correspondence proof only: a normal POSIX root/current-directory inode is a directory, so the branch cannot be reproduced with the real filesystem fixtures. No fake filesystem seam was added.

## Out of scope

Before-run/after-turn recovery lifecycle hooks remain in the [runtime re-port](agent-session-runtime.md). Invalid JavaScript runtime input types and approved platform gaps follow [project rules](../../AGENTS.md).
