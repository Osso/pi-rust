# `server-move-tail.ts`

Source: `packages/coding-agent/src/cli/server-move-tail.ts` at the locked source pin plus assigned move deltas.

| Frozen behavior | Rust mapping | Proof | Remaining |
| --- | --- | --- | --- |
| Find the latest compaction on the current parent chain and retain the branch from `firstKeptEntryId` through the leaf. | `find_compaction_tail`, `branch_to_leaf` | `server_move_tail::compaction_tail_keeps_current_branch_and_links_it_to_older_history` checks retained IDs and parent links. `mixed_tail_move` checks the same behavior across native/frozen transfer. | Missing or malformed parent graphs have no separate test. |
| Write the source header, an `older_history` root, and the retained entries to a new transcript. | `write_compaction_tail`, `root_entry`, `new_root_id` | Unit and mixed-process tests inspect entry order, root fields, summary, kept branch, and omission of old content. | Random-root collision behavior is not tested. |
| Return no tail when the current branch has no compaction. | `find_compaction_tail` | `server_move_tail::compaction_tail_is_absent_when_the_current_branch_has_no_compaction` and the large-session `no_compaction` move test. | None for ordinary valid transcripts. |
| Read one LF-delimited record at a time. Keep only the branch index during planning and the retained lines during tail output. Do not block other server requests. | `scan_transcript_entries`, `find_compaction_tail`, `write_compaction_tail`; source calls both passes through `run_tail_io` | `server_remote::dry_run_scans_large_transcript_without_blocking_machine_list` keeps a large input open until a second client gets its machine list, then checks the dry-run plan. The old implementation timed out. Memory retention was checked by code audit. | No peak-memory measurement. |
| Report transcript read/decode and tail file open/write errors using the Node error message. | Shared transcript error helpers and `write_tail_file` | Direct I/O boundary audit against the frozen stream and `writeFile`. | No separate tail I/O fault injection. |

## Tests

- `crates/pi-coding-agent/tests/server_move_tail.rs`
- `crates/pi-coding-agent/tests/server_remote.rs`
