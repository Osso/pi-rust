# RPC types traceability

Frozen source: `packages/coding-agent/src/modes/rpc/rpc-types.ts` at current pin `258073c32` in [source-lock.json](../source-lock.json). This module contains declarations only. The re-pin narrows `Model<any>` to `Model<Api>` and removes the unused `RpcCommandType` alias; neither change alters runtime wire behavior. The native records represent declared branches; actual external wire logic is separately literal JsValue in [RPC mode](rpc-mode.md) and [RPC client](rpc-client.md).

| Frozen lines/type | Native capability | Behavioral proof |
|---|---|---|
|20–80 `RpcCommand` | All32 declared variants, every required/optional field, raw message/path/id strings, client id appended last | `rpc_types::parses_every_*`, command serialization test; old-only `get_available_thinking_levels` is explicitly rejected after its RED |
|89–99 `RpcSlashCommand` | Shared `SlashCommandInfo` and source enum; description omission, source metadata | `serializes_slash_commands_and_omits_absent_descriptions`; real frozen-server `get_commands` getter proof |
|105–117 `RpcSessionState` | All12 fields; raw names/paths/id; declared `number` counts are f64, not u64; shared number serialization | State field-order/omission test; `session_count_numbers_follow_the_declared_number_type` RED→GREEN; actual frozen-server state getter |
|125–225 `RpcResponse` | Native known-envelope construction; raw JsString ids/commands/errors and optional raw JsValue data distinguish null from omission | Envelope serialization/parsing tests; lossless unit tests; actual process RPC mode. Client correlation now returns raw JsValue without this DTO conversion |
|234–266 `RpcExtensionUIRequest` | All9 methods; raw UTF-16 in every string/id; optional fields omitted; numeric timeouts use shared formatting | All9 exact-wire request serializations; `declared_ui_strings_preserve_every_utf16_unit_when_decoded` covers every method after real scalar-buffering RED |
|274–277 `RpcExtensionUIResponse` | Value, confirmed and cancelled branches; raw id/value; `cancelled:false` rejects on decode/serialize because declaration requires true | All3 branch parsing; raw-unit test; `ui_cancellation_requires_the_declared_true_literal` RED before validation |
|Former `RpcCommandType` alias (removed at 258073c32) | No wire/runtime counterpart; Rust retains an internal `command_type` helper and 32-entry `COMMAND_TYPES` for serialization | Type-only source delta; native command branches and serialization tests cover the runtime command set |

## Boundaries and exclusions

- `ThinkingLevel`, queue modes, streaming behavior, notification types and widget placements reuse their declared shared enums. Model records in protocol state/response data use the domain Model; the client-specific declared ModelReference/ModelInfo shapes are separate and preserve ordered extras.
- Native serde record parsing is a declared-branch projection, not frozen runtime routing. Process ingress stays JsValue. Mixed UI answer properties, invalid runtime types, raw unknown command types and arbitrary echoed ids are handled by the raw mode/client authorities, never normalized through the enum decoder.
- Command provider/model-id strings now remain JsString on the wire too (`set_model_command_keeps_raw_string_fields_on_the_wire`, genuine prior scalar-rejection RED). Domain Model metadata's separate opaque-scalar approval is not used to narrow the client transport.
- `RpcResponse.command` remains optional JsString for the frozen unknown-type error path whose undefined command is omitted; non-string external command echoes use the mode's raw envelope rather than this DTO.
- The type-only source has no runtime branches or source bugs to classify. Actual process behavior and approved deep-return gaps are listed in the corresponding client/mode traces.

Historical proof ledger: `/tmp/pi-rust-repin-lossless-interactive/rpc-client-proof-ledger.md`. Current pin `258073c32` adds no runtime branch to this declaration-only file; `suite_modes rpc_types::` passes 15/15, and frozen-server getters pass 2/2 (`/tmp/pi-rust-repin2/cli/logs/rpc-client-focused-*`). The earlier whole-pair proof is retained as a [historical checkpoint](../rpc-client-proof.md).
