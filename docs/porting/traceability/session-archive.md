# session-archive traceability

Frozen source: `packages/coding-agent/extensions/session-archive/src/index.ts` at `4f9e6f8a4` ([lock](../source-lock.json)). Rust: `crates/pi-coding-agent-extensions/src/bundled_extensions/session_archive.rs`. Contract: [spec](../../specs/session-archive.md).

| Source symbol/branch | Rust | Proof |
|---|---|---|
| registrations, descriptions/order, shutdown event | `session_archive_extension`, `register_quit_handler` | `bundled_extensions_commands::session_archive_matches_typescript`: frozen registration differential |
| usage / missing DB / unpersisted checks | `read_current_session_and_notify` | `session_archive_command_branches_match_frozen`: all three commands, all validation modes, exact calls |
| unarchive / already-unarchived | `unarchive_current_session` | same differential + actual metadata assertion |
| running transcript-writing children, singular/plural; nonwriting child allowed | `running_child_agents`, `confirm_delete` | current-pin command differential with one/two writers and pathless child |
| delete declined/confirmed, confirmation title/body, shutdown request | `execute_session_command`, `confirm_delete` | same differential, real deletion and metadata absence on quit |
| deferred archive after final write, compressed file and relocated metadata | `run_quit_action` | archive test appends after command, then verifies archived transcript contains final text |
| quit-only, consume once, nonquit clears pending action | `register_quit_handler` | repeated quit; reload then quit preserves transcript |
| quit-time transcript closure before deletion | runtime `closeTranscript` callback; `run_quit_action` requires and awaits it before `delete_session_tree` | `session_archive_delete_waits_for_transcript_close_before_deleting` blocks closure and checks file state (1/1, `transcript-close-order-green.log`); `delete_without_close_callback_keeps_the_transcript` checks the frozen error and preservation (1/1, `transcript-close-missing-callback-test.log`). |
| wrapped errors emitted to stderr after stopped UI | `run_quit_action`, shutdown handler | `session_archive_shutdown_errors_match_frozen_stderr`: subprocess captures exact frozen/native archive and delete failure text |

## Re-pin delta: 258073c32

The old refusal-and-warning path for active transcript-writing children is removed. `/delete` now includes the active-child count in the confirmation. On acceptance it emits `agents:close-all` with the current session ID and `closed by /delete`; an unclaimed request reports that the agents runtime is unavailable, and a nonempty response reports the remaining display names. Both cases leave the session intact and do not request shutdown. An empty response schedules the quit-time delete, which still requires and awaits `closeTranscript` before removing files.

Current-pin behavioral proof: `session_archive_delete_closes_transcript_child_before_quit` compares the exact event request, confirmation and eventual deletion with the TypeScript oracle; `session_archive_keeps_session_when_closed_children_still_run` compares the nonempty response and refusal. `session_archive_command_branches_match_frozen` covers the unclaimed event case. The focused target passed 7/7 tests. The native agents-core listener closes a persisted idle child in `agents_core_runtime::close_all_agents_event_claim_closes_idle_transcript_child` (1/1).

## Re-pin delta: e731bb033

VERIFIED: source commit `4440a58bf` adds `existsSync` to the shared current-session validation. A session path assigned before the first message does not count as persisted until its transcript file exists. `/archive`, `/delete`, and `/unarchive` must each warn `The current session is not persisted.` and stop before command-specific work. The source test covers `/archive` before the first message. Rust regression test `session_archive_requires_transcript_file_before_handling_commands` passes 1/1 for all three commands.

Initial registration differential RED; ten command-target tests GREEN at `d6b4bed5` (one subprocess entry point). Quit-gate inversion mutant killed by file-state assertion. No immediate metadata-only archival remains. [Deletion trace](session-delete.md), [storage trace](session-archive-storage.md), [proof limits](../session-archive-history-proof.md).
