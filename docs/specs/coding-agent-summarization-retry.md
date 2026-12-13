# Coding-agent summarization retry

The summarization retry helper retries transient provider error responses while creating a coding-agent summary. Frozen source: `packages/coding-agent/src/core/compaction/summarization-retry.ts`. See the [behavior trace](../porting/traceability/coding-agent-summarization-retry.md).

## What it must do

- [x] Make one initial summary request; retry only returned assistant messages that the provider classifier marks transient.
- [x] Use base delays of 2, 4, and 8 seconds with no more than 25% positive jitter; a provider `retryAfterMs` delay wins when it is longer. Stop after three retries and return the last response.
- [x] Do not retry rate-limit or deterministic provider error responses.
- [x] If the signal is already aborted or aborts during a delay, do not make another request and return the last response to normal summary handling.
- [x] Propagate a rejected summary request without retrying it.

## How it works

- [Summary retry behavior and proof](../porting/traceability/coding-agent-summarization-retry.md)
- [Rejectable stream acquisition](../porting/traceability/stream-acquisition.md)
- [Compaction rate-limit cooldown](compaction-retry.md)

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/compaction/summarization_retry.rs` — transient-response retry policy and jittered delay sampling.
- `crates/pi-coding-agent-tools/src/core/compaction.rs` — summary request call site.
- `crates/pi-coding-agent/tests/compaction_generation.rs` — summary behavior, classification, retry bound, and abort integration tests.
- `crates/pi-coding-agent-tools/src/core/compaction/summarization_retry.rs` — delay-bound and rejected-request unit tests.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/compaction_generation.rs`
- `crates/pi-coding-agent-tools/src/core/compaction/summarization_retry.rs`

## Known gaps (current cycle)

- [x] Targeted unit and summary-generation tests pass; see the [behavior trace](../porting/traceability/coding-agent-summarization-retry.md).
- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

- The shorter regeneration after `Length` is a [rolling compaction summary rule](coding-agent-compaction.md#what-it-must-do), not a transient provider retry.
- Rate-limit cooldown parsing and automatic-compaction cooldown state; see [compaction retry](compaction-retry.md).
- Approved gap: OS entropy failure shape is unreachable/untestable; do not add a fallback.
