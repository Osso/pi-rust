# markdown.ts — Q2 frozen re-pin

Authority: [4f9e6f8a4](../source-lock.json), 937 lines. Rust: `crates/pi-tui/src/components/markdown/{mod,lexer,tokens}.rs`. Contract/proof: [components](../../specs/tui-components.md), [Q2](../q2-tui-components-proof.md).

| Frozen symbol / branch | Rust / behavioral proof |
|---|---|
| DefaultTextStyle | color/background/bold/italic/strike/underline; differential_markdown ANSI style cases and native markdown styling tests |
| MarkdownTheme | all 14 required styles, optional code highlighter and indent; native markdown plus render differential |
| MarkdownOptions | preserveOrderedListMarkers / preserveBackslashEscapes only; native plus differential option corpus |
| constructor / setText / setPadding / setTheme / invalidate / render | Rust methods; `repin_components::component_lifetimes_match_the_frozen_modules` directly compares frozen snapshots and callback side effects |
| same text/padding/theme guards | no cache invalidation; lifecycle differential and concrete highlighter output counters |
| per-token caching | next token type, content width and serialized token fingerprint; unchanged top-level code token reused during streaming; explicit invalidation/theme change discards token caches |
| default style prefix | cached sentinel prefix; lazy default context avoids calling default foreground style inside heading/quote contexts; exact callback counts in lifecycle differential |
| strict strikethrough / HTML comments / partial closing fences | lexer + renderer; native markdown tests and frozen token/render corpus |
| heading, paragraph, text, code, list, table, blockquote, hr, HTML, space, unknown-token text | render_token; native 69-test markdown target and differential_markdown corpus |
| escape/text/nested paragraph/strong/em/del/code/link/image/br/HTML inline branches | render_inline_tokens; token and ANSI render differentials, nested style restoration and hyperlink capability tests |
| list markers, tasks, loose/nested lists, code/quote children, continuation indentation | render_list; native list matrix and frozen render corpus |
| table natural widths, wrapping, padding, separators, narrow widths | render_table; native and frozen render corpus |
| image protocol lines | skip width wrapping/margins; markdown_isimageline_regression plus render differential |

The Rust marked lexer is an internal implementation of the frozen third-party parser, not an exported Marked facade. Tokens are serialized only for differential tests. Removed later-only LaTeX tokens/extensions/renderer, public Marked/Tokens facade, transform/renderLatex options and obsolete math/transform tests. Frozen `$x$` is literal Markdown text. User/assistant consumers no longer install transforms; broader consumer lifetime re-pin remains Q13.

Native boundaries: token fields, source/mask/link keys, regex captures, renderer/cache lines and theme inputs/outputs use `JsString`; cursors/ranges are UTF-16 units. The shared `JsRegex` preserves legacy/Unicode rule flags. JSON token fingerprints match the source-defined `JSON.stringify` cache key, not a rendering encoding. Intl dictionary segmentation retains its approved ICU4X adaptation. Driver-owned animation concerns belong to editor/loader, not Markdown.

Mutants disabling reuse, invalidating on edits, violating theme identity, or eagerly invoking default foreground styling are killed by lifecycle behavioral tests. Full Q2 evidence and approved domain exclusions are linked above.

## Q2 findings correction

`MarkdownOptions` derives Default: both frozen booleans remain false; no rendering semantics changed. Mandatory clippy derivable_impls failure removed.

## Native UTF-16 migration

`raw_markdown` compares 64 frozen marked token streams and 176 frozen Markdown scenarios (including cached renders): high/low surrogates, astral pairs, mixed combining text, heading/strong/em/strict-del/code, links/definitions, lists/tasks, tables/escaped pipes, HTML, indented code and breaks. Source RED: astral strong text retained literal `**` until code-point delimiter lengths were restored; native cursor/range arithmetic stays in units. Actual `cargo test -j4 -p pi-tui --test raw_markdown` compiles the whole library and passes. Dedicated raw styling/highlighter callback/cross-update cache scenarios and legacy test consumers remain pending; older scalar proofs above are not native proof.

## Re-pin 258073c32 delta

The pinned renderer now strips non-SGR terminal controls before lexing and replaces tabs afterward. It shrinks horizontal padding at narrow widths, emits a spacing row after a list before a heading/fence, preserves an empty ordered marker and a parent bullet before a nested list, and renders blockquotes without borders when the width cannot fit them. Partial closing-fence detection accepts up to three spaces before the opener and final partial marker. Table columns keep a two-cell floor for wide graphemes when it fits, measure empty columns at their minimum width, honor GFM alignment, and restore enclosing styles around wrapped cells. `markdown-token-cache.ts` and `table-cell.ts` are helper modules; Rust keeps token caching in `Markdown` and puts cell padding in `markdown/table_cell.rs`. `terminal-controls.ts` maps to the crate-private `terminal_controls` module. See [token-cache](markdown-token-cache.md), [table-cell](table-cell.md), and [terminal-controls](terminal-controls.md).

