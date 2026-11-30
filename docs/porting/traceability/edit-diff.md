# Edit-diff traceability

## Q18 common-pin UTF-16 checkpoint

Contract: [lossless content](../../specs/lossless-content.md). Source: coding-agent `edit-diff.ts` and its frozen `diff` dependency at `e731bb033`, re-pinned from `258073c32`. Core `edit_diff` and `jsdiff` now retain JsString content, paths, replacement offsets, diff parts and patch lines. Retired harness provenance is not new-pin whole-module evidence.

| Capability | Current implementation | Proof / gap |
|---|---|---|
| Unit matching/replacement | May match one surrogate unit inside a valid pair; offsets/slicing are UTF-16 | `lossless_edit`: pair-split test and actual file-write test |
| Error/diff/patch text | JsString through result/details; explicit Node encoding only at file/display boundaries | Four frozen edit cases compare complete raw output; raw-path error test |
| Line/word diff | One lossless jsdiff implementation, preserving regex-`u` character grouping and raw units | Three frozen word-diff cases compare flags and values |
| Core edit execution | Removed checked bridge; raw new text reaches diff before Node-encoded write | Actual file changes `😀` to encoded `�x` while diff retains the unmatched high unit |
| Coding preview/duplicate context | JsString state/errors, unit offsets, source unit-sliced context; no byte-offset conversion | Frozen duplicate-context and actual coding file cases added; blocked on coding-agent compilation |

`edit-differential-red.jsonl` records compiler RED. Postcommit `edit-checkpoint-green.log`: five core edit tests plus two shared text-operation tests PASS, zero warnings. Historical scalar corpora below have not yet been rerun on this API.

## e731bb033 re-pin delta

- VERIFIED: `969298b98` replaces repeated string concatenation in `joinLinePieces` with a single joined piece list; Rust uses a vector and one `JsString::join`.
- VERIFIED: `2c10bfe50` records `preservesFinalEnding` per affected group and restores the original ending after the edited range when the final edit does not consume it; Rust's `AffectedLineGroup` and `restore_edited_group` match this rule.
- VERIFIED: `edit_write_tools::edit_preserves_the_line_ending_after_the_matched_range` asserts exact mixed-ending file bytes. `edits_one_line_of_a_large_file_without_quadratic_line_joining` edits the same 5.6 MB fixture as the pin under a 10-second bound.
- VERIFIED: `suite_tool_data` passes 112 tests, including the current-pin edit-diff differential and both new behavioral tests.

## Historical agent-core `edit_diff` (old pin)

Pinned source: `packages/agent/src/harness/tools/edit-diff.ts` at `532f7d12cd19235081bd4d6e425bde185652d86f`.

