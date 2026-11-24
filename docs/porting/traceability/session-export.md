# session-export.ts traceability

Frozen source: `packages/coding-agent/src/core/session-export.ts` at `258073c32` (new in `9be956023`). Rust: `crates/pi-coding-agent-storage/src/core/session_export.rs`. Public caller: `AgentSession::export_to_jsonl`.

| Source branch | Rust mapping | Proof |
|---|---|---|
| Explicit output path resolved against `getCwd()` | `resolve_path(..., session.get_cwd(), ...)` | `exports_reopened_compacted_branch_with_linear_parents`, bidirectional frozen export |
| Missing output path uses timestamped name in cwd | default-name branch in `export_session_to_jsonl` | `default_export_path_is_resolved_against_the_session_cwd` |
| Missing parent directory created; Node mkdir/open/write errors retained | `ensure_export_directory`, `write_export_file`, shared Node error authorities | `jsonl_export_directory_target_preserves_frozen_native_error` passes for directory output, file parent and intermediate non-directory |
| Fresh header: type/version/id/timestamp/cwd | `SessionHeader::new` | focused export and source/native header comparison; only wall-clock timestamp is normalized |
| Persisted file entries loaded before memory; memory fills missing IDs | `read_full_branch` `IndexMap` | reopened compacted fixture exports ancestors absent from the loaded slice |
| Leaf ancestry only; abandoned branches excluded | `get_leaf_id` parent walk | exact exported ID/parent chain and frozen readback |
| Parent cycle throws `Session branch has a parent cycle at entry <id>` | `HashSet` cycle guard | `export_rejects_parent_cycles_without_writing_output` rewrites a valid opened file into a cycle and proves no output |
| Linear parent re-chain and final LF | object `parentId` overwrite plus `lines.join("\\n") + "\\n"` | exact non-header JSONL lines match frozen; source opens native output and returns all five history entries |
| Lossless JSON values and key order | shared `to_value`/`stringify_lossless` | `jsonl_export_preserves_javascript_value_bytes`; current-pin `agent_session_multi_turn_matches_typescript` |

## Proof (2026-11-24)

- `cargo test -p pi-coding-agent --test suite_session_1 session_export::` — 4 passed (`/tmp/pi-rust-repin2/storage6/session-export-green.log`).
- `cargo test -p pi-coding-agent --test agent_session jsonl_export` — 2 passed (`agent-session-export-green.log`).
- `cargo test -p pi-coding-agent --test differential_agent_session agent_session_multi_turn_matches_typescript -- --exact` — 1 passed (`agent-session-export-differential.log`).

The reciprocal fixture compares frozen output with native output byte-for-byte after the header line, compares every header field except the independently sampled wall-clock timestamp, loads frozen output through the native reader, and opens native output through frozen `SessionManager`/history traversal. The source transcript is never rewritten.

## Gaps

Exceptional OS write faults and platform-specific path behavior follow existing repository exclusions. No fallback path or new dependency was added.
