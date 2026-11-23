# Session history search

`search_current_session_history` searches the persisted active branch for the current session. Child agents also receive `search_parent_session_history`, which searches their direct parent session. The pinned TypeScript source is `packages/coding-agent/src/core/tools/search-current-session-history.ts`.

## What it must do

### Search sources and matches
- [ ] Search only the active branch of the current session or the direct parent's persisted session.
- [ ] Require a persisted current session. Require child identity and a persisted parent session for parent search.
- [ ] Match user/assistant text, non-search tool names and arguments, non-search tool results, bash command/output, custom-message content, and summary text. Exclude thinking, signatures, images, and calls/results from either history-search tool.
- [ ] Return full matched entries and optional neighboring searchable entries. Apply time bounds before selecting neighbors.
- [ ] Return current-session `compacted` flags. Omit `compacted` for parent entries because the child runtime does not know the parent's context set.

### Bounds, limits, and cursors
- [ ] Trim the literal query and search case-insensitively. Reject an empty query.
- [ ] Accept inclusive ISO timestamps with a timezone as `since` and/or `until`; reject invalid timestamps and reversed ranges.
- [ ] Keep unbounded results chronological. Return bounded results newest first.
- [ ] Default `limit` to 20 and cap direct execution at 50. Reject non-positive, fractional, or unsafe integer limits.
- [ ] Keep unbounded offset cursors. Scope bounded cursors to the normalized query and parsed time bounds; reject mismatched cursors and keep continuation stable when new matches are appended.

### Output and tool metadata
- [ ] Report the trimmed query, total and returned match counts, entries, and an optional next cursor.
- [ ] Use the current-session or parent-session no-match message for its source.
- [ ] Expose the shared schema and source-specific names, descriptions, guidance, parallel execution mode, and renderer labels.

## How it works

- [Session history storage integration](../porting/traceability/session-storage-integration.md)
- [Session archive proof limits](../porting/session-archive-history-proof.md)
- [Current-pin traceability](../porting/traceability/search-current-session-history.md)

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/search_current_session_history.rs` — shared search behavior, current and parent tool definitions, filtering, pagination, and rendering.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/session_factories.rs` — registers parent search for child sessions.
- `crates/pi-coding-agent/tests/search_current_session_history_tool.rs` — native behavior tests for bounds, cursors, sources, and errors.
- `crates/pi-coding-agent/tests/differential_session_tools.rs` — current-pin search and numeric differentials.
- `crates/pi-coding-agent/tests/support/tool_context.rs` — test context with a parent persistence target.
- `crates/pi-coding-agent/tests/agents_core_session_factories.rs` — child-tool registration differential.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/search_current_session_history_tool.rs`
- `crates/pi-coding-agent/tests/differential_session_tools.rs`
- `crates/pi-coding-agent/tests/agents_core_session_factories.rs`
- `crates/pi-coding-agent-tools/src/core/tools/search_current_session_history.rs` unit tests
- Pinned source test: `packages/coding-agent/test/search-session-history-date-bounds.test.ts`

## Known gaps (current cycle)

- [ ] Run focused native and current-pin tests for bounded search, parent search, and child registration; then record proof in traceability and coverage.

## Out of scope

- Other sessions are not searchable through either tool.
- Other `agents-core/src/child-tools.ts` additions remain with the extensions lane; this slice registers only parent-session search.
- Locale-specific `toLocaleLowerCase` parity remains a pre-existing compatibility boundary; this slice preserves Rust's existing Unicode lowercase behavior.
- `channel_post` and Supervisor question tools are separate tools-lane rows.
