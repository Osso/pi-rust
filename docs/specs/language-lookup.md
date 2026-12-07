# Theme language lookup

[Theme traceability](../porting/traceability/theme.md).

- [x] Lowercase JS extension units; return a named language for explicit extension-map keys, otherwise no language.
- [x] On a grammar failure, return plain or Markdown-styled lines.
- [x] At the interactive write-result boundary, catch renderer errors and discard stale output.
- [x] Preserve renderer callback error data and streaming call history.
- [x] Render unknown extensions without highlighting.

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
- `crates/pi-coding-agent/tests/edit_tool_preview.rs::write_streaming_preview_keeps_output_and_native_path_error_across_callbacks`
  checks partial, repeated, and final render calls, native hyperlink error data, and recovery.
- `crates/pi-coding-agent/tests/edit_tool_preview.rs::write_unknown_extension_renders_tool_output_without_syntax_colors`
  checks the visible text and tool output color after a change from a known to an unknown extension.

Arbitrary non-string API input types remain excluded. Approved Mathematica/R grammar gaps remain unchanged.
