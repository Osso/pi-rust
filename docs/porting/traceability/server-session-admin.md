# server-session-admin.ts

Source: `packages/coding-agent/src/cli/server-session-admin.ts` at pin `4d836f6c5`.

## Partial port

| Frozen behavior | Rust mapping | Proof and remaining work |
| --- | --- | --- |
| Rename a worker-owned session through RPC | `cli::server_session_admin::handle_rename_session` | Worker refusal maps to `rename_failed`; successful worker rename still needs process-boundary coverage. |
| Rename an ended session in the control database | `write_session_name` call in `handle_rename_session` | Passing `server_command` test compares the frozen response and persisted name. |
| Archive an ended transcript | `handle_archive_session` and `archive_persisted_session` | Passing `server_command` test compares the frozen response, archive flag, and relocated path. Error-code coverage remains. |
| Delete an ended session tree | `handle_delete_session` and `delete_session_tree` | Passing `server_command` test compares the frozen response, removal, and metadata deletion. Partial-failure coverage remains in the lower-level deletion tests. |

The implementation is partial until the current focused tests and the complete status/error branches pass. Storage and archive formats remain owned by their existing storage modules.

## Tests

- `crates/pi-coding-agent/tests/server_command.rs` — frozen rename/archive/delete responses and persisted metadata checks.
- `crates/pi-coding-agent/tests/session_delete.rs` — frozen session-tree deletion and partial-failure behavior.
- `crates/pi-coding-agent/tests/repin_session_storage.rs` — frozen control-database and archive-storage behavior.
