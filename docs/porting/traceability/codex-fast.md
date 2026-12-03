# `codex-fast` extension traceability

Common pin: `4f9e6f8a4`. Source: `packages/coding-agent/extensions/codex-fast/src/index.ts`. Rust:
`crates/pi-coding-agent-extensions/src/bundled_extensions/codex_fast/mod.rs`.

| TypeScript symbol / branch | Rust item | Proof |
|---|---|---|
| `default` factory with `CodexFastOptions.authority` | `codex_fast_extension`, `CodexFastOptions`, `register` | `bundled_commands.rs::fast_queries_current_mode_without_side_effects`; differential description delta |
| `FastModeAuthority` shared across runtimes | `FastModeAuthority` (`Arc<Mutex<Option<FastServiceTier>>>`) | `fast_shares_authority_and_blocks_child_setters`; differential `child` |
| `supportsFastMode` (three Codex providers, plus non-built-in providers using `openai-responses`) | `supports_fast_mode` | differential built-in cases; targeted custom-relay API/provider matrix |
| `requestedFastMode` (`""`, `on`, `ultra`, `off`, invalid) | `handle_fast_command` (query), `requested_fast_mode` (setters) | approved `toggle` delta; differential `explicit`, `ultra`, `invalid-command`; behavioral command tests |
| `fastModeLabel` | `fast_mode_label` | differential notifications/statuses |
| `parsePersistedServiceTier` (`null`, `priority`, `ultrafast`, other) | `parse_persisted_service_tier` | differential `restore-ultrafast`, `persisted-null-over-config` |
| `readPersistedFastMode` (newest valid custom entry wins, including compacted ancestors) | `read_persisted_fast_mode` | differential `restore-ultrafast`, `persisted-null-over-config`; compacted-session test added |
| `readConfiguredFastMode` (`defaultCodexFastMode`) | `read_configured_fast_mode` | differential `restore-configured` |
| `persistFastMode` (`codex-fast-mode`, `{serviceTier}`) | `persist_fast_mode` | differential `explicit`, `ultra` |
| `updateFastStatus` (`fast`, `fast ultra`, unset) | `update_fast_status` | differential statuses; `codex_fast_status_reads_current_authority_and_display_override` checks live authority and supported/unsupported/missing display model |
| `handleFastCommand` (child guard, usage, provider guard, frozen toggle, notify, editor clear) | `handle_fast_command`, `report_fast_mode` | differential command cases, approved query delta; behavioral tests |
| `session_start` and `session_tree` restore + status | `restore_fast_mode` in `codex_fast_extension` | differential `restore-*`; `fast_restores_the_branch_selected_by_session_tree` |
| `model_select` status refresh | `on_model_select` handler | differential `model-switch` |
| `before_provider_request` injection uses the request's `event.model` and warns on non-object payloads | handler in `codex_fast_extension` | differential `ultra`, `non-object-payload`, and `pool-request-model` |

## Discrepancies / gaps

- `ExtensionApi::append_entry` receives the same JSON object; ordering and
  `serviceTier: null` match.
- Settings are read through `SettingsManager::get_merged_settings` (the Rust
  equivalent of `getMergedSettings`).

## Approved bare `/fast` query (2026-12-03)

- Empty or whitespace-only arguments report the shared authority's `Fast mode: off|on|ultra` and clear the editor, including in children and without a supported model. No authority write, custom entry, status update, or model message. The explicit setters retain the existing child and provider guards, persistence, and status behavior.
- [Approved delta](../deltas/bare-fast-query.json) records the frozen toggle result, the native query result, and the changed command description from TS counterpart `a9baeb0a2`. The same differential retains all 15 cases and compares all other fields to the unchanged frozen oracle. Native tests cover all three query results, whitespace, missing model, and shared child authority. Targeted `cargo check` and `cargo clippy --no-deps -D warnings` pass for both `pi-coding-agent-extensions` and `pi-coding-agent` (`suite_extensions` test target). Full dependency Clippy stops at an existing `needless_bool` in `pi-tui/src/autocomplete.rs:386`. Runtime proof is blocked by the missing locked `pi-delta-session-migration-uuid` checkout; source-inventory validation is blocked by the missing common `pi-rust-source-57306b4d8` checkout. Neither gate was bypassed.

## Re-pin to `258073c32` (2026-11-24)

Custom providers are supported only when `model.api == "openai-responses"` and the provider ID is not in `pi_ai::compat::get_providers()`; built-in OpenAI remains unsupported. Persisted mode restore uses `read_session_history_reverse` to find the newest valid entry before a compacted loaded slice, and `session_tree` rereads the selected branch. Request injection uses `event.model`, not the selected pool model. `fast_supports_custom_responses_relays_but_not_other_providers_or_apis`, `fast_restores_mode_from_a_compacted_ancestor`, and `fast_restores_the_branch_selected_by_session_tree` cover those cases; the 15-case frozen differential also covers a pooled request. All pass.

## Baseline display re-pin (2026-10-25)

Unsupported-provider warning now uses exact frozen "Fast mode requires a Codex provider"; existing differential RED was only that message.

## Re-pin proof ledger

- RED: `/tmp/bundled-fast-red.log` shows frozen handler mismatch (team-provider and warning text); `/tmp/bundled-fast-status-red.log` shows missing off-state callback.
- Whole-module audit preserves command metadata, validation/editor ordering, branch restore, configured defaults, request object injection, and callback display selection. Native owned values apply; pathological inputs/runtime races are outside the parity bar.
- GREEN at `9c81479b8`: both focused tests pass (`/tmp/bundled-fast-green.log`); 14 frozen cases plus live-status callback matrix. Targeted extension clippy is blocked by 7 existing errors in `pi-coding-agent-base` (`/tmp/bundled-ext-clippy.log`); no lint suppression or adjacent fix added. Changed Rust lines reviewed against the readability checklist.
