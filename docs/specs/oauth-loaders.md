# Built-in OAuth loaders

The native port retains two of the three built-in loaders in frozen `utils/oauth/load.ts`; see the [direct-provider removal decision](retired-direct-providers.md). Native source is `crates/pi-ai/src/auth/oauth/load.rs`; [mapping/deletion ledger](../porting/traceability/load.md).

## What it must do

- [x] Load Anthropic and OpenAI Codex auth implementations, preserving their current name/method/toAuth contracts.
- [x] Advertise API-key auth only from the OpenRouter image-provider factory; no OAuth handler or unavailable-flow stub.
- [x] Remove old-only OpenRouter/Radius/Kimi/xAI OAuth modules, override registrations/exports and standalone-binary registration hook. No fallback path.
- [x] Retain Anthropic manual/callback and Codex device/refresh behavior.

## How it works

- [Static native mapping and outside-consumer audit](../porting/traceability/load.md)
- [OpenRouter image factory](../porting/traceability/openrouter-images-provider.md)

## Implementation inventory

- `crates/pi-ai/src/auth/oauth/load.rs`: two statically linked loaders.
- `crates/pi-ai/src/auth/oauth/mod.rs`, `src/lib.rs`: current module exports.
- `crates/pi-ai/src/providers/openrouter_images.rs`: API-key-only factory.
- `crates/pi-coding-agent/src/bun/cli.rs`: current standalone entry without OAuth registration.

## Tests asserting this spec

- `crates/pi-ai/tests/auth.rs`: lazy OAuth loading, delegation, and rejected loads.
- `crates/pi-ai/tests/openrouter_images_provider.rs`: catalog/auth/factory behavior.
- `crates/pi-ai/tests/auth.rs::retained_oauth_loaders_return_named_access_token_auth` — names and complete to-auth records of both actual loaders.
- `crates/pi-ai/tests/anthropic_oauth.rs::manual_code_login_posts_the_expected_exchange_body_and_cancels_the_prompt` and `callback_login_uses_the_local_server_and_redirect_uri` — manual and local callback login.
- `crates/pi-ai/tests/openai_codex_oauth.rs::device_code_login_notifies_polls_and_extracts_the_account_id` and `refresh_posts_the_rotated_token_and_reads_the_account_id` — device flow and refresh using scripted HTTP.

## Known gaps (current cycle)


The retired GitHub Copilot loader is an approved gap; final checkpoint gates remain separate.

## Out of scope

- Runtime-imported JavaScript flow/extension identity: Rust-native/static-link representation and approved owned-return semantics.
- Whole old-only Radius provider/config cleanup: next approved slice, after outside-consumer audit. Removed fake differential scenarios are not parity evidence.
