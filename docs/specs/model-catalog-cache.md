# OpenRouter model catalog cache

Frozen `packages/coding-agent/src/core/model-catalog-cache.ts` supplies startup catalogs and explicit refreshes. [Traceability](../porting/traceability/model-catalog-cache.md) records current proof boundaries.

## What it must do

- [x] Cached identity, costs, modalities and positive finite limits are validated without dropping unknown properties or replacing native UTF-16.
- [x] OpenRouter routing overrides spread top-level fields; when both values for a field are non-null objects and not arrays, merge their properties one level deep. Otherwise, the override value replaces the inherited value.
- [x] Freshness and completion use separate clock evaluations even without a cache. Invalid completion dates reject with RangeError before temporary-file creation or publication.
- [x] The timer aborts rather than racing the operation. An injected fetch ignoring its signal may still succeed after five seconds; timeout errors retain the actual request/delay cause. Clear the timer on every settled path.
- [x] Startup returns bundled models unless a valid cache is younger than seven days; future timestamps are fresh. Stale valid caches retain their cached count.
- [x] Bundled models win ID collisions; new duplicate IDs keep the first fetched model.
- [x] Refresh maps tool-capable models, reasoning/image support, per-million pricing and fractional limits, then filters models through the cache validator before publication. A cost that overflows to Infinity is rejected; negative zero remains signed on valid models in memory and JSON serialization projects it to zero.
- [x] Successful refresh atomically writes the unmerged fetched catalog with the completion-time timestamp and memoizes the merged catalog.
- [x] Terminal HTTP, missing/empty data and malformed JSON produce frozen error messages.
- [x] Request/refresh wrapping preserves branded nested Error causes, plain values, native human text and original error properties. Plain objects with message fields are not Errors; String conversion failures propagate their actual TypeError.
- [x] Public ensure wraps response-body read failures in the refresh error, preserves the raw rejection (including null, false and plain objects) as a nested cause, and does not retry nonretryable values. Runtime JS stack omission remains user-approved.
- [x] Retry HTTP429/5xx at most twice; stop on success or permanent HTTP400. Preserve enumerable retry metadata in returned nested errors.
- [x] Retry eligible transport failures with constructor-based TypeError checks. Trim HTTP whitespace and join repeated Retry-After values. Retry waits reject on abort with the original reason.
- [x] Preserve rename/mkdir primary errors and cleanup failure context, including actual Node filesystem cause metadata. Failed writes do not publish models.
- [x] Exact exponential jitter, future-date Retry-After calculations using the same injected wall clock as admission, and deterministic fractional-wait Node timer truncation.

## Startup and CLI consumers

- [x] Normal startup loads the disk/bundled catalog before constructing registries and uses the registry and disk cache for list-models.
- [x] `pi architect` loads the disk/bundled catalog before entering its service; a catalog load error stops startup. (The standalone Supervisor startup path no longer exists.)
- [x] Registries use the same memoized OpenRouter authority and re-read it on refresh; existing registry snapshots do not update implicitly.
- [x] Select the cache root per call and keep the module and registry lifetime consistent, including raw names, unknown properties and model JSON key order.
- [x] `--refresh-models` forces refresh even with a fresh cache, prints fetched/cached/bundled/merged counts and cache path, then exits. Offline mode rejects the attempted network refresh instead of serving a cached substitute (the success summary is tested with an injected fetch; the offline path runs the CLI).
- [x] The flag is recognized as a boolean, has its frozen help entry and is plain metadata only without print/mode overrides. Other Args/help rows retain separate proof scope.

## How it works

- [Current module mapping and proof](../porting/traceability/model-catalog-cache.md).

## Implementation inventory

