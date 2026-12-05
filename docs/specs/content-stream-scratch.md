# Valid content-stream scratch preservation

Preserve valid runtime output properties from pinned Anthropic Messages, shared OpenAI Responses consumers, and `packages/coding-agent/examples/extensions/custom-provider-anthropic/index.ts`. [Traceability](../porting/traceability/ai-types.md) records the bounded representation and producer proof.

## What it must do

- [x] Preserve optional numeric `index` on text, thinking, and tool-call content in complete event serde round trips, including the source example's `text_start` block with index 3.
- [x] Preserve optional tool `partialJson` verbatim; constructors leave both fields absent. Use the existing JS-number serialization convention for indices, without restricting them to integers.
- [x] Shared Responses tool starts retain initial `partialJson`; deltas accumulate and parse it; arguments.done replaces it and emits only an additional suffix; output_item.done removes it before tool end.

## How it works

- [Shared content representation](../porting/traceability/ai-types.md)
- [Anthropic lifecycle and remaining proof boundaries](../porting/traceability/anthropic-messages.md)
- [Responses lifecycle and consumers](../porting/traceability/openai-responses-shared.md#native-tool-scratch-lifecycle)
- [Completions lifecycle](../porting/traceability/openai-completions.md#native-completions-scratch)

## Implementation inventory

- `crates/pi-ai/src/types.rs`: optional content fields and constructor absence.
- `crates/pi-ai/src/api/anthropic_messages.rs`: source-matching scratch lifecycle.
- `crates/pi-ai/src/api/openai_responses_shared.rs`: native tool scratch authority and start/delta/done lifecycle.
- `crates/pi-ai/src/api/openai_responses.rs` and `crates/pi-ai/src/api/openai_codex_responses.rs`: failure cleanup at the owning provider boundary.
- Existing workspace struct literals: mechanical `None` initialization only.

## Tests asserting this spec

- `crates/pi-ai/tests/openai_responses_shared.rs`: tool argument parsing and scratch removal on completion and malformed final arguments.

- `crates/pi-ai/tests/types.rs`: complete valid-event serde round trips and absent-field defaults.
- `crates/pi-ai/tests/anthropic_messages.rs`: existing 27 adapter behavioral tests.

## Known gaps (current cycle)

- [ ] Anthropic Messages start/delta snapshots retain indices and accumulated tool JSON; stop removes scratch before end snapshots: no automated test since the TS oracle removal.
- [ ] Anthropic Messages errors before block stop remove scratch before error/result snapshots, retaining parsed arguments, text, thinking, usage, and source error ownership: no automated test since the TS oracle removal.
- [ ] An unfinished tool retains its buffer on successful Responses completion; provider failures remove it before error/result in Responses and Codex: no automated test since the TS oracle removal.
- [ ] Completions start/delta snapshots retain native `partialArgs` and binary64 `streamIndex`; stream finalization or provider error removes them before end/error snapshots. Fractional indices address distinct interleaved tools without integer narrowing: no automated test since the TS oracle removal.
- [ ] Verify full provider event content, including `index` and `partialJson`: no automated test since the TS oracle removal.
- [ ] Responses start, delta, and arguments.done suffix behavior beyond the native final-argument tests: no automated test since the TS oracle removal.

- Keep source-absent customInput behavior removed only where explicitly traced.
- See the [custom Anthropic example](example-custom-anthropic.md).

## Out of scope

Other backend scratch unions, live provider traffic, SDK/reader visibility, and changes to timestamp/error ownership. Valid output fields are not typed-input exclusions.
