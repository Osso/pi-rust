# Session history search

`search_current_session_history` searches the persisted active branch for the current session. Child agents also receive `search_parent_session_history`, which searches their direct parent session.

## What it must do

### Search sources and matches
- [x] Search only the active branch of the current session or the direct parent's persisted session. Parent search reads the file-owned leaf ancestry directly, without loading the parent into the child runtime.
- [x] Require a persisted current session. Require child identity and a persisted parent session for parent search. When the parent transcript file does not exist (its conversation has not started), say that the parent has no saved history (`parent_search_explains_a_parent_whose_conversation_has_not_started`).
- [x] Match user/assistant text, non-search tool names and arguments, non-search tool results, bash command/output, `custom_message` content, and summary text. Exclude `custom` records, thinking, signatures, images, and calls/results from either history-search tool.
- [x] (2026-12-12) Index nested tool arguments without using one call frame per level. Visit array items in order and object keys in JavaScript enumeration order, each key before its value. `parent_search_counts_deep_tool_arguments_outside_the_requested_page` counts a match 10,000 levels deep without rendering that entry on the first page.
- [x] (2026-12-12) Match each field separately. During indexing, borrow imported records and check argument keys and values without building a list of all search texts. Build output only for selected matches and neighbors.
- [x] Match hosted search queries, result titles and URLs in persisted assistant content. Exclude opaque provider result tokens from indexing and from matched and neighboring result entries.
- [x] (2026-12-28) Keep the result inside the 10 KiB that the model sees of a tool result. If the page is longer, cut each long text to one common length: around the first match, or from the start of a text without a match, and state how many characters are omitted. A smaller `limit` gives longer texts. A page with too many entries for 80 characters each can still exceed the limit (`a_page_of_long_entries_fits_the_visible_result_and_shows_each_match`).
- [x] Return matched entries with their visible content and optional neighboring searchable entries, replacing hosted tool blocks with their summaries. Apply time bounds before selecting neighbors.
- [x] (2026-12-26) Omit thinking blocks and the signatures of text and tool call blocks from matched and neighboring entries, before the result is serialized or saved to a log file. Do not change the transcript.
- [x] For current and parent searches, omit image blocks from matched and neighboring entries before serialization so raw base64 does not crowd out text. Do not change the transcript. (`matched_and_neighboring_entries_omit_image_blocks`)
- [x] (2026-12-12) When searching a loaded imported record, do not copy opaque hosted result tokens to match or return the summary.
- [x] Return current-session `compacted` flags. Omit `compacted` for parent entries because the child runtime does not know the parent's context set.
- [x] (2026-12-12) Use one snapshot for the loaded branch and context IDs. Do not copy loaded `custom` payloads. Continue into file history from the parent of the oldest loaded record, even if that record is `custom`.

### Bounds, limits, and cursors
- [x] Trim the literal query and search case-insensitively. Reject an empty query.
- [x] (2026-12-12) Match ASCII fields without a field-sized lowercase copy. Keep Unicode lowercase behavior for fields with non-ASCII units, including contextual forms, expansions and unpaired surrogates.
- [x] Accept inclusive ISO timestamps with a timezone as `since` and/or `until`; reject invalid timestamps and reversed ranges.
- [x] Keep unbounded results in active-branch order (oldest ancestor to leaf). Return time-bounded results in reverse active-branch order (leaf toward oldest ancestor), not in timestamp order. Skip entries with timestamps outside the inclusive bounds and continue along the branch; do not stop at the first out-of-range timestamp.
- [x] For a time-bounded search, skip full decoding of excluded file-backed ancestor payloads when the reader can get the timestamp and parent ID without it. The reader still scans the record bytes and can decode the full record if it cannot read the chain fields separately.
- [x] (2026-12-12) Find all matches with one branch traversal per request. Read the selected page and its neighbors without another traversal or archive decompression in the same request. Each continuation request performs its own scan. Page selection does not retain intervening file-backed message bodies. Keep records only for matches and their requested neighbors, so that memory does not grow with the number of entries (2027-01-02).
- [x] (2026-12-28) Do not decode a file-backed record whose stored bytes cannot contain the query. Decode it when a match can be stored in another form: a query with quotes, backslashes, control or non-ASCII characters; a record with escaped printable ASCII, `K` or `İ`, numbers with an exponent, or a hosted tool. Results do not change (`text_stored_in_another_form_than_the_query_still_matches`). On an 88 MB transcript a scan takes about 0.4 s instead of 0.9 s. (2027-01-02) A record with an exponent number is decoded only for a query that fits inside a written number or `null`; that pattern took about half of the scan time.
- [x] On Unix, searches of plain transcripts of at least 16 MiB use a compressed copy to reject nonmatches before reading candidate records from the original. The copy excludes fields that do not affect matching. It preserves results, counts, bounds, cursor order, compaction flags, and context selection. Small and archived transcripts are searched as before.
- [x] A repeat search for a selective query on a large transcript reads only a small fraction of its size. It includes the uncovered records up to the end captured at open, without waiting to store small appends in the copy. A search can still read every original record whose stored form cannot be ruled out.
- [x] Default `limit` to 20 and cap direct execution at 50. Direct execution rejects non-positive, fractional, or unsafe integer limits. Model tool calls first pass shared argument validation, which truncates a fractional `integer` value (see [validation](validation.md)), so `1.5` arrives as `1`.
- [x] Keep unbounded offset cursors. Scope bounded cursors to the normalized query and parsed time bounds; reject mismatched cursors and keep continuation stable when new matches are appended.