Rust: `crates/pi-agent-core/src/harness/tools/edit_diff.rs`. Behavioral proof: `tests/edit_diff_full.rs` (8 tests). Differential proof: edit fixtures in `tests/differential_harness_tools/` compare `diff`, `patch`, `firstChangedLine`, file bytes, and error messages with the real TS tool. Record-only slices remain documented in [edit](edit.md), [fuzzy match result](fuzzy-match-result.md), [applied edits result](applied-edits-result.md), and [edit line endings](edit-line-endings.md).

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `edit-diff.ts:7-12` | Detect the first line-ending style | `detect_line_ending`; existing line-ending tests |
| `edit-diff.ts:14-16` | Normalize CRLF/CR to LF | `normalize_to_lf`; existing tests and cross-line-ending edit test |
| `edit-diff.ts:18-20` | Restore LF to CRLF | `restore_line_endings`; existing tests |
| `edit-diff.ts:28-48` | NFKC, per-line trailing whitespace, smart quotes, dashes, special spaces | `normalize_for_fuzzy_match`/`normalize_fuzzy_character` over `unicode::normalize_nfkc`; normalization test, differential fuzzy fixtures, and `differential_unicode_normalize` |
| `edit-diff.ts:50-52` | Split lines keeping newline endings | `split_lines_with_endings`; exercised by fuzzy preservation |
| `edit-diff.ts:64-72` | Line spans and offsets | `get_line_spans` |
| `edit-diff.ts:74-97` | Widen a replacement to touched lines and reject out-of-range spans | `get_replacement_line_range`; fuzzy preservation test |
| `edit-diff.ts:99-108` | Reverse-order replacements with an offset | `apply_replacements`; exact and fuzzy edits |
| `edit-diff.ts:120-167` | Preserve unchanged original line blocks, merging overlapping groups | `apply_matched_replacements_preserving_unchanged_lines` (private, as frozen); fuzzy preservation test and differential fuzzy fixture |
| `edit-diff.ts:187-195` | `Edit`/`AppliedEditsResult` records | Existing records; see record traceability docs |
| `edit-diff.ts:205-242` | Exact-first, then fuzzy match with UTF-16 offsets and replacement content | `fuzzy_find_text`/`find_text`; UTF-16 offset test and fuzzy differential fixture |
| `edit-diff.ts:244-247` | Strip one BOM | `strip_bom`; existing tests |
| `edit-diff.ts:249-253` | Occurrence counting in fuzzy space | `count_occurrences`; duplicate tests |
| `edit-diff.ts:255-290` | Exact not-found/duplicate/empty/no-change messages for single vs multiple edits | `not_found_error`/`duplicate_error`/`empty_old_text_error`/`no_change_error`; error tests and differential fixtures |
| `edit-diff.ts:300-354` | Normalize edits, detect fuzzy mode, match all against the same base, reject overlaps, apply, reject no-op | `apply_edits_to_normalized_content`/`match_edits`; disjoint, overlap, duplicate, missing, no-change, empty tests and differential fixtures |
| `edit-diff.ts:357-363` | Unified patch via jsdiff `createTwoFilesPatch` with file headers only and context 4 | `generate_unified_patch` over `jsdiff::create_two_files_patch`; patch tests and differential edit fixtures |
| `edit-diff.ts:369-499` | Display diff via jsdiff `diffLines`, line-number width, context skipping, first changed line | `generate_diff_string`; diff tests and differential edit fixtures |
| jsdiff 8.0.4 `diff/base.js` | Myers edit-length search, path pruning, common extraction, component values | `jsdiff::diff_lines` (shared with coding-agent) |
| jsdiff 8.0.4 `diff/line.js` | Line tokenization incl. CRLF and trailing-newline handling | `jsdiff::tokenize` |
| jsdiff 8.0.4 `patch/create.js` | Hunk construction, `\ No newline at end of file`, zero-line start quirk | `jsdiff::structured_patch` |

## Rust boundary and discrepancies

- Historically, public match offsets counted UTF-16 but internal matching used byte offsets. The Q18 checkpoint above replaces internal byte offsets with exact UTF-16 offsets.
- `normalize_for_fuzzy_match` trims the JavaScript `trimEnd` character set (including U+FEFF, excluding U+0085), not Rust `str::trim_end`; the coding-agent differential normalize cases cover NEL and BOM.
- `generate_unified_patch`/`generate_diff_string` take an explicit context-line count; the tool passes 4, matching the source default.
- Only the `diffLines`/`createTwoFilesPatch` paths used by the source are ported; callbacks, `maxEditLength`, timeout aborts, and other jsdiff diff variants are not.
- NFKC uses `pi_agent_core::unicode::normalize_nfkc` (`icu_normalizer = 2.3.0`); `differential_unicode_normalize` proves all four `String.prototype.normalize` forms against Node over Hangul, combining marks, compatibility characters, and emoji.

## Historical shared jsdiff module (old pin)

