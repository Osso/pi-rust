# Common-pin OAuth flows

Frozen `packages/ai/src/utils/oauth/{anthropic,openai-codex,index,types}.ts` defines the OAuth utilities and legacy registry. [Module traces](../porting/traceability/oauth-registry.md) describe the native bridge.

The [direct-provider removal decision](retired-direct-providers.md) excludes the pinned GitHub Copilot flow and its registry entries and exports.

## What it must do

- [x] Expose all frozen direct login/refresh helpers, method constants, builtin providers, registry operations and callbacks. Synchronous callback failures use Result and retain their rejection.
- [x] Preserve first-value query parsing, two-part hash parsing, empty-manual second prompts, omitted-manual callback waiting, and manual non-Error wrapping.
- [x] Close browser listeners before waiting for token exchange results, releasing the listening port before close returns without a scheduler turn; preserve Codex's classified onAuth-before-finally leak. Reject empty callback codes without settling the flow. Anthropic bind failures retain Node listen fields.
- [x] Keep fetch, body-read and JSON rejection catches at their exact source boundaries, including recursive branded Anthropic causes, shared SyntaxErrors and Codex status-text error-body handling. Derive Codex expiry after the token response.
- [x] Wrap legacy refresh rejection in an Error containing the provider ID and the rejection message, retaining the original cause (including default abort code, false, raw UTF-16 strings and native error fields). If string conversion itself throws, propagate that TypeError.

## How it works

- [Anthropic trace](../porting/traceability/anthropic.md)
- [Codex trace](../porting/traceability/openai-codex.md)
- [Auth values and storage](auth-types.md)

## Implementation inventory

- `crates/pi-ai/src/auth/oauth/{anthropic,openai_codex,support}.rs`: native flows, HTTP and callback boundaries.
- `crates/pi-ai/src/{oauth,oauth_registry}.rs`: public forwarding, builtin registry and legacy callback bridge.
- `crates/pi-ai/src/{compat/extension_oauth_types,auth/types}.rs`: existing callbacks and shared native error/credential values.

## Tests asserting this spec

- `crates/pi-ai/tests/{oauth_repin_edges,public_oauth_types,oauth_registry,anthropic_oauth,openai_codex_oauth}.rs`.
- `crates/pi-ai/tests/oauth_abort_wrapper.rs::legacy_refresh_wrapper_preserves_abort_causes_and_string_conversion`: legacy refresh rejection wrapping.
- `crates/pi-ai/tests/auth_types_contract.rs`: auth callback and store contracts.
- `crates/pi-coding-agent/tests/auth_codex_credential_order.rs`: Codex credential fields and ordered persistence.

## Known gaps (current cycle)

No open in-scope module gap. [Successor verification](../porting/ai-core-successor-proof.md) records the actual focused gates and inherited persistence/HTTP proof; no independent agent was used.

## Out of scope

Adversarial/wrong-typed JSON, native runtime/browser/crypto readiness and scheduling oddities follow AGENTS.md. Existing lossless carriers and frozen credential/key-order authority remain unchanged. No live provider calls.
