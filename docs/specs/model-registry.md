# Frozen model registry

Port `packages/coding-agent/src/core/model-registry.ts` at the [common pin](../porting/source-lock.json). Source-absent runtime/composer/store layers are removed, not compatibility paths.

Built-in registry entries follow the [retained catalog](chat-catalogs.md). The [direct-provider removal decision](retired-direct-providers.md) does not remove custom provider IDs on supported APIs.

## What it must do

- [x] Registry availability, configured-auth and OAuth checks observe live AuthStorage mutations without an asynchronous snapshot refresh.
- [x] OAuth key callbacks preserve exact Error branding/properties and arbitrary thrown values. Request-auth catches use Error.message or shared JS String conversion; a throw from String conversion remains a rejected Result, distinct from the auth-error union.
- [x] Read `providers.<provider>.disabledModels` from `models.json` as an optional list of non-empty globs. Match provider names and full model IDs case-insensitively; treat `/` as an ordinary ID character and leading `!`/`#` as literal. Hide matches from `getAll`, `find`, and `getAvailable`; `hasConfiguredAuth` returns false. Expose `is_model_disabled(provider, id)` and `has_disabled_model_id(id)` for consumers. An empty list is valid, and a provider may use this field without `models`. Rules under provider keys that differ only in case combine (`model_registry::disabled_models_from_case_variant_provider_keys_combine`).
- [x] A provider with `disabled: true` is hidden from model lookup and availability, has no configured auth, and rejects request-auth resolution. It may be configured without model definitions.
- [x] A built-in provider may use an `apiKey`-only `models.json` entry; its built-in models remain available and use that key for request auth.
- [x] Read top-level `pools` as an ordered map of named member references and expose the configured synthetic pool models in the registry. Keep an unfiltered catalog for disabled-model ID checks; filter disabled providers/models before pool construction and append synthetic pools to the visible model list.
- [x] Accept `openRouterRouting` in OpenAI completions and Responses compat records. Merge provider-level and model-level routing settings at the top level. When both values for a routing field are non-null objects and not arrays, merge their fields one level deep; arrays and scalars replace. Send the merged routing value in the OpenAI-completions request's `provider` field.
- [x] `create(AuthStorage, optional models path)` and `in_memory(AuthStorage)` synchronously load models; `refresh()` reloads auth/config and reapplies registered providers synchronously. A refresh replaces only the api providers that this registry added and restores the built-in ones; those of other registries in the process stay.
- [x] On Linux, a process running the project-worker binary (`/opt/pi-project/pi-rust`) with the sanitized read-only catalog present (`/opt/pi-project/models/models.json`) loads that catalog through `create()` instead of the requested private `models.json`, including on `refresh()` and in SDK-created child sessions. An explicit empty path still disables file loading, and ordinary sessions are unchanged.
- [x] Custom model validation, default fields, replacement order, provider/model overrides, headers and compat merges match frozen behavior; human strings and unknown model fields remain lossless.
- [x] Model request headers belong to one provider/model pair; `at-lab` + `sub:echo` and `at-lab:sub` + `echo` each send their own (`model_headers_stay_with_their_provider_and_model_when_joined_ids_match`).
- [x] Request auth uses AuthStorage before provider config; provider/model/static header precedence, authHeader errors, status labels and display names match frozen behavior.
- [x] SDK/session/RPC/UI/CLI consumers use the registry and AuthStorage directly. OAuth provider discovery and API-key login options match the frozen interactive helpers. Startup uses only a fresh OpenRouter cache, merged with bundled models winning collisions.

## Extension model registration inputs

Model definitions have optional api/baseUrl, not full output-Model requirements. For a nonempty model list, registration first requires a nonempty provider `baseUrl`, even when a model has its own endpoint. Model construction then selects `modelDef.baseUrl ?? config.baseUrl`; an explicit empty model baseUrl is invalid. An empty provider-only baseUrl does not replace an existing endpoint. API selection retains frozen's logical default. Registration reconstructs only the declared model fields: unrelated root properties, samplingParams and autoCompactionThreshold are dropped. Nested cost/thinking/compat values and their order remain exact; copying a Model into a registration input must not serialize or project those values. Native ProviderModelInput and explicit From<Model> implement this boundary; no empty-string absence sentinels. Custom Anthropic/GitLab example factories emit source-shaped definitions without injecting per-model API/provider/baseUrl fields; their missing fields inherit the provider configuration.

