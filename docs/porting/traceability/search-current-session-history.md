# Current session history search traceability

Frozen source: `packages/coding-agent/src/core/tools/search-current-session-history.ts` at `4f9e6f8a4` ([lock](../source-lock.json)). Rust: `crates/pi-coding-agent-tools/src/core/tools/search_current_session_history.rs`. Contract: [spec](../../specs/search-current-session-history.md).

The frozen-source comparisons below are historical, not current verification requirements. See the page-read and snapshot notes for current behavior.

| Source symbol/branch | Rust | Proof |
|---|---|---|
| schema, description, label/name, snippet/guidelines, parallel mode | `parameters`, constants, definition | frozen `history:definition` exact JSON differential |
| `collectArgumentTexts`: keys, nested arrays, string/number/bool/null | `any_argument_text`, `scalar_matches`; `js_number_to_string` for finite numbers, `stringify_lossless` for booleans, null and overflow | nested key/value/scalar fixtures; reopened-session numeric queries and `search_current_session_history_live_numbers_differential` prove `1.0` exclusion / `0.000001` inclusion / `1e-6` exclusion against frozen |
| `collectSearchTexts`, text/tool name/arguments, thinking/signature/image omission | `content_matches` | assistant/tool fixtures, hidden thinking/signature no-match fixtures; image exclusion inspected |
| `collectMessageSearchTexts`: nonself tool results, bash command/output, inline summaries | `message_matches` | result, bash command/output and compactionSummary fixtures |
| own tool calls/results excluded from matching | `is_history_search_tool` in `content_matches` and `message_matches` | self-traffic no-match fixture, context retains full original content |
| `searchableEntry`: message/custom message/compaction/branch summary (frozen `search-current-session-history.ts:93-118`) | `searchable_entry` borrows fields through `SessionEntry::object`; `SearchableEntry::result_fields` builds selected output | exact result JSON for each entry family; `repin_session_storage::persisted_history_tool_recovers_source_compacted_ancestor` (RED `lossless-targets-a600f578.log`: totalMatches 0 because raw records were skipped; GREEN `search-history-green.log`) |
| cursor, chronological page, neighboring context/compacted flag | existing execute pipeline | two real deployment matches plus summary; pages 1/2; limit, context, huge/leading-zero/invalid cursors |
| persisted guard / trimmed empty query / no match / inactive branch | execute guards and history reader | eight behavioral tests + differential empty-query/no-match |
| `renderCall`, `renderResult` | retained renderers | inspected against frozen; prior renderer differential is historical, not rerun as fresh pin proof |

Assistant match reproduced RED before production edits. `differential_session_tools::search_current_session_history_tool_differential` now GREEN with 25 query cases and registration comparison; eight native behavior tests GREEN at `3d4e6a32`. Own-tool-call-inclusion mutant killed by self-traffic mismatch. Old user-only contract/test retired. [History storage](session-storage-integration.md), [proof limits](../session-archive-history-proof.md).

