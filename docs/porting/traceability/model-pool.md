# Model pool

Frozen source: `packages/coding-agent/src/core/model-pool.ts` at pin `258073c32` (331 lines). The pool is configured by the top-level `models.json` `pools` map and uses the model registry for membership/auth and the SDK for member requests.

## Implemented behavior

- `ModelPools::configure` resolves exact `provider/model` references from the filtered registry catalog, excludes nested pool models, preserves member order, and omits pools with no resolved members while returning a diagnostic.
- Synthetic models use provider/API `pool`, configured IDs/names, minimum member context/output limits, intersected modalities/reasoning/thinking support, and the first member's cost rates.
- Pool auth is true when any configured member has usable auth. Each stream attempt resolves that member's auth and passes the member model and request through the normal SDK path.
- Before visible output, quota/rate-limit/over-cap retry errors can rotate to the next eligible member. Start events are buffered until the first non-start event. Other events are forwarded; a stream without a final event becomes an error.
- Per-member cooldowns distinguish short rate-limit waits from longer exhaustion waits. When all members are rate-limited, the pool returns a retryable error with the earliest wait.
- Abort errors identify the member currently being tried. Pool members are included in model-message attribution and AgentSession model-equivalence checks.

## Evidence

| Behavior | Test | Proof |
|---|---|---|
| Pool identity, conservative context/output limits, one-member auth, and member-message attribution | `model_registry::configured_pool_uses_restrictive_metadata_and_member_auth` | Native behavioral test; current assertion changes await post-commit rerun |
| Quota rotation before output and per-member auth | `model_registry::pool_stream_rotates_on_quota_before_output_and_uses_member_auth` | VERIFIED: 15 `model_registry` tests passed before the final metadata-assertion edit |
| SDK auth, headers, environment, session ID, and member request routing | `sdk::pool_members_use_the_sdk_auth_headers_and_session_path` | VERIFIED: targeted SDK test passed |

The pool module is not yet complete by the accepted whole-module audit standard. Rate-limit and retry-cap classification, cooldown expiry/reuse, abort boundaries, partial output, missing final events, all-members-unavailable behavior, malformed/unresolved config, and remaining synthetic metadata fields need direct behavioral coverage. Do not mark this module `done` until these gaps close or are recorded as an approved gap.
