# Model resolver

> **Scope after the [direct-provider removal decision](../../specs/retired-direct-providers.md).** Retired built-in model defaults are excluded. Whole default-table comparisons below precede this change.

Frozen source: `packages/coding-agent/src/core/model-resolver.ts` at pin `258073c32` (740 lines). The resolver uses the registry's ordered model lists and auth/disabled-model queries; it does not issue provider requests.

| Behavior | Rust representation | Proof |
|---|---|---|
| Ordered provider defaults | `DEFAULT_MODEL_PER_PROVIDER` | VERIFIED: frozen defaults comparison in `differential_model_resolver`; native catalog test |
| Exact references and duplicate IDs | canonical provider/id, independently trimmed provider and ID split at the first slash, then bare whole ID; ambiguity in any exact phase rejects without falling through; CLI duplicate-ID selection is separate | VERIFIED: frozen exact/CLI comparisons; native duplicate, authenticated-provider, and thinking-suffix cases |
| Fuzzy model selection | provider-prefixed matching precedes cross-provider fuzzy matching; an authenticated provider can disambiguate fuzzy results | VERIFIED: frozen parse/CLI comparisons; native provider-prefix and authenticated-fuzzy cases |
| Scope matching | minimatch treats `/` as a literal part of the reference; literal model IDs ending in a valid thinking-like suffix are matched before suffix parsing; result order and deduplication are retained | VERIFIED: frozen scope comparison; native slash, suffix-precedence, duplicate-ID, and invalid-suffix diagnostics cases |
| Scope catalog choice | default scope uses available models; callers can request all models, including unauthenticated entries | VERIFIED: native runtime test covers both options and the empty-pattern result |
| Disabled models | explicit disabled provider/model references return not-found diagnostics rather than resolving another model | VERIFIED: native CLI test; registry predicates are shared with the model registry |
| CLI and initial selection | provider flags, custom IDs, inferred provider, auth, defaults, scope, and continuation rules | VERIFIED: frozen CLI/initial comparisons and native registry-backed selection test; re-pin continuation fallback has a native regression test |
| Session restoration | `restoreModelFromSession` is absent from the pinned resolver; session restoration belongs to the AgentSession path | VERIFIED: no resolver export at pin `258073c32`; the retired helper is not kept as a compatibility path |

`ModelResolverRegistry` is a testable read surface implemented by `ModelRegistry`; it exposes catalog/availability, exact lookup, auth, and disabled-model queries. `ResolveModelScopeOptions::include_unauthenticated` maps the source option. The CLI enables it when `--api-key` is nonempty so the supplied key can be used with an otherwise unauthenticated scoped model.

## Exact reference lookup

`find_exact_model_reference_match` trims the whole reference, rejects an empty reference, and compares case-insensitively in this order:

1. Canonical `provider/id` against the whole trimmed reference.
2. Provider and ID split at the first slash, each trimmed independently; skip this phase if either part is empty.
3. Bare model ID against the whole trimmed reference, including any slash.

A unique match returns immediately. A second match in either higher-priority phase returns no match, without trying a lower-priority phase. The bare-ID phase also requires exactly one match. This is the contract of the exact lookup itself, not the separate CLI selection logic.

VERIFIED against frozen `packages/coding-agent/src/core/model-resolver.ts:77–119` at `57306b4d8`: `findExactModelReferenceMatch` checks `canonicalMatches.length` before `indexOf("/")`, trims both substrings, checks `providerMatches.length` before the bare-ID filter, and returns an ID match only when `idMatches.length === 1`.

## Native candidate selection

After exact-reference and provider-prefix resolution, `try_match_model` considers exact IDs before partial ID/name matches. `preferred_model` keeps the first highest-ranked candidate without sorting: aliases take precedence over dated IDs, then the higher ID in locale order wins. Equal rank retains catalog order. The differential pattern cases reverse two providers with the same ID to distinguish first-match from last-match behavior. Public `find_exact_model_reference_match` still requires uniqueness; CLI duplicate-ID diagnostics are unchanged.

