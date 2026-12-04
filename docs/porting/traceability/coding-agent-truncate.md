# Coding-agent truncate traceability

Port `packages/coding-agent/src/core/tools/truncate.ts` at `258073c32` (re-pin from `4f9e6f8a4`). Contract: [coding-agent truncation](../../specs/coding-agent-truncate.md), [lossless content](../../specs/lossless-content.md).

Rust: `pi_coding_agent::core::tools::truncate`. Content/result text uses JsString. Constants, options, truncation-cause enum, and size formatting retain their shared implementations. `truncateLine` uses the existing `pi_agent_core::harness::utils::slice_head`, which is also the Rust compaction helper.

## Re-pin delta: `4f9e6f8a4` → `258073c32`

- VERIFIED: `fitsLimits` excludes a final LF from the byte-fit comparison. The returned content and `totalBytes`/`outputBytes` still include it when the content fits.
- VERIFIED: `truncateLine` uses `sliceHead`; an integer cut after a high surrogate moves back one UTF-16 unit. Rust reuses `pi_agent_core::harness::utils::slice_head`.
- VERIFIED: Current-pin proof passes: `suite_tool_data::coding_agent_truncate` 12/12 (including the 1,729-case in-domain differential and fractional-source-error proof), `suite_session_1::lossless_session::tool_truncation_keeps_units_until_the_source_utf8_suffix_boundary` 1/1, and `suite_tools::differential_grep_tool` 1/1. Strict touched-crate Clippy and fmt pass.
- VERIFIED: The `noUncheckedIndexedAccess` change in commit `f0177c00f` adds explicit throws when a fractional Buffer property is missing; `maxBytes: 1.25` on `"last"` makes the oracle return `UTF-8 buffer byte 2.75 is missing`. Rust remains infallible for this approved out-of-domain numeric input.
- INFERRED: An empty head input with negative limits can reach the new missing-first-line throw. This is the same approved typed-domain gap; no Rust API widening is required.
- Source behavior commits include `d2f10115e` (final LF), `2c3554c8c` (surrogate boundary), and `4a4c7c200` (shared `sliceHead` use, including compaction).

## Re-pin delta: `258073c32` → `e731bb033`

- Source commit `4aaeca666` retains a suffix of an overlong line before trailing blank lines when the remaining byte budget is positive. `coding_agent_truncate::tail_keeps_an_overlong_line_when_only_blank_lines_follow` asserts exact content and metadata.

| Capability | Implementation | Current-pin proof / remaining gap |
|---|---|---|
| Head/tail no-truncation and whole-line selection | Retain original UTF-16, count Node UTF-8 bytes without encoding each line, and join selected slices once | `differential_coding_agent_truncate` compares 1,731 cases, including U+00A0 (blank) and U+0085 (not blank) after an oversized line. Focused tests check final-LF metadata and lone surrogates. |
| Partial final-line suffix | On byte overflow, retain a partial line when no lines have been selected, or when the line is nonblank, all selected following lines are blank, and the remaining budget is positive. Calculate the slice offset from the full encoded byte count, then encode at most the retained byte count plus one trailing UTF-16 unit. Advance an integer offset past any continuation bytes. | `bounded_tail_matches_node_with_paired_and_lone_surrogates_before_blank_lines` compares complete results for budgets 0–16. The shared window test compares the trailing bytes with a full encoding. Fractional Buffer offsets can throw in the pinned source (approved typed-domain gap above). |
| `truncateLine` and `sliceHead` | UTF-16 prefix via shared surrogate-safe slice helper, then marker | VERIFIED: Rust focused test matches the 499-ASCII-plus-emoji boundary; `lossless_session` no longer expects half a pair; grep differential passes |
| Counts and metadata | Whole-line counting and limit precedence unchanged by `c72da2036`; partial suffix contributes its actual decoded UTF-8 byte length plus the separator bytes, without recounting the suffix. | Full metadata is compared in the current-pin differential; final-LF test confirms returned byte counts include the LF |
| Constants and `formatSize` | Existing shared exports | See [constants](coding-agent-truncation-constants.md) and [format size](coding-agent-format-size.md) |

## Historical common-pin proof

`truncation-red.jsonl` records an earlier focused-target compilation blocker. The old 1,741-case corpus included numeric values now outside the approved typed parity domain; the replacement corpus uses nonnegative integer limits. Harness truncation remains a separate surface and is not claimed by this row.
