# RPC types traceability

Frozen source: `packages/coding-agent/src/modes/rpc/rpc-types.ts` at pin `4d836f6c5` in [source-lock.json](../source-lock.json). The native records represent declared branches; actual external wire logic is separately literal JsValue in [RPC mode](rpc-mode.md) and [RPC client](rpc-client.md).

## Re-pin 4d836f6c5 additions

**VERIFIED (pinned source diff):** the command union adds TUI information/session controls, `list_sessions`, `clear_queue`, agent access, and tree navigation; `get_entries` gains `customType`; `get_tree` gains `branchSummarySkipPrompt`; `get_state` gains `extensionStatuses`; extension UI gains questions, answers, dismissal, and working-status events.

**VERIFIED (native mapping):** `RpcCommandBody`, `RpcSessionState`, `RpcExtensionUiRequestPayload`, `RpcExtensionUiResponsePayload`, and event records now carry these declared shapes. `RpcClient` already forwards event lines as raw `JsValue`.

**VERIFIED (Node v26.11.1 + Rust):** current-pin command and question-frame serialization tests pass in `suite_modes::rpc_types` (16/16); the mode and client traces prove the response/event wire use.

| Frozen lines/type | Native capability | Behavioral proof |
|---|---|---|
|20–80 `RpcCommand` | All53 declared variants, every required/optional field, raw message/path/id strings, client id appended last | `rpc_types::parses_every_*` and current-pin command tests pass in `suite_modes::rpc_types` (16/16); old-only `get_available_thinking_levels` remains explicitly rejected |
|89–99 `RpcSlashCommand` | Shared `SlashCommandInfo` and source enum; description omission, source metadata | `serializes_slash_commands_and_omits_absent_descriptions`; real frozen-server `get_commands` getter proof |
|105–117 `RpcSessionState` | All13 fields, including ordered `extensionStatuses`; raw names/paths/id; declared `number` counts are f64, not u64; shared number serialization | State field-order/omission test; `session_count_numbers_follow_the_declared_number_type` RED→GREEN; `rpc_extension_state_filters_custom_entries_and_keeps_live_statuses` proves a non-empty status map and clearing |
|125–225 `RpcResponse` | Native known-envelope construction; raw JsString ids/commands/errors and optional raw JsValue data distinguish null from omission | Envelope serialization/parsing tests; lossless unit tests; actual process RPC mode. Client correlation now returns raw JsValue without this DTO conversion |
|234–266 `RpcExtensionUIRequest` | All10 methods, including questions; raw UTF-16 in every string/id; question options preserve optional `preview`; absent fields are omitted; numeric timeouts use shared formatting | Exact-wire question request serialization passes in `rpc_types::parses_new_rpc_commands_and_serializes_questions_ui_frames`; `differential_rpc_mode::rpc_questions_dialog_round_trips_answers_and_request_options` compares frozen/native preview serialization; previous request method tests and raw-unit coverage remain |
|274–277 `RpcExtensionUIResponse` | Value, confirmed, answers, and cancelled branches; raw id/value and answer keys; `cancelled:false` rejects on decode/serialize because declaration requires true | Question answers serialization passes in `rpc_types::parses_new_rpc_commands_and_serializes_questions_ui_frames`; prior response branch parsing, raw-unit test, and cancellation-literal test remain |
|Former `RpcCommandType` alias (removed at 258073c32) | No wire/runtime counterpart; Rust retains an internal `command_type` helper | Current declaration tests pass in `suite_modes::rpc_types`; runtime behavior maps to the mode trace |

## Boundaries and exclusions

- `ThinkingLevel`, queue modes, streaming behavior, notification types and widget placements reuse their declared shared enums. Model records in protocol state/response data use the domain Model; the client-specific declared ModelReference/ModelInfo shapes are separate and preserve ordered extras.
- Native serde record parsing is a declared-branch projection, not frozen runtime routing. Process ingress stays JsValue. Mixed UI answer properties, invalid runtime types, raw unknown command types and arbitrary echoed ids are handled by the raw mode/client authorities, never normalized through the enum decoder.
- Command provider/model-id strings now remain JsString on the wire too (`set_model_command_keeps_raw_string_fields_on_the_wire`, genuine prior scalar-rejection RED). Domain Model metadata's separate opaque-scalar approval is not used to narrow the client transport.
- `RpcResponse.command` remains optional JsString for the frozen unknown-type error path whose undefined command is omitted; non-string external command echoes use the mode's raw envelope rather than this DTO.
- The type-only source has no runtime branches or source bugs to classify. Actual process behavior and approved deep-return gaps are listed in the corresponding client/mode traces.

Historical proof ledger: `/tmp/pi-rust-repin-lossless-interactive/rpc-client-proof-ledger.md`. Current pin `258073c32` adds no runtime branch to this declaration-only file; `suite_modes rpc_types::` passes 15/15, and frozen-server getters pass 2/2 (`/tmp/pi-rust-repin2/cli/logs/rpc-client-focused-*`). The earlier whole-pair proof is retained as a [historical checkpoint](../rpc-client-proof.md).

## Re-pin 293fea626 (RPC lane: 58ecce8b0, 5a1081110)
New no-args `detach_running_tool` command; success data has `detached: boolean`. Input requests optionally include `secret`; the server emits it only when true. Native command/UTF-16 request roundtrip tests and mode/client differentials cover the changes.

## Re-pin 180e365a9

`RpcSessionState.model_error` is an optional `JsString` serialized as `modelError` immediately after `model`. A missing-model state omits `model`, not JSON null; a selected-model state omits `modelError`. `serializes_session_state_in_ts_field_order_and_omits_undefined_fields` checks serialization and typed decoding; the [RPC state differential](rpc-session-state.md) compares actual current-pin process frames. VERIFIED (2026-11-30): `suite_modes rpc_types::` passes 16/16 (`/tmp/pi-rust-repin6/session/final-rpc-types.log`); both model-error and escalation process differentials pass in the 58/58 RPC filter.

## Re-pin 2e79847ce

`RpcExtensionUiUpdate` serializes the Supervisor escalation event in key order `type`, `id`, `review`; the actual-source RPC process differential compares this frame against the pinned mode.
