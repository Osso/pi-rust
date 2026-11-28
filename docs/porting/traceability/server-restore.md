# Server-owned session restoration

Source: `packages/coding-agent/src/cli/server-restore.ts`, common pin `293fea626` (`194742613`, `47edaf1ed`; restore race fix `30241e444` in `server-command.ts`). Rust: `crates/pi-coding-agent/src/cli/server_restore.rs` and the command/daemon integration.

| Source branch | Rust mapping and evidence |
| --- | --- |
| `ownedSessionsPath`, `isOwnedSession`, `readOwnedSessions` | Resolve agent directory; require a JSON array of objects with string `sessionId` and `cwd`; missing file is empty, invalid content warns and is empty, other I/O failures are errors. `owned_session_file_round_trips_between_rust_and_frozen_source`. |
| `writeOwnedSessions`, `rememberOwnedSession`, `forgetOwnedSession` | Synchronous serialized updates; replace via `.tmp` in mode `0600`; two-space pretty JSON plus LF, preserving existing valid records and order; remove matching IDs, append newest, and skip a missing-ID write. `owned_session_file_round_trips_between_rust_and_frozen_source` exchanges Rust-written and frozen-written files. |
| Daemon restore and worker ownership | On worker registration remember session and cwd; on normal exit or explicit stop forget; on signal/crash retain. Reopen saved sessions in order; skip already-managed sessions and do not forget a session that a client reopened. Missing path/live writer failures warn and remove the entry. Worker startup/restore integration is in `server_command_handlers.rs` and `server_daemon.rs`. |

Gap: Node/libuv OS failures and cross-producer timer scheduling follow the approved runtime gap. The source assigns ownership before writing the file, so an I/O failure after assignment can leave an unremembered worker until exit (not a normal persistence path).

**VERIFIED:** `owned_session_file_round_trips_between_rust_and_frozen_source`, `daemon_reopens_owned_sessions_and_does_not_restore_explicitly_stopped_sessions`, and `daemon_sigterm_preserves_running_pyrun_and_reopens_interrupted_session` pass against the current pin/runtime. The reserved-client test exercises the restore skip and missing-directory forget branches.
