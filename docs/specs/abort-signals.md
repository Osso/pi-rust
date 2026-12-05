# Reason-bearing abort signals

One shared native signal carrier implements Node AbortController/AbortSignal semantics. [Semantics and proof](../porting/traceability/shared-abort.md).

## What it must do

- [x] Distinguish undefined-before-abort from supplied null, false, numbers, native UTF-16 text, arrays and objects; retain only the first reason.
- [x] Preserve Error versus DOMException versus plain-object branding without inferring a class from name/message fields.
- [x] Default omitted/undefined abort reasons to the AbortError DOMException with Node's message/code; timeout produces TimeoutError DOMException.
- [x] Forward any's first reason synchronously; deliver one-shot listeners in source order and honor removal during dispatch.
- [x] Retained add_listener registrations survive dropped ListenerId owners until abort/removal/signal destruction; remove_listener takes the identity explicitly. Drop-scoped AbortSubscription remains distinct.
- [x] Await cancellation without lost wakeups; retain composite sources and release subscriptions/timers with their owners.
- [x] Validate timeout's binary64 integer/uint32 domain with exact Node errors; normalize accepted oversized timer delays like Node.
- [x] Share NativeNodeError from pi-js-compat::node_error, with no old core re-export. Preserve native human fields and arbitrary metadata; omit error.stack.
- [x] Combine abort signals with zero, one or multiple inputs. An already aborted input causes immediate cancellation. Explicit cleanup stops propagation.
- [x] Codex SSE header fetch validates the timeout before fetch, receives the literal combined signal, and detaches combined listeners after header completion. Body completion never fabricates a signal abort; header timeout exposes TimeoutError DOMException to fetch and the frozen caller-facing timeout message.

- [x] Anthropic OAuth token requests use an independent 30s timeout signal through fetch/body; reason-derived wrapping retains TimeoutError/code23 and native Error metadata/raw value formatting. Rust trait caller cancellation is not substituted for that frozen deadline.

- [x] OpenAI/Anthropic SDK fetch wrappers retain their own signal and default abort reason, deliberately discard caller custom reasons as pinned SDKs do, clear header timers after fetch, and preserve caller listeners after completion. Their connection timeout classification consumes branded fetch rejections and native cause/value conversion.

- [x] Bundled Codex hosted tools expose custom timeout Error reasons and synchronous caller reasons. Web search rejects pre-abort before invoking its worker and converts only non-Error reasons to its generic abort message; image generation still invokes its worker. Clear timers at completion without breaking retained caller forwarding.

- [x] Google SDK child signals discard caller custom reasons but preserve lifecycle; send/body non-Error failures use JSON text.

- [x] Auth callbacks, credential operations, queued mutations and storage locks retain the actual signal reason instead of manufacturing a generic cancellation. Legacy OAuth refresh catches use Error.message or shared JS String(value), preserve the original cause, and propagate conversion failures. [Boundary proof](../porting/traceability/auth-types.md).

- [x] Combine abort signals with zero/single-input identity and synchronous reason forwarding, including first pre-aborted input order.
- [x] Discarding the wrapper while retaining its signal does not stop propagation. Combining signals requires no async runtime.

## How it works

- [Carrier API, consumer audit and proof](../porting/traceability/shared-abort.md).

## Implementation inventory

- `crates/pi-js-compat/src/abort.rs` — shared controller, signal, branded reason and subscription capabilities.
- `crates/pi-js-compat/src/node_error.rs` — single native error-record authority.
- `crates/pi-agent-core/src/harness/types.rs` — native IO rejection uses the shared error type.
- `crates/pi-coding-agent-models/src/core/model_catalog_cache.rs` — shared error import only in this slice.
- `crates/pi-ai/src/utils/abort_signals.rs` — literal multi-input listeners and explicit cleanup.

## Tests asserting this spec

- `crates/pi-js-compat/tests/abort_signal.rs` — native threaded wakeup and lifetime tests.
- `crates/pi-ai/tests/abort.rs` — zero, one and multiple inputs, cleanup and pre-aborted inputs.
- `crates/pi-ai/tests/abort.rs::combine_preserves_single_identity_and_first_preaborted_reason`: zero/single signal identity and first pre-aborted input reason.
- `crates/pi-ai/tests/abort.rs::combine_retained_signal_forwards_first_reason_inline_without_runtime`: synchronous UTF-16 reason forwarding after wrapper drop, without a runtime.

## Known gaps (current cycle)

- [x] Migrate production consumers off tokio_util CancellationToken; no compatibility aliases or token fallback.
- [x] Propagate supplied reasons through Node IO nested causes and coding/provider consumers. Audit of every frozen `signal.reason`/`throwIfAborted` reader at the pin: harness `readFile` keeps the reason as the AbortError `cause` (`pi-agent-core::abort_reasons::in_flight_file_abort_preserves_supplied_reason_in_nested_node_cause`); agents-core child construction forwards it to the child signal (`agents_core_runtime::spawn_agent_fails_if_parent_turn_aborts_during_child_construction`); claude-memory-enrich reports an Error reason and otherwise `operation aborted` (`claude_memory_enrich_lifecycle::pre_aborted_signal_reports_its_error_reason_without_starting_a_child`); Codex hosted tools, auth, SDK wrappers and Google are the rows above. Write/edit/ask-secret/browser-cli throw fixed messages and auto-compaction discards the message once aborted, so the reason is not observable there; Mistral is retired.

## Out of scope

- Invalid JS runtime input types excluded by the typed Rust API; JSON/native Error/DOMException reasons remain supported.
- JS object identity/mutation-through-returned-reference and error.stack text follow the approved deviations in AGENTS.md.
