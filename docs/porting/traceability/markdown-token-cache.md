# Markdown token cache

Pinned source: `packages/tui/src/components/markdown-token-cache.ts` at `258073c32` (47 lines). Rust implementation: `crates/pi-tui/src/components/markdown/mod.rs`, `TokenRenderCache`, `render_cached_tokens`, and `render_and_wrap_token`.

The helper reuses a token's wrapped output only when its width, serialized token fingerprint, and following token type match the prior render. Otherwise it renders and ANSI-wraps the token again; image lines bypass wrapping. The Rust implementation has the same cache key and image-line rule. This extraction is performance-only; tests must assert rendered output and state changes, not callback counts or cache internals.

| Behavior | Rust path | Proof |
|---|---|---|
| Cache invalidation after text, width, padding, theme, or explicit invalidation changes | `Markdown::{set_text, set_padding, set_theme, invalidate}`, `render_cached_tokens` | `incremental_text_change_updates_rendered_output`, `mermaid_mode_changes_invalidate_cached_tokens`; full Markdown target 92/92 |
| Image rows are not ANSI-wrapped | `render_and_wrap_token` | Whole-module audit; this behavior pre-dates the extracted helper and remains in the Rust path |

Status: done. The extraction adds no runtime behavior, public API, or dependency.