Verifier corrections at `9bb38edf`: 30 reopened-session queries plus three live-manager numeric queries pass frozen differential. Numeric-format mutant killed by live `1.0` false positive; fixed-point false negative reproduced RED independently. Four-target evidence: [updated proof](../session-archive-history-proof.md#verifier-corrections-2026-10-21).

## Q18 native metadata checkpoint

Search-entry IDs/timestamps/type tags, context-ID sets and pagination cursor strings now use `JsString`. Cursor text deserializes losslessly, is explicitly rejected unless its UTF-16 units are ASCII digits, then crosses the numeric-offset boundary through the native number parser. Native history errors propagate through `SessionManagerError::message`; call rendering no longer formats native theme text with scalar `format!`.

`js_value_tests::raw_cursor_reaches_explicit_numeric_validation_without_json_narrowing` passes in `cargo test -p pi-coding-agent-tools --lib search_current_session_history`.

Typed Rust input exclusions remain explicit in [compatibility spec](../../specs/compatibility.md). Lowercasing remains inherited Unicode default mapping; no new locale waiver is claimed. Native generic serde UTF-16 representation edges are not expanded by this lane.

## Re-pin delta: `4f9e6f8a4` → `258073c32`

The old proof above describes the `4f9e6f8a4` contract. It does not establish the new time-bound or parent-session behavior.

| Pinned source delta | Rust mapping | Required proof |
|---|---|---|
| `since`/`until`, named `MAX_LIMIT`, revised cursor description | `SearchCurrentSessionHistoryParams`, `parameters`, `parse_search_options` | Current-pin differential for inclusive bounds, invalid dates/ranges, fractional and capped limits; native bounds tests. |
| `parseTimeBound`, `isWithinBounds`, bounded ordering | `parse_time_bound`, `is_within_bounds`, `execute_search` | Current-pin differential and native tests for UTC offsets, inclusive bounds, newest-first bounded output, chronological unbounded output, and bounded neighbors. |
| `cursorScope` and bounded cursor parsing/rebasing | `cursor_scope`, `parse_cursor`, `encode_bounded_cursor` | Current-pin cursor differential for scope mismatch, equivalent time-zone bounds, page continuation, and an appended match; native page tests. |
| Calls/results from both history-search tools are excluded from matching | `is_history_search_tool`, `content_matches`, `message_matches` | Current-pin self-traffic query cases for current and parent tools. |
| `HistorySource`, parent file traversal, optional `compacted` | `HistorySearchSource`, `HistorySession::Parent`, `SessionHistorySearchEntry.compacted` | Native parent-source tests and pinned `search-session-history-date-bounds.test.ts`; output must omit `compacted` for parent entries. |
| `createSearchParentSessionHistoryToolDefinition` and child default registration | parent factory in this module; registration in `session_factories.rs` | Exact metadata test; spawned/attached registrations for explore/browser; `factory_options_match_frozen_parent_registry_tools_and_settings` compares the merged parent-registry tools/settings. |

## Current-pin proof results

- VERIFIED: `search-session-history-date-bounds.test.ts` passes all 11 pinned-source tests.
- VERIFIED: `suite_session_1::search_current_session_history_tool` passes 16 native tests, including active-parent-branch selection, omitted parent `compacted`, append-stable pagination, bounds, limits, and error cases.
- VERIFIED: `differential_session_tools::search_current_session_history*` passes 3 current-pin differentials, including `since`/`until`, cursor continuation after an appended match, fractional/unsafe limits, both tools' self-traffic exclusion, and existing live-number cases.
- VERIFIED: `pi-coding-agent-tools` history-search unit tests pass 4 cases; parent definition metadata and parent call display are included.
- VERIFIED: spawned and attached child factories register `search_parent_session_history` for explore and browser agents; the browser `read` registration remains present. Direct execution of pinned `createChildTools` at `258073c32` returns `['end_turn', 'search_parent_session_history']` for explore and adds `read` for browser.
- VERIFIED: the focused browser read boundary test passes after selecting the `read` definition by name.
- VERIFIED: `agents_core_session_factories::factory_options_match_frozen_parent_registry_tools_and_settings` passes 1/1 after the merged child-tool registration; the full factory target passes 25/25. The separate `spawned_and_attached_children_register_parent_history_search` test covers both session factories and both explore/browser profiles.

Do not treat earlier `4f9e6f8a4` history-search evidence as proof for this delta.

## Runtime progress at `0da55c1d3`

The frozen tools await transcript I/O. Both Rust history tools now run the reverse scan and search on the blocking pool. Current-session search captures its snapshot before the handoff. `blocking_session_scans::history_scan_allows_runtime_progress` blocks opening a compacted transcript with a Linux file lease. It checks that another task on the same runtime can release the reader before the tool returns the compacted match.

## Streaming search (2026-12-03)

A child's `search_parent_session_history` over a 434 MB parent transcript grew one worker to 11 GB and triggered a host OOM kill. The December 3 implementation made two streaming passes: the first keeps only each in-bounds entry's ID and match flag; the second re-reads history and keeps only the page entries and their context neighbors. Entries without an ID are retained from the first pass. If a selected ID disappears between passes, the tool fails explicitly instead of returning a partial page. Results, ordering and cursors are unchanged; all 17 native and 43 session-tool differential tests pass. `parent_search_streams_a_large_transcript_without_loading_it` searches a 128 MiB parent transcript: peak RSS growth was 1,248,652 KiB before the change and is below the 64 MiB limit after it.

## Page reads (2026-12-12)

Each request indexes the search order during a single reverse walk. The page reader returns `Cow<SessionEntry>`: it borrows selected entries from the retained snapshot and owns selected file-backed entries decoded again at their JSONL byte ranges. For an archive, the reverse walk and page reads use the same temporary plaintext file. A continuation request builds a new index and decompresses the archive again if it needs archived history.

- `oldest_page_and_neighbors_do_not_rescan_parent_history` measures first-page logical reads on a plain parent transcript and checks a continuation page.
- `bounded_search_skips_large_excluded_ancestors` checks peak memory and logical reads for bounded search in a compacted current session.
- `parent_search_paginates_oldest_archive_pages_and_skips_inactive_branch` checks two archived parent pages, neighbors, inactive-branch exclusion, and preservation of the archive without restoring a sibling JSONL file. The single decompression per request that reads an archive follows from the code path; this test does not count decompressions.

## Current-session snapshot (`46bfdf2dd`)

`ReadonlySessionManager::search_history` takes one lock. `HistorySession::current_snapshot` records the transcript path and the parent of the oldest loaded record before excluding `custom` records from the copied branch. It derives context IDs from the unfiltered branch without copying context payloads. `custom_message` records remain searchable. The scan uses the captured parent to continue into persisted history.

`peak_search_skips_retained_custom_entries` checks ancestry past an oldest loaded `custom` record, the `compacted` flags for a file-backed match and a loaded neighbor, and peak RSS growth. It does not test concurrent snapshot consistency.

## Nested tool arguments (`1e6b0a6d6`)

`any_argument_text` uses an explicit stack. It visits arrays in order and object keys in JavaScript enumeration order, testing each key before its value. `parent_search_counts_deep_tool_arguments_outside_the_requested_page` checks two matches and a next cursor for a parent transcript with one match 10,000 levels deep. The first page does not return that entry. The test does not cover returning, serializing, or rendering the deep entry.

## Field matching (`dd84fac74`, `5bd69c98f`)

`SessionEntry::object` borrows imported records and serializes typed entries. `SearchableEntry::matches` checks fields separately, stops at the first hit, and does not collect all search texts. `index_searchable_entries` creates one `JsString::lowercase_field_matcher` per request. It reuses a prefix table for the normalized query, checks each field for ASCII UTF-16 units, then lowercases ASCII units as it scans them without a field-sized copy. Fields with any non-ASCII unit use `JsString::to_lowercase`, which keeps contextual mappings, expansions, and unpaired surrogates. Argument arrays use slice cursors; objects still collect ordered key/value references. `SearchableEntry::result_fields` builds output only for selected matches and neighbors, replacing hosted tool blocks with summaries. `HostedToolContent::summary_from_raw` builds the summary directly from the borrowed raw block without copying opaque tokens.

The Linux test `large_ascii_field_matches_without_a_lowercase_copy` asserts one match, returned as `aAaAb` for query `AaAb`, and less than 4 MiB of peak RSS growth with an 8 MiB mixed-case ASCII miss in a prebuilt snapshot. The threshold excludes snapshot creation, file decoding, and return of the large field. It does not apply to non-ASCII fields or search in general.

`parent_unicode_lowercase_matches_only_searched_text` checks Kelvin sign, dotted I, and final sigma in searchable parent text, and excludes the same normalized strings in a nonsearchable payload. The existing `parent_matches_json_numbers_and_lone_surrogates_without_joining_fields` also checks a match through an unpaired high surrogate in a parent tool argument.

The Linux test `selected_hosted_result_does_not_copy_opaque_tokens` uses a prebuilt current-session snapshot with a selected hosted result that contains a 7 MiB ASCII token. It sets a peak RSS growth limit of less than 4 MiB for the search, excluding snapshot creation.

The Linux test `search_bounds_scratch_for_wide_arguments` sets a peak RSS growth threshold of less than 4 MiB for a prebuilt current-session snapshot with one small hit and one nonmatching tool call with 131,072 numeric array items. This threshold does not cover snapshot creation, file-backed decoding, wide objects, or returning or rendering the wide call. It is not a general search memory limit.
