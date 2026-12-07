# Coding-agent truncation constants

This specification covers the public coding-agent truncation constants.

## What it must do

- [x] Expose `DEFAULT_MAX_LINES` from `pi_coding_agent::core::tools::truncate` with value `2_000` and type `usize`.
- [x] Expose `DEFAULT_MAX_BYTES` from `pi_coding_agent::core::tools::truncate` with value `10 * 1024` and type `usize`.
- [x] `GREP_MAX_LINE_LENGTH` in `pi_coding_agent::core::tools::truncate` has the value `500`
  and the type `usize`. `truncation_constants::truncation_constants_match_values_and_export_boundaries`.
  Supervisor answer to an ask_questions request, 2026-12-07.
- [x] Re-export `DEFAULT_MAX_LINES` and `DEFAULT_MAX_BYTES` from
  `pi_coding_agent::core::tools` and the crate root.
- [x] In `pi_agent_core::harness::utils`, `DEFAULT_MAX_LINES` is `2_000`, `DEFAULT_MAX_BYTES`
  is `10_240`, and `GREP_MAX_LINE_LENGTH` is `500`.
  `truncate::constants_and_default_options_match_source`.
  Supervisor answer to an ask_questions request, 2026-12-07.

The `usize` mapping is the approved typed non-negative truncation-limit boundary for these exact source constants. It does not generalize to arbitrary JavaScript `number` values.

## Out of scope

`TruncationResult`/`TruncationOptions`, `truncateHead`, `truncateTail`, `truncateLine`, truncation algorithms, formatting behavior, runtime validation, tool behavior, filesystem/session behavior, dependencies, Cargo.lock, protocol behavior, and unrelated exports remain excluded.

## Implementation inventory

- `crates/pi-coding-agent-tool-support/src/core/tools/truncate.rs` — direct constants and existing formatter wrapper.
- `crates/pi-coding-agent-tools/src/core/tools/mod.rs` — mixed tools-index export boundary.
- `crates/pi-coding-agent/src/lib.rs` — mixed crate-root export boundary.

## Tests

- `crates/pi-coding-agent/tests/truncation_constants.rs::truncation_constants_match_values_and_export_boundaries`
  imports all three direct constants and the two supported re-exports. It checks their `usize`
  type and exact values.

## Traceability

- [Coding-agent truncation constants traceability](../porting/traceability/coding-agent-truncation-constants.md)