| Pinned behavior | Rust path | Behavioral test |
|---|---|---|
| Strip OSC/CSI/control bytes and keep SGR | `terminal_controls::strip_terminal_controls`, `render_content` | `strips_terminal_controls_but_preserves_sgr_and_content` |
| At `59bd7eefb`, choose margins from rendered token rows, not hidden comment text; preserve cache width per rendering pass | `render_content` → [`render_padded_lines`](padded-lines.md) → `render_cached_tokens` | `suite_core::padded_lines`, `render_matches_typescript_markdown_component` |
| Shrink padding; return stable empty output | `render_content`, `Component::render` | `shrinks_horizontal_padding_to_fit_narrow_markdown_widths`, `returns_a_stable_empty_line_for_comment_only_markdown` |
| Empty ordered markers, nested-list parent marker, list spacing | `ordered_list_marker`, `render_list`, `render_token` | `preserves_the_source_marker_of_an_empty_ordered_item`, `keeps_the_parent_bullet_when_a_nested_list_is_the_first_child`, `separates_a_list_from_a_following_heading_or_code_fence` |
| Indented partial closing fence | `has_partial_closing_fence`, `trim_partial_closing_fence_text` | `stabilizes_partial_closing_fence_rendering` |
| No quote border below width 3 | `render_token` blockquote branch | `omits_blockquote_borders_when_the_viewport_cannot_fit_them`, `renders_deeply_nested_blockquotes_without_exploding` |
| Wide/empty columns, GFM alignment, wrapped styles | `render_table`, `wrap_cell_text`, `pad_table_cell` | `keeps_wide_character_columns_visible_when_a_long_cell_wraps`, `keeps_empty_table_columns_within_the_available_width`, `table_cells_follow_left_center_and_right_alignment`, `wrapped_table_code_does_not_color_the_next_cell`, `wraps_table_links_without_leaking_link_style_into_borders_or_plain_cells`, `wraps_links_in_blockquote_tables_and_restores_quote_style` |
| Incremental text changes produce fresh rendered output | `set_text`, `render_cached_tokens` | `incremental_text_change_updates_rendered_output` |

Proof: `cargo test -p pi-tui --test markdown` passes 92/92; `cargo clippy -p pi-tui --all-targets -- -D warnings`, `cargo fmt --all -- --check`, and `python3 scripts/source-inventory.py` pass. Source inventory remains 846 files and 202,480 lines. The historical Q2 corpus remains separate proof; this section maps the re-pin delta tests.

## Re-pin e731bb033 delta (2026-11-26)

HTML rendering now removes every `<!-- ... -->` comment while keeping visible text around comments. An unclosed comment is removed through the end of that HTML token. Table width allocation detects wide graphemes in each rendered column and uses a two-cell floor only for columns that contain one, when the floors fit. `markdown.rs` covers mixed/unclosed comments; `differential_markdown.rs` compares those cases, a 10-column wide-cell table, general CSI controls, and the long bare-URL case against the current source. Proof: `cargo test --offline -p pi-tui --test markdown --test differential_markdown` passes 93 native and 2 differential tests. The `pi-tui` check and Clippy (`--all-targets -- -D warnings`) pass; fmt check and source inventory pass.
- Recorded gap (w33): pinned Marked's reverse inline-queue scan strips a task checkbox from the first `[x]`-prefixed table cell inside a task item instead of the item paragraph; Rust strips the paragraph prefix. Rare (task item containing a table whose cell starts with `[x]`).

## W97 corrections against 0da55c1d3

| Pinned behavior | Rust path | Frozen renderer regression (`differential_markdown`) |
|---|---|---|
| A loose task item keeps its checkbox and label on the same line | Block `text` creates the inline token array; `resolve_inline` appends the label tokens after the checkbox | `loose-task-list` compares the exact three rendered lines for two tasks separated by a blank line |
| A reference uses the destination unescaped at its definition | `def` unescapes the definition; `output_link` uses it unchanged, and `link` unescapes inline destinations before calling `output_link` | `reference-link-backslash` compares exact OSC 8 output, including the backslash before the dot |

## Re-pin 7c6278248: quoted-list colors (`accfe2884`)

`packages/tui/src/components/markdown.ts:623` restores the enclosing inline style prefix after the independently styled list marker. Rust `render_list` does the same when a style context is present. Continuation indentation and list prefixes outside that context are unchanged.

`markdown::keeps_marker_and_text_colors_distinct_in_quoted_lists` asserts all three rendered ANSI lines captured from TS at `7c6278248f5a997c54d8743adc965a7bd2f542af`: palette color 33 for unordered and ordered markers and palette color 42 for their text, including the wrapped continuation. The pinned `markdown-quoted-list.test.ts` passes in xterm. RED: both first-line labels lacked the quote style after the marker reset. GREEN: the native Markdown target passes 94/94.
