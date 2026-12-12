# EventStream traceability

## Native streaming — 2026-12-12

Spawned built-in providers and lazy forwarders pause between chunks when 16 snapshots are pending. One input can emit several events. This bounds the backlog in chunks, not bytes. The producer resumes when the reader drains events, requests the result first, or drops the stream. Dropping the reader discards pending snapshots; it does not replace provider cancellation or iterator return.

`complete` and `complete_simple` consume the stream and release intermediate events. In contrast, a borrowed `result()` must allow later iteration, so it retains all events while waiting. Cancelling that wait restores pacing. Synchronous `push` and inline parser calls do not wait for a reader. No RPC event fields change.

`openai_responses::backlog` checks immutable snapshots, replay after `result()`, and Linux peak RSS for delayed iteration and completion with 1,024 scripted SSE deltas.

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
