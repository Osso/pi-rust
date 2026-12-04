# Model pool

Frozen source: `packages/coding-agent/src/core/model-pool.ts` at pin `258073c32` (331 lines). The pool is configured by the top-level `models.json` `pools` map and uses the model registry for membership/auth and the SDK for member requests.

## Behavior and native mapping

- `ModelPools::configure` resolves exact `provider/model` references from the filtered registry catalog, selects the first matching identity, then rejects it if its provider or API is `pool`; it does not search later duplicates. It preserves member order, omits pools with no resolved members, and returns diagnostics.
- Synthetic models use provider/API `pool`, configured IDs/names, minimum member context/output limits, intersected input/reasoning/thinking support, and the first member's cost rates.
- Pool auth is true when any configured member has usable auth. Each attempt resolves that member's auth and passes the member model and request through the normal SDK path.
- Before visible output, quota/rate-limit/over-cap retry errors rotate to the next eligible member. Start events are buffered until the first non-start event. Later events are forwarded; streams without a final event become errors.
- Attempt order retains the member list obtained when routing starts, even if the registry refreshes during an attempt. New requests use the reconfigured list. The final rate-limit calculation fetches the current members again, which need not be the original attempt list.
- Cooldowns are per member. Rate limits use the requested delay or the 60-second default; quota and over-cap waits use the exhaustion cooldown. Refresh rebuilds membership without clearing cooldowns. When all members are rate-limited, the pool returns a retryable error with the earliest wait. Re-pin e731 preserves retryability with a zero wait when a member rate-limited in this request or skipped for an earlier cooldown expires while later members are attempted.
- Abort errors identify the member currently being tried. Pool members count as model matches for AgentSession message/usage handling.

## Evidence

| Behavior | Test | Proof |
|---|---|---|
| Synthetic identity, minimum limits, capability intersections, first-member cost, one-member auth, and member-message attribution | `model_registry::configured_pool_uses_restrictive_metadata_and_member_auth` | VERIFIED: the post-merge registry target passes |
| Pool-member assistant responses qualify for idle compaction, with the TTL selected from the actual member API/model | `agent_session::idle_compaction_accepts_response_from_configured_pool_member`; `agent_session_codex_pool_deadline::idle_compaction_uses_a_codex_pool_members_cache_deadline` | VERIFIED (2026-11-25): both paused-time tests pass 1/1. Current proof: the Codex-member deadline test passes 5/5 in its dedicated target. VERIFIED: the parallel target once returned `faux` instead of `openai-codex`, while the exact test passed 5/5 alone and passed in the serial target. INFERRED: concurrent fixtures replace same-API handlers in pi-ai's process-global registry. The standalone target keeps this test in its own process. Raw logs: `/tmp/pi-rust-repin2/triage-tools/isolated/03_isolated_01_idle_compaction_uses_a_codex_pool_members_cache_deadline.log` through `_20_...log`; `/tmp/pi-rust-repin2/triage-tools/isolated/03_suite_core_1_repeat_01.log` through `_05.log` |
| Context overflow from a pool member triggers one overflow compaction and resumes the agent once | `agent_session_compaction_extensions::pool_member_context_overflow_compacts_and_retries_once` | VERIFIED (2026-11-25): test passes 1/1; the recovery response includes the frozen `end_turn` tool call and the pool member is attributed to the selected pool |
| Quota/rate-limit rotation, member-specific auth, cooldown skip/expiry, and cooldown retention across registry refresh | `model_registry::pool_stream_rotates_on_quota_and_rate_limit_then_skips_cooling_members` | VERIFIED: child probe passes |
| Earliest retry time when all members are rate-limited | `model_registry::pool_stream_returns_the_earliest_retry_after_when_all_members_are_rate_limited` | VERIFIED: child probe passes |
| Retryability when a rate-limited member expires during a later quota failure, both after a new rate limit and after a prior skip | `model_registry::pool_stream_preserves_zero_retry_after_when_a_rate_limit_expires_during_quota_fallback`; `model_registry::pool_stream_preserves_zero_retry_after_when_a_skipped_rate_limit_expires_during_quota_fallback` | VERIFIED (2026-11-26): the isolated pool-probe parent passes; both child probes assert `retry_after_ms == 0`, retryable classification, recovery to the first member, and exact call order. |
| Retry-delay cap rotation and exhaustion cooldown | `model_registry::pool_stream_rotates_when_requested_retry_delay_exceeds_the_cap` | VERIFIED: child probe passes |
| No rotation after partial output; missing-final-event error | `pool_stream_does_not_rotate_after_partial_output`; `pool_stream_reports_a_member_that_ends_without_a_final_event` | VERIFIED: both child probes pass |
| Active-member abort; callback and iterator failures; unowned model; no runtime; no authenticated members | `pool_stream_abort_reports_the_active_member_and_stops_fallback`; `pool_stream_callback_failure_keeps_active_member_identity`; `pool_stream_event_failure_keeps_member_identity`; `pool_stream_rejects_models_not_owned_by_registry`; `pool_stream_without_runtime_returns_a_clear_error`; `pool_without_authenticated_members_returns_a_clear_error` | VERIFIED: the pre-first-event read failure emits one error for `pool-first` with the exact error reason, stop reason, API, model and message; the second member is not called. Source catches at pool level but produces the same active-member event, so there is no user-visible gap. The parent-driven probe passes. |
| Empty/unresolved/nested pool references and invalid config shapes | `model_registry::pool_configuration_*` | VERIFIED: both config tests pass |
| First exact provider/ID match is selected before nested-pool rejection | `model_registry::configured_pool_resolves_first_duplicate_before_rejecting_nested_members` | VERIFIED: native regression code inspected; independent frozen sandbox run passed both registration orders (`target/verify-first-pool-member.log`). No permanent frozen differential test for this case; native post-fix pass not independently verified in this documentation update. |
| In-flight member order across refresh; current membership for new requests and final rate-limit calculation | `route_members`, `rate_limited_pool_error` | VERIFIED by native and frozen source audit: the attempt loop obtains members once, and the final calculation obtains them again. No dedicated native in-flight snapshot test identified in this documentation update. |
| Member auth, headers, environment, session ID, and SDK request routing | `sdk::pool_members_use_the_sdk_auth_headers_and_session_path` | VERIFIED: targeted SDK test passes |

