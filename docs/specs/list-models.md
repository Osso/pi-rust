# List models

Port pinned `cli/list-models.ts` at `e731bb033`. [Traceability](../porting/traceability/list-models.md) maps the console and registry boundaries.

## What it must do

- [x] Read available models without printing a registry load warning from this module; propagate an availability error without partial list output. Main startup owns its separate once-only diagnostics.
- [x] Print no-model guidance or no-match text as appropriate; search and human errors retain exact UTF-16 until the stdout/stderr boundary.
- [x] Fuzzy-match one concatenated provider/id key, including a single token spanning both fields; sort by provider then id with the shared locale comparison.
- [x] Print the six-column table one console line at a time, with source UTF-16 padding, token-count formatting and flags.
- [x] Empty/whitespace search keeps the catalog; do not duplicate main's model-registry diagnostics.

## How it works

- [Source branches and proof](../porting/traceability/list-models.md).

## Implementation inventory

- `crates/pi-coding-agent/src/cli/list_models.rs`: literal ordered console writes through the existing CLI IO-trait pattern, synchronous registry reads and table formatting.
- `crates/pi-coding-agent/src/main_runner.rs`: production StdioListModelsIo caller; preserves NativeNodeError through CallbackError.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/main.rs::list_model_output_tests::list_models_empty_no_match_and_availability_error` — empty guidance, raw UTF-16 no-match/error text and no partial console output on availability failure.
- `crates/pi-coding-agent/tests/main.rs::list_model_output_tests::list_models_table_order_flags_padding_and_search` — literal per-line table, sorting, UTF-16 width, token counts, flags, combined search token and blank search.

## Known gaps (current cycle)

- [x] Final Clippy and integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` passes (2026-12-04) and the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

- Fetching live provider catalogs; availability is supplied by ModelRegistry.
- Provider/model IDs remain scalar under the common-pin approval; display model names are not part of the table.