- `crates/pi-coding-agent-models/src/core/model_catalog_cache.rs`: one process-wide module state, shared by public startup/refresh/getter functions and ModelRegistry. Cache path is recomputed on each startup/ensure call; isolated state objects used by tests take a path per operation, not a stored path.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/main_process.rs::architect_loads_the_model_catalog_before_entering_its_service`: an unusable cache root stops `pi architect` with the catalog error; a usable one reaches the service's credential check.
- `crates/pi-coding-agent/tests/differential_model_catalog_cache.rs`: typed cached models preserve raw names and unknown fields and reject invalid IDs and null known fields.
- `crates/pi-coding-agent/tests/model_registry.rs::model_override_merges_nested_openrouter_routing_fields_and_request_payload`: routing merge and outgoing request field.
- `crates/pi-coding-agent/tests/differential_model_catalog_cache.rs::catalog_gap_startup_freshness_and_cached_counts`: absent, invalid, future, fresh, exact-boundary and stale caches.
- `crates/pi-coding-agent/tests/differential_model_catalog_cache.rs::catalog_gap_refresh_merges_bundled_and_first_duplicate_but_persists_all`: precedence, unmerged disk content and merged memo.
- `crates/pi-coding-agent/tests/differential_model_catalog_cache.rs::catalog_gap_maps_filters_and_serializes_network_models`: mapped model, fractional limits, overflow rejection and signed zero.
- `crates/pi-coding-agent/tests/differential_model_catalog_cache.rs::catalog_gap_completion_clock_and_invalid_timestamp`: independent clock samples and invalid completion date rejection.
- `crates/pi-coding-agent/tests/differential_model_catalog_cache.rs::catalog_gap_terminal_http_and_payload_errors`: exact HTTP, missing-data, empty-data and syntax errors.
- `crates/pi-coding-agent/tests/differential_model_catalog_cache.rs::catalog_gap_plain_transport_and_body_rejections_keep_raw_causes`: null, false and plain object rejections without retry.
- `crates/pi-coding-agent/tests/differential_model_catalog_cache.rs::catalog_gap_branded_nested_transport_and_coercion_error`: branded cause tree, UTF-16 message, properties and coercion failure.
- `crates/pi-coding-agent/tests/differential_model_catalog_cache.rs::catalog_gap_http_retries_stop_on_success_permanent_error_or_third_attempt`: transient/permanent HTTP sequences, retry metadata, shared signal and timer cleanup.
- `crates/pi-coding-agent/tests/differential_model_catalog_cache.rs::catalog_gap_transport_retry_uses_constructor_not_mutable_name`: mutable name does not affect transport retry eligibility.
- `crates/pi-coding-agent/tests/differential_model_catalog_cache.rs::catalog_gap_retry_after_whitespace_repetition_and_abort_during_delay`: normalized header values, deadline admission and abort cause.
- `crates/pi-coding-agent/tests/differential_model_catalog_cache.rs::catalog_gap_deadline_cancels_signal_without_racing_fetch`: late success and abort-aware request failure.
- `crates/pi-coding-agent/tests/differential_model_catalog_cache.rs::catalog_gap_failed_rename_leaves_memo_and_cleans_temp`: rename metadata and removal of temporary cache.
- `crates/pi-coding-agent/tests/differential_model_catalog_cache.rs::catalog_gap_failed_mkdir_keeps_primary_and_cleanup_errors`: mkdir metadata, unlink failure and unchanged catalog.
- `crates/pi-coding-agent/tests/differential_model_catalog_cache.rs::catalog_gap_refresh_flag_is_boolean_and_plain_metadata`: Args, metadata mode and help row.
- `crates/pi-coding-agent/tests/differential_model_catalog_cache.rs::catalog_gap_cli_startup_and_registry_lifetime`: child CLI list and offline failure; isolated registry probe asserts forced refresh summary, snapshot refresh, dynamic root and lossless model JSON.
- `crates/pi-coding-agent-models/src/core/model_catalog_cache.rs::retry_gap_tests::catalog_retries_use_injected_clock_jitter_and_truncated_timer_waits` — future date and fractional jitter produce attempts at 0, 899 and 1461 ms.
- `crates/pi-coding-agent-models/src/core/model_catalog_cache.rs::retry_gap_tests::catalog_retry_admission_rejects_wait_at_injected_deadline` — no retry at the injected deadline.

## Known gaps (current cycle)

None.

## Out of scope

Live provider requests are excluded from lane verification.
