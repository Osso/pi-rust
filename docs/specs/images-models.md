# Image model collection

The image model collection resolves provider auth, refreshes dynamic catalogs, and dispatches image generation. The frozen source is `packages/ai/src/images-models.ts`. See [traceability](../porting/traceability/images-models.md) for the full behavior map.

## What it must do

- [x] Preserve provider insertion order when replacing providers, and return the last-known model catalog synchronously.
- [x] Resolve auth for the requested image model. Explicit API key, header, and environment values win per field. An empty auth `baseUrl` does not replace the model endpoint.
- [x] Share an in-flight catalog refresh. Keep the last-known catalog on failure, preserve an existing `ModelsError`, and wrap other failures as `model_source`.
- [x] Return image error output for unknown providers and auth failures. Dispatch generation when auth is not configured.
- [x] Convert a rejected generation from an unconfigured provider into an image error result.
- [x] If a refresh callback throws before it returns a promise, reject that refresh, keep the old catalog, clear the in-flight refresh, and allow a later refresh to retry.

## How it works

- [Image model collection traceability](../porting/traceability/images-models.md)
- [Auth resolution contract](auth-resolution.md)

## Implementation inventory

- `crates/pi-ai/src/images_models.rs` — collection, auth application, refresh, and generation dispatch.
- `crates/pi-ai/tests/images_models.rs` — native behavioral tests.
- `crates/pi-ai/tests/differential_images_models.rs` — pinned-source provider and request comparisons.

## Tests asserting this spec

- `crates/pi-ai/tests/images_models.rs::registers_providers_and_reads_models_synchronously`
- `crates/pi-ai/tests/images_models.rs::resolves_auth_and_merges_it_into_requests_with_explicit_options_winning`
- `crates/pi-ai/tests/images_models.rs::returns_error_results_for_unknown_providers_and_still_dispatches_unconfigured_auth`
- `crates/pi-ai/tests/images_models.rs::refreshes_dynamic_providers_with_in_flight_dedupe`
- `crates/pi-ai/tests/images_models.rs::returns_an_error_result_when_an_unconfigured_provider_rejects`
- `crates/pi-ai/tests/images_models.rs::retries_after_refresh_callback_panics_synchronously`
- `crates/pi-ai/tests/differential_images_models.rs::unauthenticated_image_rejection_matches_frozen_error_result`
- `crates/pi-ai/tests/differential_images_models.rs`

## Known gaps (current cycle)

No pending gap remains in the e731bb033 re-pin behavior.

## Out of scope

Live provider requests are not required; use injected provider callbacks and the pinned source oracle.
