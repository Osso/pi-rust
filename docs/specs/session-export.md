# Session JSONL export

Frozen `packages/coding-agent/src/core/session-export.ts` at `258073c32` exports the complete active branch, including ancestors omitted from a reopened compacted session's loaded slice. [Proof](../porting/traceability/session-export.md).

## What it must do

- [x] Resolve an explicit output path against the session cwd. Without one, create `session-<ISO timestamp>.jsonl` in that cwd, replacing `:` and `.` in the timestamp with `-`.
- [x] Create missing parent directories and preserve Node filesystem error constructors and properties on failure.
- [x] Write a fresh session header with the current version, session ID, export timestamp and session cwd.
- [x] Build the leaf ancestry from persisted entries plus in-memory entries not present on disk. Persisted duplicates win, inactive branches are omitted, and a parent cycle fails explicitly before output is written.
- [x] Re-chain exported entries to `parentId: null` followed by each preceding entry ID, preserve entry JSON values/order, and terminate the JSONL with one LF.
- [x] Leave the source transcript, archive state and runtime messages unchanged.
- [x] HTML export (live, reopened, `--export` from file) embeds every persisted entry plus unsaved in-memory entries through the same loader, including history omitted from a reopened compacted session's loaded slice (QA r143 F1, `export_html::reopened_compacted_session_exports_all_persisted_entries`).
- [x] Refuse an output that is the session file itself (same path, hard link or symlink) with `Cannot export to the session file itself: <path>`, before writing anything (`session_export::export_refuses_to_overwrite_the_session_file`).

## How it works

- [Export traceability](../porting/traceability/session-export.md).
- `AgentSession::export_to_jsonl` delegates to the storage module under the session-manager lock.

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/session_export.rs` — path resolution, full-branch assembly and JSONL publication.
- `crates/pi-coding-agent-core/src/core/agent_session/state_access.rs` — public `AgentSession::export_to_jsonl` caller.
- `crates/pi-coding-agent/src/lib.rs` — root re-export.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/session_export.rs` — reopened compaction, default path and cycle rejection.
- `crates/pi-coding-agent/tests/agent_session.rs` — JavaScript value bytes and exact filesystem errors.

## Known gaps (current cycle)

No open realistic-input export item. Exceptional OS write faults follow the repository parity exclusions.

## Out of scope

HTML rendering (other than the persisted-entries rule above), archive publication and mutable session-manager acceptance are separate contracts.
