# `server-move-source.ts`

Source: `packages/coding-agent/src/cli/server-move-source.ts` at the locked source pin plus assigned move deltas.

| Frozen behavior | Rust mapping | Proof | Remaining |
| --- | --- | --- | --- |
| Validate the source ID, target host, session, and working folder. | `parse_move_request`, `find_session` | Mixed native/frozen process tests exercise valid local and remote source selection. | Invalid-field errors have no dedicated frozen command comparison. |
| Refuse active turns, compaction, external terminal writers, running sub-agents, and background jobs; stop an idle owned worker. | `assert_idle`, `execute_move` | `a_running_turn_is_not_moved` checks turn refusal in both native/frozen hub directions. `mixed_move` resumes an idle worker and verifies its session moves. | Compaction-state, terminal-writer, sub-agent, and background-job refusals have no dedicated behavioral tests. |
| A rejected worker `get_state` RPC (including its 30-second timeout) reports `server_error`, not `move_failed`. | `assert_idle` | `server_command::move_unresponsive_worker_reports_server_error` sends a real worker request and checks its timeout refusal before any target call. | — |
| Collect the main transcript and descendants, select full or compaction-tail transfer by total bytes, and return a side-effect-free dry-run plan. | `collect_files`, `plan_move`, `require_tail`, `execute_move` | `mixed_move` transfers a transcript larger than 1 MiB and checks dry-run does not archive it. `mixed_tail_move` lowers the limit and verifies tail selection; an uncompacted large transcript returns `no_compaction`. | Exact `bytes` response and dry-run folder-plan matrix have no separate oracle. |
| Report decimal MB with JavaScript `toFixed(1)` in the `no_compaction` refusal. | `megabytes`, `require_tail` | `server_command::move_large_uncompacted_session_rounds_megabytes_like_javascript` checks an uncompacted 50,250,000-byte transcript reports `50.3 MB` over `50.0 MB`. | — |
| Stream acknowledged chunks through the hub, then archive the source only after target commit. | `send_file`, `transfer`, `move_files`, `execute_move` | Reciprocal native/frozen process tests compare transcript bytes, source archive, target metadata, and sub-agent parent paths. A move back tests removal of the stale archived target copy and its control row. | Exact per-chunk framing and failed-transfer cleanup have no direct fault-injection test. |
| Report local transcript stat/open/read and tail I/O failures as `server_error`. Preserve a refusal from the target, with its host ID before the message. | `moved_file`, `send_file`, `run_tail_io`, `write_tail_transfer_file`, `target_call` | Direct I/O boundary audit; `server_remote::move_unwritable_target_reports_node_open_error` checks the forwarded code, host, syscall, and temporary path. | File-handle reads omit the path when Node does. Shared [archive publication gaps](session-archive-storage.md) are separate. |
| Report target, source archive, folder action, and tail-history fields. | `execute_move` | Mixed native/frozen process tests inspect target and archive paths, folder action/message, and older-history data. | Full response key-order comparison is not isolated from the real link test. |

## Tests

- `crates/pi-coding-agent/tests/server_remote.rs`
- `crates/pi-coding-agent/tests/server_command.rs`
- `crates/pi-coding-agent/tests/server_move_tail.rs`
- `crates/pi-coding-agent/tests/server_move_folder.rs`
