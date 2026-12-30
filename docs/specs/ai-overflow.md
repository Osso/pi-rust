# AI context overflow classification

This feature classifies provider errors and completed usage that mean the model input exceeded a context or request-size limit. The source is `packages/ai/src/utils/overflow.ts`. See [traceability](../porting/traceability/overflow.md) for the source-to-Rust map.

## What it must do

- [x] Match provider context-overflow phrases and the accepted HTTP 413 request-size formats.
- [x] Recognize OpenCode Go's `decoded body exceeds <digits> bytes` request-size error (HTTP 400). Match it case-insensitively at word boundaries, without a provider or status-code restriction. Reject unrelated 400 errors and partial matches.
- [x] Treat bodyless HTTP 400 errors as overflow only for Cerebras; the general HTTP 413 rule applies regardless of provider.
- [x] Do not classify rate limits or service-unavailable errors as overflow when they overlap an overflow phrase. This includes HTTP 503 (`503 ...`, `<name> API error (503): ...`) and `Service unavailable:` inside a provider body after a status prefix; these take the normal retry path (`overflow::does_not_treat_http_503_with_an_overflow_phrase_as_overflow`).
- [x] Ignore the ` [credential errors: ...]` list that CLIProxyAPI appends about its other accounts. On 2026-12-30 the word "rate limit" in it hid a `request_too_large`: no compaction ran and the sub-agent ended in the middle of its task (`overflow::other_proxy_accounts_do_not_hide_a_request_size_error`).
- [x] Detect silent overflow when input plus cache-read and cache-write tokens exceed the context window.
- [x] Detect a length stop with zero output when input fills at least 99% of the context window.

## How it works

- [Overflow traceability](../porting/traceability/overflow.md)
- [Provider restriction recovery](provider-restriction-recovery.md)

## Implementation inventory

- `crates/pi-ai/src/utils/overflow.rs` — ordered patterns and usage-based classification.

## Tests asserting this spec

- `crates/pi-ai/tests/overflow.rs` — native provider, status, and usage cases.

## Known gaps (current cycle)

None for the approved typed input boundary.

## Out of scope

Malformed JavaScript runtime message shapes and numeric extremes follow the project parity gap policy.
