# Theme language lookup

[Theme traceability](../porting/traceability/theme.md).

- [x] Lowercase JS extension units; return a named language for explicit extension-map keys, otherwise no language.
- [x] On a grammar failure, return plain or Markdown-styled lines.
- [x] At the interactive write-result boundary, catch renderer errors and discard stale output.
- [ ] Preserve all renderer callback error data and streaming call history. No native test covers
  the full sequence.
- [ ] Render unknown extensions without highlighting. Native lookup tests return no language,
  but do not assert the rendered output for an unknown extension.

## Approved gap

2026-10-23 runtime-oddity exclusion: inherited Object.prototype extension lookups/native function projections are not reproduced. `HighlightLanguage` aliases `JsString`; no artificial non-string language value or TypeError remains. [Policy](object-prototype-lookups.md).

## Tests

- `crates/pi-coding-agent/tests/own_key_tables.rs::plain_object_tables_use_only_explicit_keys`
  checks that prototype-like extensions have no language.
- `crates/pi-coding-agent/tests/theme.rs::maps_file_paths_to_languages` checks named mappings,
  upper-case extensions, and unknown or missing extensions.
- `crates/pi-coding-agent/tests/theme.rs::failed_highlighter_returns_raw_lines_or_markdown_styled_lines`
  checks fallback after a highlighter failure.
- `crates/pi-coding-agent/tests/edit_tool_preview.rs::gap_e_write_result_reuse_and_cross_kind_errors`
  checks result reuse and native TypeError data for incompatible components.
- `crates/pi-coding-agent/tests/edit_tool_preview.rs::gap_e_write_interactive_result_boundary_catches_and_resets`
  checks error recovery and stale output across partial and final results.

Arbitrary non-string API input types remain excluded. Approved Mathematica/R grammar gaps remain unchanged.
