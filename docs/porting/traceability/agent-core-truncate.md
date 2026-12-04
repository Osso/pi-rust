# agent-core truncate — common pin

Frozen `packages/agent-core/src/harness/utils/truncate.ts:1–344`, 4f9e6f8a4. Rust `harness/utils/truncate.rs`.

| Frozen symbol / branches | Proof |
|---|---|
| constants/options/result types (1–53) | `truncate::constants_and_default_options_match_source`, full result comparisons |
| UTF-8 length and replacement helpers (55–110) | `lossless_core_utils` raw-unit differential matrix, retained `differential_truncate` tail corpus and Buffer-unavailable oracle |
| `formatSize` (115–123) | eight integer threshold differential cases plus 11 full-number-domain cases: fractional/negative/negative-zero, NaN, infinities, exponent notation and rounding thresholds |
| `truncateHead` (133–210) | Final LF is excluded from line/fit-byte limits; empty content has zero lines; keeps complete lines and drops a final LF only when truncating |
| `truncateTail` (220–284), byte suffix helper (291–330) | Final LF is excluded from line/fit-byte limits. Partial suffix selection requires byte overflow with zero selected lines. As of `c72da2036`, the helper encodes at most `floor(maxBytes) + 1` trailing UTF-16 units for positive finite budgets (within the `ceil(maxBytes) + 1` bound), advances to a UTF-8 character boundary, and returns the actual decoded byte length with the suffix. Nonpositive budgets return an empty suffix. Existing differential byte-tail corpus, partial/whole lines, zero limits and native raw-unit cases; raw unpaired units preserved when untouched, Node UTF-8 replacement when encoded for a truncated suffix. |
| `truncateLine` (336–344) | Counts UTF-16 units and uses exported `sliceHead`; cuts do not split valid surrogate pairs. Covered by focused and frozen raw-unit cases |

Historical RED against the 4f baseline: `differential_truncate` found a head trailing-empty-line mismatch (Rust 2 vs TS 3). The 258073c32 source now excludes that terminal split item; the current-pin differential passes after this port. Earlier logs: `/tmp/pi-rust-repin-delta-agent-core/{utils-green,utility-loader-green,utils-native-green}.log`.

Numeric RED→GREEN: `utils-number-red.log` exposed usize truncation of 1.5 and incorrect byte/line limit cause; `negative-fraction-red.log` exposed ToIntegerOrInfinity(-0.5) before slicing. `TruncationOptions`, emitted numeric limits, `format_size` and `truncate_line` limits now use f64. The current numeric oracle covers fractions, negatives, NaN, infinities, exponent notation, and negative zero; byte/line results match for non-empty content.

## Borrowed line selection

`truncate_head` and `truncate_tail` count bytes and lines without making a string per line, then copy the selected contiguous UTF-16 range. Whole-line counting is unchanged by `c72da2036`. Partial suffix encoding uses only the bounded tail window unless the full line fits in that window; the returned decoded byte count replaces a separate UTF-16 byte recount. The shared test `node_utf8_tail_window_matches_the_last_bytes_of_the_full_encoding` compares trailing bytes against the full encoding. The raw-unit oracle includes consecutive empty lines and terminal LF. Unlike agent-core, [coding-agent tail truncation](coding-agent-truncate.md) can retain a partial oversized line before selected blank lines.

A local debug-build probe requested the first and last two lines of `first\n` + 60,000 copies of `x界\n` + `last\n` (300,011 UTF-8 bytes). All 11 call pairs per build returned `first\nx界` and `x界\nlast`. The median of nine measured pairs after two warmups fell from 14.807 ms at `eb58b5959` to 7.724 ms at `d4f822186`; no shell execution or I/O was timed.

## Re-pin 258073c32 delta

- `splitLinesForCounting` returns zero lines for empty content and removes the terminal empty split item for a final LF. `fitsLimits` excludes that LF from the byte limit while result byte counts remain unchanged.
- Head and tail loops use the source comparison direction (`index >= maxLines`), including its NaN behavior for non-empty inputs.
- Exported `sliceHead` backs off one UTF-16 unit when a cut would include a high surrogate without its pair. `truncateLine` uses the same helper; Rust exposes `slice_head` through the crate root.
- Proof: `suite_tools truncate::` (20 passed), `suite_core lossless_core_utils::` (2 passed, including numeric and raw-unit matrices), `suite_tools differential_truncate::` (1 current-pin differential passed), and root imports in `suite_core public_entrypoints::`.

Pathological custom-limit gap: when empty content makes `fitsLimits` false (for example, a NaN or negative limit), frozen `truncateHead` throws `Error("Missing first line after splitting content")`. The typed Rust API returns a result because it has no error channel. Ordinary empty input and non-empty numeric cases match.