Registration first validates the incoming fields, then applies the provider config formed by merging those fields with the registered config. Only after application succeeds does registration commit the incoming fields to the registered metadata. Later refreshes use the accepted config.

OAuth model callbacks run without the registry lock. During registration and reapplication, callbacks can read the newly installed model list and register other providers. The returned model list replaces the current list after the callback returns.

Request auth captures provider configuration and environment before awaiting the storage key. Model request headers are read after that key resolution, so reentrant key callbacks can replace model headers for the current request while provider settings remain the pre-await snapshot. When a model header overrides a provider header, skip the provider value before resolving it; a failing overridden value must not fail request auth.

Provider key lookup preserves any defined storage key, including empty strings. Only a truthy configured provider fallback invokes uncached resolution and reads provider environment; an explicitly empty configured key yields no fallback key even if a headers object caused its request record to be stored. With `authHeader: true`, use the resolved environment-key fallback when storage has no credential. Auth/status flags retain frozen behavior rather than inferring key validity.

Model-config paths are normalized once during construction. Empty paths disable file loading. Invalid file URLs fail construction with native error identity/properties; they are not converted into getError state. Refresh retains the normalized selected path even if HOME changes, and load-error messages use that path.

OAuth model modifiers return Result<Vec<Model>, CallbackError>. Registration, both constructors, refresh and unregister propagate that same rejection without converting it to text. Preserve Error branding/properties and arbitrary values, including lone UTF-16 units. If application fails, registration does not publish the rejected fields to the registered metadata. For a rejected update, a later refresh still uses the previously accepted fields. This does not roll back callbacks or side effects that already occurred. Native regression test: `model_registry_registration_repin::rejected_model_endpoint_does_not_poison_registered_config_or_refresh`. A failed load-time modifier does not publish the new combined model list. Ordinary config-file errors remain getError state.

The model-selector consumer distinguishes refresh rejection from its caught availability lookup failure. Selector construction stays infallible; an uncaught refresh rejection is published after construction through the existing shared uncaught authority with its original carrier. This is not a rendered getter error or a new panic channel.

Provider reapplication during refresh follows the live insertion order. A modifier's newly appended provider is visited in that pass; a deleted provider is skipped; deletion and reinsertion creates a new visit with its current config. Updating an existing provider retains its position. A stale snapshot must not restore deleted models or old config. Native coverage: `model_registry_reentry::refresh_observes_provider_changes_from_model_callbacks`.

Registered raw/simple callbacks preserve synchronous throws according to the shared [stream acquisition contract](provider-stream-errors.md). The registry wrapper does not invent an error event where frozen returns no stream.

## How it works

- [Traceability and current proof bounds](../porting/traceability/model-registry.md).

## Implementation inventory

`crates/pi-coding-agent-models/src/core/model_registry.rs`, `model_registry/{schema,loading,custom_config,request_auth,provider_registration}.rs`, and `model_pool.rs`: catalog, configuration, pool models, request auth and extension registration. `crates/pi-coding-agent-core/src/core/sdk.rs` routes pool members through the normal per-model SDK path; `crates/pi-ai/src/types/model_properties.rs` stores runtime pool ownership.

## Tests asserting this spec

`crates/pi-coding-agent/tests/model_registry.rs`, `model_registry_lossless_config.rs`, `model_registry_registration_repin.rs`, `model_registry_provider_auth_repin.rs`, `model_registry_reentry.rs`, and `sdk.rs` cover registry configuration, provider registration, auth, pools, and SDK requests. AgentSession pool-member idle and overflow tests are listed in the [pool spec](model-pools.md). `model_registry::model_override_merges_nested_openrouter_routing_fields_and_request_payload` checks merged `models.json` output and the resulting request `provider` field. See the [pool spec](model-pools.md) for stream pacing, cooldown, abort, and error tests.

## Known gaps (current cycle)

Registry configuration, registration, auth, cache, disabled-model, and pool integration are tracked in the [symbol/branch map](../porting/traceability/model-registry.md) and [pool spec](model-pools.md). The four constructor, configuration, request-auth and consumer rows closed on 2026-12-04 on the whole-module map plus the listed tests (54/54 `model_registry*` tests pass on rustc 1.100.1 with pinned Node v26.11.1). RPC has its own serialization proof/approval boundary; this module does not add a second wire representation.

## Out of scope

Live providers/network, new semantic deviations, source-absent native Provider registration and old model-runtime/publication/cache-wrapper behavior.
