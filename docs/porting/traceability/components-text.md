# components/text.ts traceability

## Q2 frozen revalidation

Pinned text.ts (120 lines) audited whole. Text/setText/setPadding/setCustomBgFn/invalidate/render, width/text cache, blank JS whitespace and tab3 normalization map to text.rs. Horizontal padding now shrinks at narrow widths so content and margins fit; `text::shrinks_horizontal_padding_at_narrow_widths` and `text::renders_wide_graphemes_within_narrow_padded_widths` cover columns 1–5. Default empty text/padding1/1, padding mutation, background and cache behavior remain covered by native/frozen tests. [Q2 proof](../q2-tui-components-proof.md).


Source: `packages/tui/src/components/text.ts` (120 lines). Rust:
`crates/pi-tui/src/components/text.rs`.

Tests: `crates/pi-tui/tests/text.rs`,
`crates/pi-tui/tests/differential_components.rs::text_render_matches_typescript`.

## Exported symbols

| TypeScript export | Rust item | Tests |
|---|---|---|
| `class Text` | `struct Text` | `tests/text.rs` (all), differential |
| `constructor(text = "", paddingX = 1, paddingY = 1, customBgFn?)` | `Text::default()` (`""`, 1, 1), `Text::new(text, padding_x, padding_y)`, `Text::with_background(...)` | padding/background tests, differential |
| `setText` | `Text::set_text` | `caches_render_until_text_or_width_changes` (including same text) |
| `setPadding` | `Text::set_padding` | `padding_change_invalidates_cache_only_when_changed` |
| `setCustomBgFn` | `Text::set_custom_bg_fn` | `background_change_invalidates_cache` |
| `invalidate` | `Component::invalidate` | cache tests |
| `render(width)` | `Component::render` | all |

## Branches

| TypeScript branch | Rust branch | Tests |
|---|---|---|
| cache hit on text + width | `Option<(usize, Vec<JsString>)>` stores the last width and lines; private text changes only through invalidating setters | `caches_render_until_text_or_width_changes`, `padding_change_invalidates_cache_only_when_changed`, `background_change_invalidates_cache` |
| empty or whitespace-only text returns `[]` | `text.encode_utf16().all(is_js_whitespace_unit)` (no trim allocation) | `renders_nothing_for_empty_or_whitespace_text` |
| tabs replaced by three spaces | `replace('\t', "   ")` | `wraps_words_and_expands_tabs`, differential |
| Fit margins to wrapped rows, including the two-column probe at `59bd7eefb` | `build_lines` → [`render_padded_lines`](padded-lines.md) | `suite_core::padded_lines`, `text_render_matches_typescript` |
| word wrap via `wrapTextWithAnsi` | `wrap_text_with_ansi` | `wraps_words_and_expands_tabs`, differential |
| margins + background padding vs plain space padding | `pad_to_width` | padding/background tests, differential |
| top/bottom padding lines (background-aware) | `build_lines` empty lines | `applies_background_to_content_and_padding_lines` |
| `result.length > 0 ? result : [""]` | final fallback in `render` | not reachable with non-empty text; documented below |

## Behavioral notes

- Differential cases cover padding 0/1/2, background on/off, tabs, CJK, and
  embedded newlines; rendered lines are compared byte-for-byte.
- Cache hits return owned copies without calling the background callback. Same-text
  and same-background setters invalidate the cache; unchanged padding does not.
- `Text::default()` matches the source defaults; `Text::new` requires explicit
  padding values because Rust has no optional arguments.

## Gaps / exclusions

- The `result.length > 0 ? result : [""]` fallback is unreachable: non-empty
  text always produces at least one content line. Kept for source parity.
- JavaScript callers passing non-string text or negative/fractional padding are
  excluded by the typed Rust API (decision 2026-08-12).

## Discrepancies

None found.
