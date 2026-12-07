# Model resolution

Port the selection rules of `packages/coding-agent/src/core/model-resolver.ts` at the [common pin](../porting/source-lock.json). Model resolution uses the model registry and does not make provider requests.

Built-in defaults apply only to retained providers; see the [direct-provider removal decision](retired-direct-providers.md).

## What it must do

- [x] Preserve the ordered default-model catalog for the retained providers.
- [x] Resolve exact, canonical, provider-prefixed fuzzy, and cross-provider model references with the same precedence; reject ambiguous bare exact IDs unless configured auth identifies one provider.
- [x] Parse thinking suffixes, preserve custom IDs, and report invalid suffixes through the frozen diagnostic path.
- [x] Resolve scope globs with literal slash handling, suffix precedence, result ordering, deduplication, and structured warnings.
- [x] Prefer exact model references containing glob characters before expanding scope globs; apply a valid thinking suffix to an exact base reference only when the full reference does not match.
- [x] Use available models for normal scope resolution and allow callers to include unauthenticated models.
- [x] Return not-found for explicitly disabled model references.
- [x] Apply frozen CLI and initial-model selection, including continuation and configured default rules.
- [x] For a continuing session with no recorded model, use the configured default when available. If it is unavailable, return no model with `Could not restore a model: the session records none and <reason>. Select a model.` Do not choose an arbitrary available model.
- [x] Verify the CLI `--api-key` path selects a scoped model that has no stored authentication.
- [x] When an inline CLI key is present, do not use configured auth to choose among providers; report that `--api-key` does not choose a provider for an ambiguous model ID.

## How it works

- [Traceability and test results](../porting/traceability/model-resolver.md).
- [Registry behavior](../porting/traceability/model-registry.md).

## Implementation inventory

- `crates/pi-coding-agent-models/src/core/model_resolver.rs` — matching and pattern parsing; `model_resolver/scope.rs` — scope resolution; `model_resolver/cli_model.rs` — CLI resolution; `model_resolver/initial_model.rs` — initial selection.
- `crates/pi-coding-agent-models/src/core/model_registry.rs` and `model_registry/custom_config.rs` — model availability, auth, and disabled-model predicates.
- `crates/pi-coding-agent/src/main_runner.rs` — CLI scope options and diagnostics.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/model_resolver.rs`, included by `tests/suite_modes.rs`; `defaults_match_the_source_catalog` checks the complete ordered table with concrete model IDs, and native CLI, scope, parse, and initial-selection tests cover resolver behavior.
- `crates/pi-coding-agent/tests/main.rs` — isolated `create_runtime_factory` probe with empty stored auth and `--api-key`.
- `crates/pi-coding-agent/tests/model_resolver_continuation.rs`, test `continuing_session_does_not_choose_an_arbitrary_available_model` — native test for both failure messages and configured-default selection on continuation.

## Known gaps (current cycle)

No known gaps in the current resolver slice.

## Out of scope

Provider discovery and network requests. The pinned resolver no longer exports `restoreModelFromSession`; session restoration is handled by the AgentSession path.
