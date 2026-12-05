# Coding-agent truncation

Port `packages/coding-agent/src/core/tools/truncate.ts` at immutable `258073c32`, including re-pin changes through `e731bb033`. This tool contract is distinct from [agent-core truncation](truncation.md).

## What it must do

### Head and tail limits
- [x] Preserve UTF-16 content through the source Buffer encoding/decoding boundaries and return complete truncation metadata.
- [x] Count lines without a final LF. Exclude that LF from the byte-fit check, but keep it in returned content and byte counts when the content fits.
- [x] For nonnegative integer limits, preserve source limit precedence, whole-line selection, oversized-line handling, and UTF-8 suffix decoding. If an overlong line precedes only blank lines, retain its byte-limited suffix when room remains.

### Single-line truncation
- [x] Compare UTF-16 length, then truncate at the requested integer boundary without retaining a high surrogate that would split a valid pair; append `... [truncated]`.
- [x] Preserve the default line length and marker.

## How it works

- [Traceability](../porting/traceability/coding-agent-truncate.md) maps source branches to Rust behavior and tests.
- Shared constants and UTF-16 slicing come from [agent-core truncation](truncation.md).

## Implementation inventory

- `crates/pi-coding-agent-tool-support/src/core/tools/truncate.rs` — coding-agent head/tail results and line truncation.
- `crates/pi-agent-core/src/harness/utils/truncate.rs` — shared limits and surrogate-safe `slice_head`.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/coding_agent_truncate.rs`
- `crates/pi-coding-agent/tests/lossless_session.rs`

## Known gaps (current cycle)

Rust keeps its infallible API for the approved out-of-domain numeric cases (fractional byte limits and negative limits).

## Out of scope

- Invalid JavaScript runtime input types that typed Rust APIs cannot represent.