VERIFIED (2026-11-26): `cargo test -p pi-coding-agent --test model_registry pool_stream_cases_run_in_isolated_processes -- --exact --nocapture` passes and runs all 13 isolated pool probes. Clippy passes with warnings denied for `pi-coding-agent-models` and `pi-coding-agent`. The ignored child entries are not missing coverage. Isolation is required because registry refresh changes the process-global provider API registry.

## Duplicate identity discrepancy (2026-12-04)

VERIFIED against the common pin `57306b4d8442e673e1ec8020da9bf534002983ef`: frozen `model-pool.ts:142-154` finds the first exact provider/ID match before rejecting a candidate whose provider or API is `pool`. Frozen `model-registry.ts:936-940, 969-990, 1019-1024` permits duplicate IDs in public dynamic provider registration and iterates the registered models in order. The prior native lookup combined identity matching and nested-pool exclusion in the `find` predicate, incorrectly allowing a later ordinary duplicate. Native `resolve_member` now separates `find` from the nested-pool filter.

The native regression uses file-backed `models.json` with `flash` referencing `duplicate-pool-member/duplicate-model`, and public `register_provider` to register both same-ID models. It asserts catalog order and first-match lookup in both orders. Ordinary-first resolves `flash` with the ordinary model's token limit. Pool-API-first produces `Pool "flash": no members resolve in the model registry.` and no synthetic `flash` model. This is a native behavioral regression backed by a frozen source audit and an independent frozen sandbox run, not a permanent frozen differential test. The successful pinned-tsconfig ESM run in `target/verify-first-pool-member.log` exited 0 and confirmed both registration orders: ordinary-first resolved `flash` with `maxTokens: 1000`; pool-API-first reported the same diagnostic and returned no pool.

## Scope note

VERIFIED by source audit: frozen `routeMembers` iterates the array returned by `getMembers(model)` at routing start; native `route_members` retains the immutable member slice (`Arc<[Model]>`) for that request. `pool_stream_keeps_in_flight_members_across_same_name_refresh` pauses the first attempt, refreshes the pool, and checks that failover uses the original second member while the next request uses the replacement. Frozen `rateLimitedPoolError` and native `rate_limited_pool_error` independently call `getMembers`/`get_members` again after the attempts, so the final retry calculation uses current membership and the retained cooldown state, not necessarily the attempted members.

For a pre-first-event read failure, frozen `model-pool.ts:207-209, 282` routes the thrown read error to `createError(request.active, message)`; native `model_pool.rs:464-467` emits the same member error inside `forward_member`. These catch locations differ, but the emitted event and no-fallback behavior match. No production change is needed for this case.

No live provider requests are used. Exotic input/runtime faults outside the accepted parity bar are not tested.

Bug hunt 2026-11-29: pool member resolution follows frozen `getApiKeyAndHeaders` (disabled provider or thrown resolution → `ok:false`), so the pool skips that member instead of failing. Proof: `pool_stream_skips_a_member_whose_auth_resolution_fails`.

Bug hunt 2026-11-29: pool error events use integer `Date.now()` milliseconds (`pi_ai::request::now_millis`). Proof: `pool_without_authenticated_members_returns_a_clear_error` timestamp assertion.

Bug hunt 2026-11-29: the all-rate-limited pool error carries an integer `retryAfterMs` (ceiling of the remaining cooldown), like frozen integer `Date.now()` differences. Proof: `pool_stream_returns_the_earliest_retry_after_when_all_members_are_rate_limited`.

Bug hunt 2026-11-30: direct pool dispatch keeps a caller-supplied empty `headers`/`env` map (frozen model-pool.ts:118-124 builds the object when either side supplies one); one generic merge replaces the two map-specific helpers. Proof: `pool_stream_passes_caller_supplied_empty_headers_and_env_to_the_member`.

Recorded gap 2026-11-30: a pool model keeps only a weak link to its registry; frozen pool models keep their registry alive through the `poolOwners` WeakMap value. A pool model used after its last registry handle is dropped reports `Pool "<id>" was not loaded by a model registry.` (JS object-lifetime semantics, general rule 2026-10-22).

- `createPoolModel` (model-pool.ts:51-63): pool models serialize in the object literal key order (provider, id, name, api, baseUrl, contextWindow, maxTokens, input, reasoning, thinkingLevelMap, cost) via `ModelProperties::with_key_order`. Test: `configured_pool_uses_restrictive_metadata_and_member_auth` (w77-wire-key-order 1).
