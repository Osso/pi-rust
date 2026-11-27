# Coding-agent list-models traceability

Frozen source: `packages/coding-agent/src/cli/list-models.ts` at `e731bb033`. Rust: `crates/pi-coding-agent/src/cli/list_models.rs`.

## Source contract

| Frozen branch | Native mapping | Proof |
|---|---|---|
| `listModels` reads `getAvailable()` and does not read or print `getError()` | `ListModelsRuntime::get_available`; the old `get_error` method and warning path are removed | `differential_list_models::list_models_matches_the_pinned_typescript_source` |
| Empty catalog and no matching search | Exact stdout guidance and no-match line | Same current-pin differential |
| Fuzzy search over `${provider} ${id}` | One concatenated native search key | Single-token cross-field fixture `opengpt` |
| Provider/model locale sorting, six headers, feature flags and UTF-16 padding | `render_model_table`, shared JS collation and `pad_end_utf16` | Current-pin output fixtures for sorting and Unicode identifiers |
| Search and registry failures | `JsString` search; the complete availability error propagates without list-layer output | `list_models_preserves_native_search_and_propagates_availability_failure_without_output` |
| Production startup diagnostics | Main reports model-registry diagnostics before calling `list_models`; the list module does not repeat them | Main startup diagnostics remain a separate caller behavior |

## Re-pin delta

The `e731bb033` diff removes the `getError()` warning from `list-models.ts`. The warning is not a list-module output contract. Rust now removes the matching registry method from `ListModelsRuntime` and does not emit warning text before `get_available()`.

The earlier `getError()` warning and redirected-stdout color proof applied to the previous pin. The stale direct-list warning test was removed. The separate startup diagnostic path remains outside this module and must not be deleted.

## Proof

- **VERIFIED (Rust, 2026-11-26):** `cargo test -p pi-coding-agent --test suite_modes differential_list_models` passes 2/2 current-pin differentials (`/tmp/pi-rust-repin3/cli-ext3/list-models.log`).
- The differential includes empty catalog, search, sorting, UTF-16 input and error propagation. No new dependency or API was added.
- Directories and package-install paths embedded in the empty-catalog guidance remain the existing documented substitution.
