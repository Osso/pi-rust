# Codex Daybreak traceability

Source: `packages/coding-agent/extensions/codex-daybreak/src/index.ts` at common pin `4f9e6f8a4`. Rust: `crates/pi-coding-agent-extensions/src/bundled_extensions/codex_daybreak.rs`.

| Frozen symbol / branches | Rust | Proof |
|---|---|---|
| factory, command description, handlers, per-extension state | `codex_daybreak_extension` and startup registry | `suite_extensions::codex_daybreak::codex_daybreak_matches_frozen_handlers_and_wire_payloads` |
| object classification, three providers, four Blue model ids | `apply_request`, `is_codex_provider`, `applies_to` | frozen differential supported base/gc/team and unsupported provider/model cases |
| child id (including empty), requires-agent-id gate | `is_child_runtime` | child/empty/required cases |
| status off/active/inactive and selection info/warning | `update_status`, `notify_selection` | command, session-start and model-select outputs |
| persisted latest recognized blue/null, skip wrong type/customType/invalid data | `read_persisted_program` | restore-blue with unrelated and invalid later entries; explicit-null override |
| `session_start` and `session_tree` restore the selected branch | `restore_program` | `codex_daybreak_restores_selection_after_session_tree` |
| empty query, trim/case, blue/off/usage, provider refusal, editor clear | `apply_command`, registered wrapper | differential command vectors |
| request guards; nonobject warning before model eligibility; `event.model` rather than selected pool model | `apply_request` | malformed payloads, restricted selected model with eligible request model, pooled-request frozen case |
| access_programs merge/replace with exact arbitrary values | `apply_request` | existing object, array replacement, missing object, raw UTF-16 property values |
| persistence object `{cyber: daybreak_blue or null}` | `apply_command` | exact entry data/order in all mutating command cases |

## Proof ledger

- RED: `/tmp/bundled-daybreak-red.log`: missing first-party registration after invoking the real frozen oracle.
- Tests use private in-memory session branches and no provider calls. The oracle loads unmodified frozen source.
- Gap: pathological input shapes/runtime races/OS faults follow the shared user-observable parity bar; ordinary object payloads remain exact UTF-16 and insertion ordered.

## Re-pin to `258073c32` (2026-11-24)

`readPersistedProgram` uses `readSessionHistoryReverse`, so it can find the newest `codex-daybreak` entry before a compacted loaded slice. The Rust reader uses `core::session_history::read_session_history_reverse`; `is_codex_provider` remains limited to the three source providers and does not inherit codex-fast's new custom Responses support. The 15-case frozen handler differential verifies that custom providers remain rejected and that an eligible pooled request uses `event.model`. `codex_daybreak_restores_an_entry_before_a_compacted_loaded_slice` verifies compacted-history restore, and `codex_daybreak_restores_selection_after_session_tree` verifies branch restore after `/tree`; both pass.

- GREEN at `013dbdc71`: all 13 frozen differential cases pass (`/tmp/bundled-daybreak-green.log`). Both new TS oracles pass strict no-emit with the pinned compiler inside the mandatory sandbox (`/tmp/bundled-new-oracles-types.log`). New Rust/TS lines reviewed against the readability checklists. The first-party registration assertion exposed its missing expected `/daybreak` name; its expected list is updated without changing production behavior.
