# model-selector.ts

Authority: common-pin331-line `coding-agent/src/modes/interactive/components/model-selector.ts`. Rust: `crates/pi-coding-agent-ui/src/modes/interactive/components/model_selector.rs`. [Contract](../../specs/model-selector.md).

| Frozen surface | Native representation / behavior | Proof |
|---|---|---|
| constructor :58–142 | real inherited Container with typed Input/list/text handles; actual ModelRegistry.refresh/get_error/get_available execute synchronously, publication/requestRender deferred | actual frozen-class/native-registry scenarios in `differential_model_selector`; initial snapshots have no model rows/render request |
| loadModels :145–184 | available snapshot, current-first stable provider sort, scoped entries included only when refreshed and not disabled, min-clamped current/index selection | file mutated after registry construction, before selector construction; refreshed scoped name, malformed models.json, no configured models; disabled scoped entry removed by re-pin differential |

| getAvailable catch :157–169 | Vertex ADC homedir → get_env_api_key → has_auth → has_configured_auth → get_available propagate NativeNodeError as Result; selector consumes the error after deferred publication | `differential_model_selector_nss`: forced getpwuid_r EIO in isolated source/native children, exact one-render error row |
| sortModels :187–199 | current-first, provider localeCompare, stable source order within provider |14 refreshed models and current zeta model before alpha |
| scope/filter :202–239 | source initial scope, retained search child, current reset on scope change, changed non-empty query selects the first match; exact trimmed/case-insensitive provider/id queries rank ahead of fuzzy ties; clearing clamps the prior selection | all/scoped/tab, multi-character query, empty/no-match/raw-surrogate query; pinned differential verifies first-match selection |
| updateList :242–297 | ten-row window/scroll count, source selected/checkmark/provider/name/error/no-results rows | >10 models; narrow/zero widths; raw refreshed human model.name; scoped rows retained on load error |
| handleInput/select :300–326 | shared keybindings; refilter only when input changes the query; scope tab remains active when scoped entries are filtered out; empty-list guards, wrapping arrows, callback only | source/native arrows/tab/confirm/cancel, direct actual Input.submit, no results/no callback; pinned differential verifies unchanged-query cursor and disabled-only scope tab |
| getSearchInput/focus | live Rc Input; shared filtered/index state feeds onSubmit without reborrowing parent | direct setter does not silently filter; direct submit reads selected model; raw units/focus retained |
| inherited Container | add/remove/clear, render and invalidation operate on mounted children | extra child removal, clear before deferred publication, detached live Input still submits after clear |

## Representation and proof

Scope selects the all-model or scoped rows. Filtered selection shares immutable owned models with those rows; there is no extra active catalog copy or duplicate provider/id fields. Public rendering and callback scope are unchanged; existing `differential_model_selector` covers scope switching, filtering, rendering and selection callbacks.

## Removed pre-repin contracts

Deleted old-only SettingsManager/theme constructor parameters, refresh-status row/fields, default-model persistence in handleSelect, dispose calls, separate mutable-input getter and hand-assembled render/invalidate paths. Source has none. `tests/model_selector.rs` was replaced by the actual frozen class differential: its valid sort/scope/confirm/cancel/no-match/wrap/raw contracts remain covered; old save-default assertions contradicted frozen behavior.

## Source ordering discrepancy retained

Input typed before deferred publication is not automatically re-filtered when initialSearchInput was absent: rows populate with the full available snapshot even though search text already changed. When initialSearchInput was present, the constructor continuation filters that captured initial string, not later input text. Both cases compare actual source snapshots; no guard or helpful repair is added.

## Re-pin e731bb033: exact provider/id ranking

**VERIFIED (source change `862b4e990`):** model filtering now uses shared `searchModels`; an exact trimmed, case-insensitive `provider/id` query moves that model to the first result when fuzzy scores tie.

- **VERIFIED:** `exact-provider-id-ranks-first` uses overlapping `openai` and `openai-codex` providers with `openai-codex/gpt-5` current, then searches ` OpenAI/GPT-5 `. The current-source differential passes with the exact `openai/gpt-5` result first (`/tmp/pi-rust-repin3/modes/model-selector-green.log`).
- **VERIFIED:** before the Rust helper, the exact-provider case kept `openai-codex/gpt-5` selected instead of the exact `openai/gpt-5` result (`/tmp/pi-rust-repin3/modes/model-selector-red-exact-provider.log`).

## Proof ledger

Artifacts `/tmp/pi-rust-repin-lossless-interactive/`: `model-selector-red.log` reproduces immediate population, old refresh row and missing inherited tree; `model-selector-green.log` passes all nine scenarios. `model-selector-nss-source.log` proves actual frozen ModelRegistry's fallible ADC path: one render with `A system error occurred: uv_os_homedir returned EIO (i/o error)`. `nss-eio.c/.so` and `model-selector-nss-probe.mts` reproduce in a child only; no live credentials/network involved.

Vertex catch RED/GREEN: `model-selector-nss-red.log` / `model-selector-nss-green.log`; RED rendered “No matching models”, GREEN matches frozen EIO rows exactly. `vertex-model-tests.log`: selector class differential, list-models differential and 41 resolver tests GREEN. Re-pin `258073c32`: `differential_model_selector::model_selector_refresh_loading_input_and_render_match_frozen_registry` passes 1/1 with search reset, unchanged-query cursor, disabled scoped-entry removal, and disabled-only scope switching; UI and agent Clippy pass. `ModelRegistry::is_model_disabled` arrived in merge `0813ec8aa` (session-runtime `b8a45a511`). Parent owns final independent/workspace gates.