For an existing custom-model fallback, `build_fallback_model` selects the configured default if present in the requested provider's catalog; otherwise, it selects that provider's first catalog entry. It retains all base model settings except `id` and `name`. The caller handles thinking behavior separately.

## Re-pin: exact glob references and inline API keys (e731bb033)

Frozen `resolveModelScopeWithDiagnostics` checks `findExactModelReferenceMatch` for the full pattern before glob expansion. If a valid thinking suffix is present and the full reference misses, it checks the exact base ID before expanding a glob. This preserves literal IDs such as `bracketed-model[1m]` and applies `:high` to that exact base. Frozen `resolveCliModel` ignores configured-auth results for provider selection when `inlineApiKey` is true, and reports `--api-key does not choose a provider.` for ambiguous bare IDs. `main.ts` passes `Boolean(parsed.apiKey)`; Rust `build_session_options` now passes the equivalent nonempty-key flag.

Changed TS behaviors are ported by `model_resolver::scope_matches_bracketed_model_ids_before_glob_expansion`, `model_resolver::cli_inline_api_key_does_not_use_configured_auth_to_choose_a_provider`, the frozen `resolver_inline_api_key_selection_matches_frozen` differential, and the isolated runtime-factory probe `runtime_factory_api_key_scope_runs_in_an_isolated_process`, extended with a conflicting gateway raw ID. VERIFIED (2026-11-26): `suite_modes model_resolver::` passes 47/47; frozen scope and inline-key differentials pass 1/1 each; the isolated runtime-factory test passes; and Clippy passes for `pi-coding-agent-models` and `pi-coding-agent`. VERIFIED (2026-11-26): the full `differential_model_resolver` target has 11 passing tests, 1 ignored child probe, and 1 failure in `list_models_warning_uses_stdout_color_authority_with_redirected_stdout`; it panics because `std::env::var_os("PATH")` is `None` at the test's `.unwrap()`. INFERRED (2026-11-26): that failure is outside this resolver delta because it is an unchanged list-model color probe. The separate `model-scope-cli.test.ts` change to its `models.json error` assertion belongs to the AgentSession diagnostic delta, not model resolution.

## Re-pin 9f50456b3: continuation fallback

For a continuing session with no transcript model, `find_initial_model` may use the configured default. If that model is unavailable, it returns no model and explains whether the default is unavailable or unset. It must not select another model from the available-provider list. The behavioral test `continuing_session_does_not_choose_an_arbitrary_available_model` covers both fallback messages with a different model available in the registry. The common pin `0da55c1d3` includes this delta. `resolver_initial_selection_matches_frozen` also exercises continuation with no configured default. VERIFIED (2026-11-30): `differential_model_resolver` passes 12/12 (`/tmp/pi-rust-repin6/session/final-model-resolver-differential.log`); `suite_modes model_resolver::` passes 48/48 (`final-model-resolver-native2.log`), including the updated continuing/scoped-model expectation. Touched-crate and final test-target Clippy pass.

## Test commands and results

- `cargo test -p pi-coding-agent --test suite_modes model_resolver::` — VERIFIED: 46 passed, 0 failed, 177 filtered.
- `cargo test -p pi-coding-agent --test differential_model_resolver` — VERIFIED: 11 passed, 1 ignored child-process probe.
- `cargo test -p pi-coding-agent --test main runtime_factory_api_key_scope_runs_in_an_isolated_process` — VERIFIED: the real runtime factory selects `anthropic/claude-opus-4-8` from scope with empty stored auth, applies `fixture-key`, and makes no provider request.

The frozen oracle imports the pinned resolver, registry, and AuthStorage. It uses in-memory fixture models and does not call live providers. The native list-model color and runtime API-key probes run in isolated child processes. Adversarial runtime/type shapes remain outside the accepted parity bar.

Bug hunt 2026-11-29: `is_disabled_thinking_base_id` restores the frozen negation (disabled base applies unless a literal `<base>:<level>` model exists). Proof: `cli_reports_a_disabled_base_model_with_a_thinking_suffix_as_not_found`.
