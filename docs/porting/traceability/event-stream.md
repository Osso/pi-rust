# EventStream traceability

## Public Rust behavior — 2026-12-12

- Borrowed `EventStream::result()` does not consume events. If a caller awaits it before iteration, all events remain available in order. It does not restore events that the caller already read.
- `complete` and `complete_simple` return the final result without exposing intermediate events. On the direct compat path, an explicit `end(Some(message))` can supply that result without any events, and a stream failure returns an error. Lazy forwarding still requires a forwarded terminal event to settle its result on normal completion; see [lazy stream semantics](api-lazy.md#semantics).

## Native implementation — `4a0009151`

The spawned Anthropic Messages, Google client, OpenAI Completions, OpenAI Responses, OpenAI Codex Responses, and Faux paths opt into pacing, as does each lazy forwarder. Each paced queue pauses at a checkpoint when it has at least 16 pending events. This is a threshold per queue, not a hard event or byte limit: one input can emit multiple events, and some paths read the next input before the checkpoint. Synchronous `push` and parsers driven inline with an unpaced sender do not wait for a reader.

The completion methods in `ModelsCollection` and compat drain their owned streams before reading the result. A pending borrowed `result()` wait bypasses pacing so the producer can finish without a concurrent reader. When the last such wait is cancelled, pacing applies again. Dropping a paced reader discards its queue and releases a producer waiting for capacity; it does not cancel the provider or return the underlying iterator. No RPC event fields change.

Native test coverage added in this commit:

| Case | Test source |
|---|---|
| Ordered replay of unchanged partial snapshots after `result()` (80 scripted SSE deltas) | `crates/pi-ai/tests/openai_responses/backlog.rs` |
| Linux peak RSS for delayed iteration and compat `complete` (1,024 scripted SSE deltas per case) | `crates/pi-ai/tests/openai_responses/backlog.rs` |
| Direct compat completion with an explicit result and no events, or with a stream failure (both completion methods) | `crates/pi-ai/tests/models/streaming_and_cost.rs` |
| Cancelled result wait restores pacing; reader drop releases a capacity wait | `crates/pi-ai/tests/event_stream.rs` |

Source: `packages/ai/src/utils/event-stream.ts` at the current source lock.
Rust: `crates/pi-ai/src/utils/event_stream.rs`.
Tests: `crates/pi-ai/tests/event_stream.rs`; current-pin oracle in `differential_event_stream.rs`.

## Symbols and proof

| TypeScript | Rust | Proof |
|---|---|---|
| `EventStream`, `push`, `end`, `fail`, `next`, `result` | `EventSender`, `EventStream` | Existing queue, end-without-result, failure, and result tests; `terminal_event_completes_waiting_reader_and_ignores_later_pushes` proves the terminal single-reader path. |
| FIFO event buffer | `VecDeque<T>` | `drains_a_large_buffer_in_fifo_order` drains 100,000 buffered events in order. |
| `createAssistantMessageEventStream` completion event | `create_assistant_message_event_stream` | Existing assistant stream tests and the current-pin differential. |

VERIFIED — Rust already uses an O(1) FIFO queue, and `push` marks a terminal event complete before notifying the consumer. The added single-reader test proves that `next()` returns the terminal event, then `None`, and later pushes do not enter the stream.

VERIFIED — `differential_event_stream::` passes with Node v26.11.1.

GAP (typed-boundary class; parent decision): TypeScript can create multiple async iterators over one stream. Rust exposes one non-Clone `EventStream` and `next(&mut self)`, so simultaneous readers are not representable. Keep the single-reader API; do not add a multi-reader carrier.
