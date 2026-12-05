# Custom Anthropic extension example

Opt-in Rust-native counterpart of pinned `coding-agent/examples/extensions/custom-provider-anthropic/index.ts`. [Traceability](../porting/traceability/example-custom-anthropic.md) records implementation and proof.

## What it must do

- [x] Ignore streamed tool JSON that parses to null, an array or a scalar: keep the prior object arguments, emit the normal `toolcall_delta`/`toolcall_end` events and finish with `done` (re-pin `258073c32`; [delta](../porting/traceability/cli-example-delta-258073c32.md)).

See Known gaps for the requirements that no longer have automated tests.

## How it works

- [Per-module proof and branch map](../porting/traceability/example-custom-anthropic.md)

## Implementation inventory

- `crates/pi-coding-agent/examples/extensions/custom_provider_anthropic.rs`: embeddable registration and native Provider/OAuth implementation.
- `crates/pi-coding-agent/examples/extensions/custom_provider_anthropic/request.rs` and `crates/pi-coding-agent/examples/extensions/custom_provider_anthropic/stream.rs`: example-specific conversion, headers and SDK event handling.
- `crates/pi-ai/src/api/anthropic_sdk.rs` and `crates/pi-ai/src/api/anthropic_messages.rs`: existing SDK request/HTTP and SSE decoder primitives, exposed without behavior changes.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/support/custom_anthropic_lifecycle.rs::nonobject_tool_arguments_are_ignored_while_streaming`: null, arrays and scalars produce a completed tool-call event with empty object arguments and no `partialJson`.

## Known gaps (current cycle)

- [ ] Register two exact model definitions under `custom-anthropic`, custom API `custom-anthropic-api`, OAuth/provider display name and API-key environment binding without autoloading; preserve source registration adapter's configured-key checks, source labels and missing-env errors: the lifecycle test fixture verifies provider name and registration path only.
- [ ] Generate 32-byte PKCE, notify the exact authorization URL, prompt once, split `code#state`, exchange/refresh tokens, return access token and expiry minus five minutes; forward callback/fetch/status failures: no automated test since the TS oracle removal.
- [ ] Match API-key/OAuth headers, identity/system prompts, tool casing, messages/images/tool-result grouping, cache control and reasoning budgets: no automated test since the TS oracle removal.
- [ ] Preserve literal producer `index` and `partialJson` lifecycle: first matching source index, removal only at block stop, catch removes indices but retains partial JSON, successful unclosed blocks retain scratch; malformed JSON retains last valid object arguments: the lifecycle test verifies removal of `partialJson` at block stop for nonobject input. Other cases remain untested.
- [ ] Send SDK-compatible HTTP authentication headers, body and events; keep the four approved native transport defaults ([decision and wire proof](../porting/traceability/example-custom-anthropic.md#approved-native-transport-defaults)): no automated test since the TS oracle removal.

- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

Default SDK/CLI/bundled extension registries, real credentials, live network/login/config/DB, dependency installation, final verification gates. Invalid JavaScript input types excluded only at existing typed boundaries; valid model events are not excluded.
