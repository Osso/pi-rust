# providers/cloudflare-auth traceability

Source: `packages/ai/src/providers/cloudflare-auth.ts` at [source lock](../source-lock.json).
Native: `crates/pi-ai/src/providers/cloudflare_auth.rs`.

| Frozen behavior | Native | Proof |
|---|---|---|
| :10–19 resolve each key/env field from credential first, then ambient env; empty strings block fallback | resolve_value | current-source provider differential plus native partial-credential and empty-field tests |
| :22–30 global placeholder replacement, missing workers gateway becomes empty | materialize_base_url | differential_providers repeated-placeholder workers fixture |
| :32–53 reject missing/empty required values; return env/baseUrl/source | resolve_cloudflare_env | complete ten-case actual-source auth matrix; a12f44de RED before port |
| :55 workers name/login and apiKey/baseUrl | CloudflareWorkersAiAuth | full auth + login differential |
| :75 gateway name/login, null default-auth headers, scoped bearer/baseUrl | CloudflareAiGatewayAuth | full auth + login differential |

## Re-pin audit (2026-11-26) — per-field environment fallback

VERIFIED — source pin `e731bb033` changes `resolveValue` to use credential key/env for each field, then ambient `ctx.env(name)` only when that field is absent. An explicit empty string blocks fallback and fails the existing nonempty-required check. The Rust source and tests are being updated for both Workers AI and AI Gateway.

Legacy no-model status wrappers are consumers outside this module; their separate [status](../../specs/auth-resolution.md#approved-staging-gap-2026-10-22) is not proof or a blocker for these two model-aware auth constructors.

The absent [old stream wrapper](providers-cloudflare-stream.md) is removed from both factories; actual API dispatch is direct. Historical integration is recorded in the [Q15 proof](../q15-sdk-provider-proof.md). Pre-repin proof at ac6fc9c47: actual-source auth/login differential1 (ten resolution cases plus login), native auth4 and lossless login1 GREEN; `/tmp/ai-auth-closure-cloudflare-*.log`. The e731bb033 per-field fallback proof is pending below the native source changes.
