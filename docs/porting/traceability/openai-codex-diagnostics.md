# OpenAI Codex provider diagnostics traceability

Source files at pin `258073c32`: `packages/ai/src/api/openai-codex-diagnostics.ts`, `packages/ai/src/provider-diagnostic-event.ts`, `packages/ai/src/api/openai-codex-responses.ts`, `packages/ai/src/api/simple-options.ts`, and the public callback types in `packages/ai/src/types.ts`. Coverage rows: [diagnostics helper](../coverage.md), [event type](../coverage.md), [Codex Responses](../coverage.md), [simple options](../coverage.md), and [types](../coverage.md).

## Verified contract

- VERIFIED — a failed Codex SSE or WebSocket attempt emits one `phase: "error"` event when `onDiagnostic` is configured. A successful retry emits no extra event. Pre-request validation failures emit no event. An abort after a request attempt emits an `aborted` event.
- VERIFIED — each event records the 1-based attempt, actual transport (`sse` or `websocket`), non-negative elapsed milliseconds, and available HTTP status/response `Retry-After` delay. The WebSocket path updates the event transport after `auto` resolves to a concrete transport.
- VERIFIED — event metadata is bounded and metadata-only. The event does not include provider response bodies, prompts, generated content, credentials, or arbitrary headers. Upstream codes and request IDs must match the source allow-lists; request IDs use ASCII-only case folding and may also come from the source's fixed error-message patterns. Response header values use normalized `Headers` semantics, including joining duplicate values before validation.
- VERIFIED — immediate callback errors and future errors are reported with the same fixed warning and do not change the provider result. The future is detached from provider completion, matching the source's unawaited diagnostic callback.
- VERIFIED — `buildBaseOptions` forwards `onDiagnostic`, so `streamSimple` reaches the same provider callback.

## Rust mapping

| Source behavior | Rust representation | Proof |
| --- | --- | --- |
| Public `ProviderDiagnosticEvent` | `types.rs`: event, failure-kind and transport enums; `ProviderDiagnosticEvent` is included in the frozen public type witness. | `types::frozen_public_type_witness_round_trips_all_record_families` |
| Optional `StreamOptions.onDiagnostic` and immediate/future callback failures | `request.rs`: `OnDiagnostic`; `StreamOptions.on_diagnostic`; `CodexDiagnosticObserver::emit` isolates callback failures. | `diagnostic_callback_rejection_does_not_change_provider_failure` |
| Bounded metadata validation and request-ID extraction | `api/openai_codex_diagnostics.rs`: source-shaped code/ID validation and metadata extraction. | Four metadata unit tests (including JavaScript-compatible ASCII-only case folding); current-pin SSE and WebSocket differentials. |
| SSE attempt timing, response status, response `Retry-After` delay, HTTP/network/protocol failures | `api/openai_codex_responses.rs`: one observer spans each request attempt and emits at most once. | Current-pin SSE network/protocol and merged request-ID-header differentials; direct-current Retry-After 1500/0 and retry-attempt tests; native retry/abort tests. |
| WebSocket retry/failure and selected transport | `api/openai_codex_responses.rs`: per-attempt observer; `auto` records the selected transport before emission. | Current-pin WebSocket differential. |
| Simple API pass-through | `api/simple_options.rs`: `build_base_options` clones the callback into `StreamOptions`. | `simple_stream_forwards_diagnostic_events_matching_current_source` in the 48/48 common/direct-current Codex differential target. |

The existing `AssistantMessage.diagnostics` field reports message diagnostics. It is separate from provider-attempt events and is not a substitute for `onDiagnostic`.

## Proof commands

Run from the Rust repository with Node `v26.11.1` available at `/home/osso/.local/opt/node-v26.11.1-linux-x64`:

```text
PI_TEST_NODE_DIR=/home/osso/.local/opt/node-v26.11.1-linux-x64 cargo test -p pi-ai --test differential_openai_codex_responses diagnostic
PI_TEST_NODE_DIR=/home/osso/.local/opt/node-v26.11.1-linux-x64 cargo test -p pi-ai --test openai_codex_responses diagnostic
cargo test -p pi-ai --lib api::openai_codex_diagnostics::
cargo test -p pi-ai --test suite_core_1 differential_simple_options::
cargo test -p pi-ai --test suite_core_2 types::frozen_public_type_witness_round_trips_all_record_families
```

The differential test runs the unmodified locked TypeScript source through the dedicated diagnostics oracle. On 2026-11-25, the full Codex differential passed 48/48 and the native Codex target passed 48/48. The metadata-helper unit tests passed 4/4, the public event-type witness passed 1/1, and the simple-options unit/differential tests passed 4/4 and 2/2. Strict `tsc`, `cargo check -p pi-ai`, and all-target Clippy passed. Logs: `/tmp/pi-rust-repin2/ai-core4/`.

## Approved representation boundary

`OnDiagnostic` uses a synchronous `Result` around a boxed future because Rust callbacks can fail before they return a future or after it is polled. `StreamOptions.on_diagnostic: None` represents an absent callback. The Rust `Option<f64>` budget representation still cannot distinguish an explicit JavaScript `undefined` custom budget from an omitted budget; that separate `simple-options.ts` gap remains in its coverage row. Wrong-typed/exotic provider inputs and timer overflow are separate approved gaps in [Codex Responses traceability](openai-codex-responses.md).
