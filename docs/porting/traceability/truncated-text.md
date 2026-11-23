# components/truncated-text.ts traceability

## Q2 frozen revalidation

Pinned truncated-text.ts (59 lines) audited whole: constructor text/padding, no-op invalidate and render first CRLF/CR/LF line, available-width clamp, ANSI truncation, horizontal padding clipped to viewport width, and top/bottom blank rows. Native `truncated_text` tests pass; shared component differential tests run against pin 258073c32. [Q2 proof](../q2-tui-components-proof.md).


Source: `packages/tui/src/components/truncated-text.ts` (59 lines). Rust:
`crates/pi-tui/src/components/truncated_text.rs`.

Tests: `crates/pi-tui/tests/truncated_text.rs` (existing cases plus narrow-padding
and CRLF cases, included through `suite_core`), `crates/pi-tui/tests/differential_components.rs::spacer_dynamic_border_and_truncated_text_match_typescript`.

## Exported symbols

| TypeScript export | Rust item | Tests |
|---|---|---|
| `class TruncatedText` | `TruncatedText` | all |
| `constructor(text, paddingX = 0, paddingY = 0)` | `TruncatedText::new(text, padding_x, padding_y)` | all |
| `invalidate` | `Component::invalidate` (no-op) | source has no cached state |
| `render(width)` | `Component::render` | all |

## Branches

| TypeScript branch | Rust branch | Tests |
|---|---|---|
| vertical padding before/after content | `render` loops | `pads_output_with_vertical_padding_lines_to_width` |
| available width `max(1, width - paddingX*2)` | `saturating_sub(...).max(1)` | differential width cases |
| first line only (stop at CRLF, CR, or LF) | first CR/LF UTF-16 unit boundary | `removes_carriage_return_from_the_first_crlf_line`, newline tests |
| truncate with default `"..."` ellipsis | `truncate_to_width` | long-text tests |
| ANSI-preserving truncation and reset before ellipsis | `truncate_to_width` | styled tests |
| clip padded result to exactly viewport width | `truncate_to_width_with(..., "", true)` | `clips_horizontal_padding_to_narrow_widths`, all |

## Behavioral notes

- Empty text still produces one padded line, matching the source.
- Differential cases cover padding, long text, ANSI, newlines, and empty text.

## Gaps / exclusions

- JavaScript callers passing negative padding are excluded by the typed API.

## Discrepancies

None found.
