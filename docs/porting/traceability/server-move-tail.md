# `server-move-tail.ts`

Source: `packages/coding-agent/src/cli/server-move-tail.ts` at the locked source pin plus assigned move deltas.

| Frozen behavior | Rust mapping | Proof | Remaining |
| --- | --- | --- | --- |
| Find the latest compaction on the current parent chain and retain the branch from `firstKeptEntryId` through the leaf. | `find_compaction_tail`, `branch_to_leaf` | `server_move_tail::compaction_tail_keeps_current_branch_and_links_it_to_older_history` checks retained IDs and parent links. `mixed_tail_move` checks the same behavior across native/frozen transfer (verification pending). | Missing or malformed parent graphs have no separate test. |
| Write the source header, an `older_history` root, and the retained entries to a new transcript. | `write_compaction_tail`, `root_entry`, `new_root_id` | Unit and mixed-process tests inspect entry order, root fields, summary, kept branch, and omission of old content. | Random-root collision behavior is not tested. |
| Return no tail when the current branch has no compaction. | `find_compaction_tail` | `server_move_tail::compaction_tail_is_absent_when_the_current_branch_has_no_compaction` and the large-session `no_compaction` move test. | None for ordinary valid transcripts. |

## Tests

- `crates/pi-coding-agent/tests/server_move_tail.rs`
- `crates/pi-coding-agent/tests/server_remote.rs`