### Output and tool metadata
- [x] Report the trimmed query, total and returned match counts, entries, and an optional next cursor.
- [x] Use the current-session or parent-session no-match message for its source.
- [x] Expose the shared schema and source-specific names, descriptions, guidance, parallel execution mode, and renderer labels.

## How it works

- [Session history storage integration](../porting/traceability/session-storage-integration.md)
- [Session archive proof limits](../porting/session-archive-history-proof.md)
- [Implementation traceability](../porting/traceability/search-current-session-history.md)

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/tools/search_current_session_history.rs` — shared search behavior, current and parent tool definitions and filtering; child modules `entry_text`, `time_bounds`, `cursor` and `paging` (pagination) and `render` (rendering).
- `crates/pi-coding-agent-storage/src/core/session_history/search.rs` — scans the branch and reads candidate and page records by position; `search_copy` stores the disposable prefilter.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/session_factories/profile.rs` — registers parent search for child sessions.
- `crates/pi-coding-agent/tests/search_current_session_history_tool.rs` — native behavior tests for bounds, cursors, sources, and errors.
- `crates/pi-coding-agent/tests/support/tool_context.rs` — test context with a parent persistence target.
- `crates/pi-coding-agent/tests/agents_core_session_factories.rs` — child-tool registration and browser read tests.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/search_current_session_history_tool.rs::hosted_search_results_are_searchable_after_reopening_transcript` — mixed old and new records, reopened context, matching titles/queries/URLs, and summary-only output with opaque token exclusion for matches and neighbors.
- `search_current_session_history_tool::part_1::matched_and_neighboring_entries_omit_thinking_and_signatures` — an assistant entry with thinking, text and a tool call, once as the match and once as the neighbor; the transcript stays unchanged.

- `crates/pi-coding-agent/tests/search_current_session_history_tool.rs` — `applies_inclusive_date_bounds_and_keeps_unbounded_results_chronological`, `caps_limits_and_scopes_newest_first_cursors_to_query_and_bounds`, `bounded_cursor_stays_on_the_next_older_matches_after_an_append`, `neighboring_context_stays_inside_date_bounds`, and `rejects_invalid_date_bounds_and_reversed_ranges` cover the date-bounds contract.
- Linux native test `search_current_session_history_tool::peak_search_skips_retained_custom_entries` checks a file-backed match marked compacted, a loaded neighbor marked not compacted, and less than 8 MiB of peak RSS growth with 32 retained `custom` arrays of 8,192 numbers each.
- Linux native test `search_current_session_history_tool::bounded_search_skips_large_excluded_ancestors` checks peak memory, logical bytes read, and matches across retained and file-backed history.
- `only_non_history_tools_match_nested_arguments_and_results` checks that a parent search matches a normal tool name, nested value and result but neither history tool's name, arguments or result.
- `page_rejects_a_truncated_or_replaced_neighbor` checks that a missing neighbor or changed ID at a selected position fails the search instead of returning a partial page.
- Linux unit test `large_ascii_field_matches_without_a_lowercase_copy` limits peak RSS growth to less than 4 MiB for an 8 MiB ASCII miss and a small overlapping-prefix hit in a prebuilt snapshot. `parent_unicode_lowercase_matches_only_searched_text` checks the Kelvin sign, dotted I and final sigma.
- Linux unit test `selected_hosted_result_does_not_copy_opaque_tokens` checks exact summary output and less than 4 MiB of peak RSS growth for a prebuilt snapshot with a 7 MiB ASCII token. It excludes snapshot creation and file decoding.
- `context_entries_are_the_direct_neighbors_of_distant_matches` checks neighbors between distant and overlapping matches in both orders. Linux unit test `search_memory_does_not_grow_with_the_number_of_entries` limits peak RSS growth to less than 2 MiB for 100,000 entries.
- Linux unit test `search_bounds_scratch_for_wide_arguments` checks a loaded snapshot with one hit and one nonmatching tool call containing 131,072 numbers. Peak RSS growth during search must stay below 4 MiB. This excludes creating the snapshot and returning the wide call.
- Linux unit test `oldest_page_and_neighbors_do_not_rescan_parent_history` checks logical bytes read for the oldest page of a plain parent transcript and verifies cursor continuation.
- `search_current_session_history_tool::part_1::parent_search_paginates_oldest_archive_pages_and_skips_inactive_branch` checks archived parent pages, neighbors, inactive-branch exclusion, and archive preservation. It does not count decompressions.
- `crates/pi-coding-agent/tests/agents_core_session_factories.rs`
- `crates/pi-coding-agent-tools/src/core/tools/search_current_session_history.rs` unit tests, including `paging/tests/search_copy.rs` for result equivalence, cursor pages, append, repair, concurrency, and logical bytes read.

## Known gaps (current cycle)

The native date-bound cases cover the retired date-bound test citation. Exhaustive inclusion and exclusion of all listed message-content categories is not established by those cases.

## Out of scope

- Other sessions are not searchable through either tool.
- Other `agents-core/src/child-tools.ts` additions remain with the extensions lane; this slice registers only parent-session search.
- Locale-specific `toLocaleLowerCase` parity remains a pre-existing compatibility boundary; this slice preserves Rust's existing Unicode lowercase behavior.
- `channel_post` and Supervisor question tools are separate tools-lane rows.
