# Provider environment credentials

Resolve provider credentials from environment variables. See [traceability](../porting/traceability/env-api-keys.md).

The [direct-provider removal decision](retired-direct-providers.md) excludes retired provider credential discovery, including Bedrock ambient authentication.

## What it must do

- [x] Report only configured API-key variable names for retained providers; prefer Anthropic OAuth over its API key.
- [x] Resolve nonempty scoped values before ambient values; empty scoped values fall through, not mask the ambient value.
- [x] For Vertex, require credentials, project and location. Probe nonempty scoped ADC paths directly without updating the cache; otherwise cache the ambient/default-path probe. An explicit API key takes precedence.

## How it works

- [Module traceability](../porting/traceability/env-api-keys.md).

## Implementation inventory

- `crates/pi-ai/src/env_api_keys.rs` — provider mapping and ADC probes/cache.
- `crates/pi-ai/src/utils/provider_env.rs` — shared value resolution.

## Tests asserting this spec

- `crates/pi-ai/tests/env_api_keys.rs`.

## Known gaps (current cycle)

None within the approved scope.

## Out of scope

Browser-only ADC caching and Node import-readiness timing are an approved native-runtime gap (2026-10-25). Inherited-prototype lookups and OS/runtime fault shapes are also out of scope.