`pi_agent_core::jsdiff` is the single port of `diff@8.0.4`: `tokenize` (line tokenization including CRLF), `diff_lines` (empty-token removal, Myers edit-length search with the source's diagonal pruning and tie-breaking, component flattening), `structured_patch` (hunk construction, context, `\ No newline at end of file`, zero-line start quirk), and `create_two_files_patch` (file headers only). Both edit-diff modules call it; neither keeps a second copy. Differential coverage: 700 seeded diff/patch cases over a duplication-heavy line alphabet plus targeted empty, append-only, deletion-only, CRLF, and no-newline cases (coding-agent), and the harness-tools edit fixtures (agent-core).

## Historical coding-agent `edit_diff` (old pin)

Pinned source: `packages/coding-agent/src/core/tools/edit-diff.ts` at `532f7d12cd19235081bd4d6e425bde185652d86f`.

Rust: `pi_coding_agent::core::tools::edit_diff`. Functions whose TypeScript body is identical to `packages/agent/src/harness/tools/edit-diff.ts` call the agent-core implementation directly: `detectLineEnding`, `normalizeToLF`, `restoreLineEndings`, `normalizeForFuzzyMatch`, `splitLinesWithEndings`, `getLineSpans`, `getReplacementLineRange`, `applyReplacements`, `applyReplacementsPreservingUnchangedLines`, `fuzzyFindText`, `stripBom`, `getNotFoundError`, `getEmptyOldTextError`, `getNoChangeError`, `generateUnifiedPatch`, `generateDiffString`, and the `Edit`/`AppliedEditsResult`/`FuzzyMatchResult`/`TextReplacement` records. `EditDiffResult` and the preview helpers are coding-agent-only; the remaining functions differ as follows.

| TypeScript function | Differing lines (agent source -> coding-agent source) | Rust |
|---|---|---|
| `countOccurrences` | `return fuzzyContent.split(fuzzyOldText).length - 1;` -> `return findTextOccurrences(fuzzyContent, fuzzyOldText).length;` plus the new non-overlapping `findTextOccurrences` scan | `find_text_occurrences`/`count_occurrences` |
| `getDuplicateError` | signature gains `content: string, oldText: string`; both messages append `${context}`; new constants `DEFAULT_DUPLICATE_CONTEXT_MATCHES`/`DEFAULT_DUPLICATE_CONTEXT_LINES`/`DEFAULT_CONTEXT_LINE_MAX_LENGTH`, `TextOccurrence`, `getLineNumberAtOffset`, `truncateContextLine`, `formatDuplicateMatchContexts` | `duplicate_error`/`format_duplicate_match_contexts`/`line_number_at_offset`/`truncate_context_line` |
| `applyEditsToNormalizedContent` | duplicate call passes the extra arguments: `getDuplicateError(path, i, normalizedEdits.length, occurrences)` -> `getDuplicateError(path, i, normalizedEdits.length, occurrences, replacementBaseContent, edit.oldText)` | `apply_edits_to_normalized_content`; all other steps call the shared agent-core helpers |
| `computeEditsDiff`, `computeEditDiff`, `EditDiffResult`, `EditDiffError` | coding-agent-only preview API appended after `generateDiffString`; reads the file, strips the BOM, normalizes, applies, and maps errors | `compute_edits_diff`/`compute_edit_diff`/`EditDiffResult`/`EditDiffOutcome` |

| TypeScript source | Observable behavior | Rust proof |
|---|---|---|
| `edit-diff.ts:7-48` | Line endings, LF normalization, fuzzy normalization | Shared agent-core functions; focused `fuzzy_normalization_applies_nfkc_trim_end_quotes_dashes_and_spaces` and differential normalize cases |
| `edit-diff.ts:50-232` | Line spans, replacement ranges, reverse replacement, fuzzy preservation, `fuzzyFindText` | Shared agent-core functions; focused `fuzzy_edits_preserve_unchanged_lines_from_the_original`, `fuzzy_find_prefers_exact_matches_and_reports_utf16_offsets`, and differential fuzzy apply/find cases |
| `edit-diff.ts:234-267` | `Edit`, `AppliedEditsResult`, `stripBom`, occurrence scan | Shared records/strip; coding-agent `find_text_occurrences`/`count_occurrences` |
| `edit-diff.ts:269-354` | Duplicate context, line numbers, truncation, single vs multi messages | `format_duplicate_match_contexts`/`line_number_at_offset`/`truncate_context_line`/`duplicate_error`; ported `edit-tool-duplicate-context.test.ts` cases and differential duplicate fixtures |
| `edit-diff.ts:356-418` | `applyEditsToNormalizedContent` | `apply_edits_to_normalized_content`; focused and differential cases |
| `edit-diff.ts:420-521` | Unified patch and display diff | Shared `generate_unified_patch` and `generate_diff_string` wrappers; focused patch/diff tests and differential corpus |
| `edit-diff.ts:523-645` | Preview API | `EditDiffResult`/`EditDiffOutcome`/`compute_edits_diff`/`compute_edit_diff`; focused ENOENT/EACCES/EISDIR tests and differential preview cases |
| `src/index.ts:293` | Package exports `EditDiffResult`, `generateDiffString`, `generateUnifiedPatch` | Crate-root re-exports; focused test imports through the crate root |

## Deviations and gaps

- Historical `TextReplacement` used byte offsets. Q18 now uses UTF-16 offsets, including coding-agent matching, preview and duplicate-context paths.
- `truncate_context_line` keeps whole scalars where the source can split a surrogate pair; the same approved class of deviation as `truncate_line`.
- Error codes are mapped from `io::ErrorKind`; only `ENOENT`, `EACCES`, `EISDIR`, `ENOTDIR`, `EEXIST`, and `EINVAL` are named, other read failures fall back to the Rust error text.
- `compute_edits_diff` is async (Tokio file I/O) and returns `Result<EditDiffOutcome, PathError>`; the path-resolution failure is the only `Err`, mirroring the source's uncaught throw from `resolveToCwd`.

## Re-pin delta: 258073c32

The TypeScript baseline is `4f9e6f8a4`. The current implementation places edit application and ending restoration in `pi-coding-agent-tool-support/src/core/tools/edit_primitives.rs`; preview file I/O remains in `edit_diff.rs`.

| Current source behavior | Rust mapping | Proof |
|---|---|---|
| Exact matches use original text even when another edit needs fuzzy matching; fuzzy matches use normalized text. Duplicate checks apply to the matching space, and different match spaces cannot edit the same line. | `MatchedEdit.in_original`, `match_search_space`, `ensure_disjoint`, and line-group conflict detection | `exact_edits_keep_original_match_space_when_another_edit_is_fuzzy`; frozen `differential_edit_diff` |
| A fuzzy-normalized empty `oldText` is not a match. Duplicate detection counts overlapping occurrences; context omits the empty line after a final newline. | `find_text` rejects empty fuzzy text; `find_text_occurrences` advances one UTF-16 unit; duplicate context drops only the terminal empty split line | `fuzzy_whitespace_only_text_is_not_an_empty_insertion`, duplicate-context and overlap tests; frozen `differential_edit_diff` |
| `AppliedEditsResult` includes `affectedLineGroups` with zero-based `startLine`/exclusive `endLine` and `editedContent`. | `AffectedLineGroup` and `AppliedEditsResult.affected_line_groups` | The existing frozen differential now compares all three result fields; direct record and focused application tests pass |
| Restore each added line's hunk ending from the replaced line or adjacent line; keep untouched original line endings and avoid joining a lone CR with a following LF. | `restore_original_line_endings`, `hunk_ending`, and `join_line_pieces` | Mixed exact/fuzzy distant edits with repeated lines, CRLF/BOM file tests, and frozen `differential_edit_filesystem` pass |
| `computeEditDiff` is removed from the source API. | Removed Rust `compute_edit_diff` and its single-edit test; no fallback remains | Source audit; `compute_edits_diff` preview tests pass |

Proof logs under `/tmp/pi-rust-repin2/tools2/`: `edit-diff-red2.log`, `edit-diff-final.log`, `edit-filesystem-final.log`, and `edit-filesystem-differential-final.log`.

Source guards for sparse diff arrays and the mocked `generateDiffString` throw are not reproducible with Rust's dense `Vec<Part>` and infallible pure diff function. Rust still computes the diff and patch before the write. These injected/adversarial failure cases are outside realistic-input parity.

Bug hunt 2026-11-29: line spans follow frozen `split("\n")` (a final part is kept even when empty), so a fuzzy edit in a file that ends with an unterminated whitespace-only line keeps that line and does not fail the line-count check. Proof: `differential_edit_diff` cases `smart “quote”\n   ` and `x\nsmart “quote”\n`.
