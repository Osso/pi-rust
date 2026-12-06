# Codex Daybreak Blue

The bundled Daybreak extension follows the [common source pin](../porting/source-lock.json). Branch coverage is mapped in its [traceability](../porting/traceability/codex-daybreak.md).

## What it must do

- [x] Register `/daybreak` with exact command text; support blue/off/query/usage, main-thread restrictions, selection notifications and editor clearing.
- [x] Restore the last recognized session custom entry and update active/inactive status on session start and model selection.
- [x] For supported Codex providers and eligible request model ids, merge `access_programs.cyber = daybreak_blue`; preserve other request properties and raw UTF-16 values.
- [x] Keep the program off by default and leave unsupported or child requests unchanged; warn on nonobject payloads only when the program is enabled, the request is from the main thread, and the request provider is supported.

## How it works

- [Module traceability](../porting/traceability/codex-daybreak.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/codex_daybreak.rs` — command, state, persistence and request hook.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/mod.rs` — first-party factory registration.
- `crates/pi-coding-agent/src/main_runner.rs` — first-party name inventory.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/codex_daybreak.rs`:
  - `codex_daybreak_command_selects_queries_and_persists`, `codex_daybreak_commands_refuse_unsupported_providers_but_allow_off`, `codex_daybreak_children_refuse_commands_and_do_not_restore` — command description, notifications, status changes, editor clearing, and exact custom-entry writes through the extension API.
  - `codex_daybreak_inactive_selection_uses_request_model_id`, `codex_daybreak_requests_merge_and_preserve_payload_values`, `codex_daybreak_request_guards_precede_nonobject_warnings` — eligible providers and request model ids, guard order, exact warning text, payload merging and raw UTF-16 preservation.
  - `codex_daybreak_restores_latest_recognized_entry_for_pooled_request`, `codex_daybreak_restores_selection_after_session_tree`, `codex_daybreak_restores_an_entry_before_a_compacted_loaded_slice` — history restoration, explicit off override, and request provider independent of selected model.
- `crates/pi-coding-agent/tests/bundled_extensions_commands.rs::registers_all_small_extensions_under_source_ids` — first-party registration.

## Known gaps (current cycle)

None within scope.

## Out of scope

Live provider access and pathological/runtime fault shapes are excluded by the lane task and repository parity bar.
