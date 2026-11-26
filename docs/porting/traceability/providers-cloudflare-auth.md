# providers/cloudflare-auth traceability

Source: `packages/ai/src/providers/cloudflare-auth.ts` at [source lock](../source-lock.json).
Native: `crates/pi-ai/src/providers/cloudflare_auth.rs`.

| Frozen behavior | Native | Proof |
|---|---|---|
| :10–19 resolve each key/env field from credential first, then ambient env; empty strings block fallback | resolve_value | `differential_providers::cloudflare_model_resolution_matches_ts`; three native per-field/empty-field tests |
| :22–30 global placeholder replacement, missing workers gateway becomes empty | materialize_base_url | differential_providers repeated-placeholder workers fixture |
| :32–53 reject missing/empty required values; return env/baseUrl/source | resolve_cloudflare_env | complete ten-case actual-source auth matrix; a12f44de RED before port |
| :55 workers name/login and apiKey/baseUrl | CloudflareWorkersAiAuth | full auth + login differential |
| :75 gateway name/login, null default-auth headers, scoped bearer/baseUrl | CloudflareAiGatewayAuth | full auth + login differential |

## Re-pin audit (2026-11-26) — per-field environment fallback

VERIFIED — source pin `e731bb033` changes `resolveValue` to use credential key/env for each field, then ambient `ctx.env(name)` only when that field is absent. An explicit empty string blocks fallback and fails the existing nonempty-required check. Both Workers AI and AI Gateway follow this rule.

VERIFIED — `cargo test --offline -p pi-ai --test suite_core_1 differential_providers::cloudflare_model_resolution_matches_ts` passed 1/1 across stored-only, partial env, and empty-value cases; `cargo test --offline -p pi-ai --test suite_core_2 provider_auth::cloudflare_` passed 6/6. `cargo check --offline -p pi-ai`, Clippy, and fmt pass. Source inventory and diff check are recorded in the lane ledger.

Legacy no-model status wrappers are consumers outside this module; their separate [status](../../specs/auth-resolution.md#approved-staging-gap-2026-10-22) is not proof or a blocker for these two model-aware auth constructors.

The absent [old stream wrapper](providers-cloudflare-stream.md) is removed from both factories; actual API dispatch is direct. Historical integration is recorded in the [Q15 proof](../q15-sdk-provider-proof.md). Pre-repin proof at ac6fc9c47: actual-source auth/login differential1 (ten resolution cases plus login), native auth4 and lossless login1 GREEN; `/tmp/ai-auth-closure-cloudflare-*.log`. Re-pin proof is recorded above.
