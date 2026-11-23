# Markdown token cache

Pinned source: `packages/tui/src/components/markdown-token-cache.ts` at `258073c32` (47 lines). Rust implementation: `crates/pi-tui/src/components/markdown/mod.rs`, `TokenRenderCache`, `render_cached_tokens`, and `render_and_wrap_token`.

The helper reuses a token's wrapped output only when its width, serialized token fingerprint, and following token type match the prior render. Otherwise it renders and ANSI-wraps the token again; image lines bypass wrapping. The Rust implementation has the same cache key and image-line rule. This extraction is performance-only; tests must assert rendered output and state changes, not callback counts or cache internals.

| Behavior | Rust path | Proof |
|---|---|---|
| Cache invalidation after text, width, padding, theme, or explicit invalidation changes | `Markdown::{set_text, set_padding, set_theme, invalidate}`, `render_cached_tokens` | Markdown component output tests; focused re-pin tests pending |
| Image rows are not ANSI-wrapped | `render_and_wrap_token` | Existing terminal-image/Markdown renderer tests; audit pending |

Status: partial until focused Markdown target and audit pass. No new public API or dependency.
