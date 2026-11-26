# Model pool

Frozen source: `packages/coding-agent/src/core/model-pool.ts` at pin `258073c32` (331 lines). The pool is configured by the top-level `models.json` `pools` map and uses the model registry for membership/auth and the SDK for member requests.

## Behavior and native mapping

- `ModelPools::configure` resolves exact `provider/model` references from the filtered registry catalog, excludes nested pool models, preserves member order, omits pools with no resolved members, and returns diagnostics.
- Synthetic models use provider/API `pool`, configured IDs/names, minimum member context/output limits, intersected input/reasoning/thinking support, and the first member's cost rates.
- Pool auth is true when any configured member has usable auth. Each attempt resolves that member's auth and passes the member model and request through the normal SDK path.
- Before visible output, quota/rate-limit/over-cap retry errors rotate to the next eligible member. Start events are buffered until the first non-start event. Later events are forwarded; streams without a final event become errors.
- Cooldowns are per member. Rate limits use the requested delay or the 60-second default; quota and over-cap waits use the exhaustion cooldown. Refresh rebuilds membership without clearing cooldowns. When all members are rate-limited, the pool returns a retryable error with the earliest wait.
- Abort errors identify the member currently being tried. Pool members count as model matches for AgentSession message/usage handling.

## Evidence

| Behavior | Test | Proof |
|---|---|---|
| Synthetic identity, minimum limits, capability intersections, first-member cost, one-member auth, and member-message attribution | `model_registry::configured_pool_uses_restrictive_metadata_and_member_auth` | VERIFIED: the post-merge registry target passes |
| Pool-member assistant responses qualify for idle compaction, with the TTL selected from the actual member API/model | `agent_session::idle_compaction_accepts_response_from_configured_pool_member`; `agent_session_codex_pool_deadline::idle_compaction_uses_a_codex_pool_members_cache_deadline` | VERIFIED (2026-11-25): both paused-time tests pass 1/1. Historical proof before the latest broad failure: the exact idle-compaction test passed 20/20 isolated runs and full `suite_core_1` passed 5/5 (364/364 each). INFERRED: concurrent tests register same-API providers through pi-ai's process-global API registry, and the latest parallel target run observed `faux` instead of `openai-codex`; the Codex-pool case now runs in a separate test process. Raw logs: `/tmp/pi-rust-repin2/triage-tools/isolated/03_isolated_01_idle_compaction_uses_a_codex_pool_members_cache_deadline.log` through `_20_...log`; `/tmp/pi-rust-repin2/triage-tools/isolated/03_suite_core_1_repeat_01.log` through `_05.log` |
| Context overflow from a pool member triggers one overflow compaction and resumes the agent once | `agent_session_compaction_extensions::pool_member_context_overflow_compacts_and_retries_once` | VERIFIED (2026-11-25): test passes 1/1; the recovery response includes the frozen `end_turn` tool call and the pool member is attributed to the selected pool |
| Quota/rate-limit rotation, member-specific auth, cooldown skip/expiry, and cooldown retention across registry refresh | `model_registry::pool_stream_rotates_on_quota_and_rate_limit_then_skips_cooling_members` | VERIFIED: child probe passes |
| Earliest retry time when all members are rate-limited | `model_registry::pool_stream_returns_the_earliest_retry_after_when_all_members_are_rate_limited` | VERIFIED: child probe passes |
| Retry-delay cap rotation and exhaustion cooldown | `model_registry::pool_stream_rotates_when_requested_retry_delay_exceeds_the_cap` | VERIFIED: child probe passes |
| No rotation after partial output; missing-final-event error | `pool_stream_does_not_rotate_after_partial_output`; `pool_stream_reports_a_member_that_ends_without_a_final_event` | VERIFIED: both child probes pass |
| Active-member abort; callback and iterator failures; unowned model; no runtime; no authenticated members | `pool_stream_abort_reports_the_active_member_and_stops_fallback`; `pool_stream_callback_failure_keeps_active_member_identity`; `pool_stream_event_failure_keeps_member_identity`; `pool_stream_rejects_models_not_owned_by_registry`; `pool_stream_without_runtime_returns_a_clear_error`; `pool_without_authenticated_members_returns_a_clear_error` | VERIFIED: the pre-first-event read failure emits one error for `pool-first` with the exact error reason, stop reason, API, model and message; the second member is not called. Source catches at pool level but produces the same active-member event, so there is no user-visible gap. The parent-driven probe passes. |
| Empty/unresolved/nested pool references and invalid config shapes | `model_registry::pool_configuration_*` | VERIFIED: both config tests pass |
| Member auth, headers, environment, session ID, and SDK request routing | `sdk::pool_members_use_the_sdk_auth_headers_and_session_path` | VERIFIED: targeted SDK test passes |

`cargo test -p pi-coding-agent --test model_registry` passes 17 tests; its parent probe runs 11 isolated child tests. The ignored child entries are not missing coverage. Isolation is required because registry refresh changes the process-global provider API registry. The target Clippy and `cargo check -p pi-coding-agent` pass.

## Scope note

For a pre-first-event read failure, frozen `model-pool.ts:207-209, 282` routes the thrown read error to `createError(request.active, message)`; native `model_pool.rs:464-467` emits the same member error inside `forward_member`. These catch locations differ, but the emitted event and no-fallback behavior match. No production change is needed for this case.

No live provider requests are used. Exotic input/runtime faults outside the accepted parity bar are not tested.
