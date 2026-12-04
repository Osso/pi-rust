# Built-in OAuth loaders

The native port retains two of the three built-in loaders in frozen `utils/oauth/load.ts`; see the [direct-provider removal decision](retired-direct-providers.md). Native source is `crates/pi-ai/src/auth/oauth/load.rs`; [mapping/deletion ledger](../porting/traceability/load.md).

## What it must do

- [x] Load Anthropic and OpenAI Codex auth implementations, preserving their current name/method/toAuth contracts.
- [x] Advertise API-key auth only from the OpenRouter image-provider factory; no OAuth handler or unavailable-flow stub.
- [x] Retain frozen Anthropic manual/callback and Codex device/refresh behavior in real-source differential tests.
- [x] Remove old-only OpenRouter/Radius/Kimi/xAI OAuth modules, override registrations/exports and standalone-binary registration hook. No fallback path.

## How it works

- [Static native mapping and outside-consumer audit](../porting/traceability/load.md)
- [OpenRouter image factory](../porting/traceability/openrouter-images-provider.md)

## Implementation inventory

- `crates/pi-ai/src/auth/oauth/load.rs`: two statically linked loaders.
- `crates/pi-ai/src/auth/oauth/mod.rs`, `src/lib.rs`: current module exports.
- `crates/pi-ai/src/providers/openrouter_images.rs`: API-key-only factory.
- `crates/pi-coding-agent/src/bun/cli.rs`: current standalone entry without OAuth registration.

## Tests asserting this spec

- `crates/pi-ai/tests/oauth_load_contract.rs`, `oracle/oauth-load-contract-oracle.mts`: actual loader/factory records.
- `crates/pi-ai/tests/openrouter_images_provider.rs`: catalog/auth/factory behavior.
- `crates/pi-ai/tests/differential_oauth_flows/`, `oracle/oauth-flows-oracle.mts`: retained frozen flow transcripts.

## Known gaps (current cycle)

The retired GitHub Copilot loader is an approved gap; final checkpoint gates remain separate.

## Out of scope

- Runtime-imported JavaScript flow/extension identity: Rust-native/static-link representation and approved owned-return semantics.
- Whole old-only Radius provider/config cleanup: next approved slice, after outside-consumer audit. Removed fake differential scenarios are not parity evidence.
