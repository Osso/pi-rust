# `server-move-target.ts`

Source: `packages/coding-agent/src/cli/server-move-target.ts` at the locked source pin plus assigned move deltas.

| Frozen behavior | Rust mapping | Proof | Remaining |
| --- | --- | --- | --- |
| Probe target folder and active session ID; refuse an active duplicate. | `probe`, `existing_session_path` | `mixed_move` checks that a pre-existing active ID returns `already_exists` without changing either transcript. | Probe protocol errors have no standalone oracle. |
| Folder preparation failures retain the generic mkdir `server_error` or explicit Git `folder_failed` and the frozen message. | `prepare_cwd`, `handle_move_session_receive` | `server_command::move_folder_mkdir_failure_reports_node_server_error`, `server_command::move_worktree_fetches_when_main_repo_path_is_a_file` check the exact reply frames. | — |
| Receive files through begin/chunk/commit/abort, preserving size and ordered offsets. | `begin`, `chunk`, `commit`, `abort` | Reciprocal native/frozen process moves transfer a 1.1 MB transcript and compressed child transcript; the target bytes and metadata are checked. | No injected test covers an incomplete transfer or abort cleanup. |
| Choose a free path, rewrite sub-agent parent paths, and register session metadata and goal data. | `target_path_for`, `map_parent_header`, `register_file` | `mixed_move` checks target transcript bytes, sub-agent header path, and child metadata in both native/frozen pairings. | Goal metadata is not included in the move fixture. |
| Replace archived copies that match arriving IDs and remove their control rows before registering new files. | `remove_archived_copies` | `mixed_move` moves a session back to its source, then checks the stale archived file and metadata row are absent and the returned session is registered. | Stale multi-agent row removal is not asserted. |

## Tests

- `crates/pi-coding-agent/tests/server_remote.rs`
- `crates/pi-coding-agent/tests/server_command.rs`
