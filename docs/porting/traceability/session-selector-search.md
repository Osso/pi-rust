# session-selector-search.ts

Frozen `4f9e6f8a4`, `packages/coding-agent/src/modes/interactive/components/session-selector-search.ts:1–219`.
Rust: `crates/pi-coding-agent-ui/src/modes/interactive/components/session_selector_search.rs`.

| Frozen symbols / branches | Native mapping | Proof |
|---|---|---|
| whitespace/lowercase and search text, 26–32 | JsString normalization and exactly id/name/firstMessage/cwd | full raw-unit surface differential; existing filtered-ID differential |
| hasSessionName/hasSessionMessages/name filter, 34–46 | same predicates | raw name, whitespace-only name, zero messages, all/named filters |
| parseSearchQuery, 49–124 | UTF-16 token loop, phrase/fuzzy flush, unclosed quote whitespace fallback; optional shared JsRegex i mode | 16 surface queries include empty/JS whitespace/phrase/mixed/unclosed/regex/empty-error/invalid-error/lookahead/backreference/raw pattern and astral-plus-phrase input |
| isLiteralTokenQueryMatch/matchTokenQuery, 126–159 | phrase normalized index score; fuzzy score; all-phrase/all-fuzzy/mixed literal rules | exact matches/literal/numeric score for every fixture, including pair/unpaired text |
| matchSession regex/empty/token branches, 162–182 | UTF-16 regex match offset and exact error/no-match behavior | same surface differential |
| filterAndSortSessions, 185–219 | name/messages filtering, unchanged empty-query order, recent stable literal partition, relevance/threaded score/date sort | all six sort/filter combinations per query plus existing23-case filtered-ID differential |

All 219 source lines compared. Removed former fancy-regex error-text claim: native JsRegex now produces one raw UTF-16 diagnostic prefix. Reason wording and engine resource limits follow [approved regex contract](regexp-diagnostics.md); Empty regex remains an exact non-RegExp parser error. No later-message accumulator participates in search.

GREEN `/tmp/pi-rust-repin-lossless-interactive/test-session-search-surface-green-2.log`1/1 (15 initial parse/match/sort scenarios), `test-session-search-filter-green.log`1/1 (23 filtered-ID cases). Surface test compares error presence and exact prefix units while excluding only the approved reason text; all other outputs remain exact.

## Date comparator completion

[SessionInfo Date migration](session-info-dates.md) completes the f64/NaN carrier and comparator proof. `search_date_ties_match_frozen_with_invalid_dates` covers7,17,32,70,129 rows across all three modes. A real seven-row RED showed that Rust stable sort plus NaN→Equal is not pinned V8 ordering; relevance/threaded now use the exact shared V8 numeric-comparator helper. Literal and score priorities are unchanged. All219 source lines now map to proof or the explicit approved regex reason/limit contract.

## Re-pin 258073c32

The only source change replaces indexed UTF-16 access with `for...of`. The parser only treats the quote delimiter and ECMAScript whitespace as special; both are BMP characters. For a paired astral character, `for...of` appends the two-unit code point as one string, while Rust appends its two UTF-16 units separately. Neither unit matches a delimiter, so both paths produce the same token units. For an unpaired surrogate, JavaScript iteration yields that single unit and Rust preserves it directly. No Rust runtime change is needed.

The surface differential now includes `😀 "chair"` and still covers raw unpaired units. Proofs: `/tmp/pi-rust-repin2/interactive/session-search-surface-green.log` (1/1, 16 queries), `/tmp/pi-rust-repin2/interactive/session-search-native-green.log` (1/1), and `/tmp/pi-rust-repin2/interactive/session-search-lossless-green.log` (1/1). `cargo clippy -p pi-coding-agent --all-targets -- -D warnings`, `cargo fmt --all -- --check`, and source inventory pass (846 rows; done 526 / gap 23 / partial 10 / todo 287).
