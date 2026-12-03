# Markdown token cache

Pinned source: `packages/tui/src/components/markdown-token-cache.ts` at `258073c32` (47 lines). Rust implementation: `crates/pi-tui/src/components/markdown/mod.rs`, `TokenRenderCache`, `render_cached_tokens`, and `render_and_wrap_token`.

The helper reuses a token's wrapped output only when its width, serialized token fingerprint, and following token type match the prior render at the same index. Otherwise it renders and ANSI-wraps the token again; image lines bypass wrapping. The Rust implementation moves the matching owned cache entry into the next cache and clones its lines only into the returned output. The full render cache stores width and lines without a text copy: private text changes invalidate it, while an identical-text setter preserves it. These ownership changes are performance-only; tests must assert rendered output and state changes, not callback counts or cache internals.

| Behavior | Rust path | Proof |
|---|---|---|
| Identical text preserves full rendered output; appends and width changes refresh it; returned lines are owned | `Markdown::{set_text, render}` | `identical_text_keeps_render_cache_but_append_and_resize_refresh_it`, `native_markdown_raw_syntax_and_cached_lines_match_source` |
| Matching tokens survive streaming edits; width, padding, theme, and explicit invalidation retain their prior behavior | `Markdown::{set_text, set_padding, set_theme, invalidate}`, `render_cached_tokens` | `streaming_markdown_reuses_unchanged_tokens_but_theme_change_invalidates_them`, `component_lifetimes_match_the_frozen_modules`, `incremental_text_change_updates_rendered_output`, `mermaid_mode_changes_invalidate_cached_tokens` |
| Image rows are not ANSI-wrapped | `render_and_wrap_token` | Whole-module audit; this behavior pre-dates the extracted helper and remains in the Rust path |

Status: done. The extraction adds no runtime behavior, public API, or dependency.
