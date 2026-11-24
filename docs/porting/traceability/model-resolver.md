# Model resolver

Frozen source: `packages/coding-agent/src/core/model-resolver.ts` at pin `258073c32` (740 lines). The resolver uses the registry's ordered model lists and auth/disabled-model queries; it does not issue provider requests.

| Behavior | Rust representation | Proof |
|---|---|---|
| Ordered provider defaults | `DEFAULT_MODEL_PER_PROVIDER` | VERIFIED: frozen defaults comparison in `differential_model_resolver`; native catalog test |
| Exact references and duplicate IDs | canonical provider/id, explicit split, then unique bare ID; duplicate exact IDs use auth-aware CLI selection or an ambiguity error | VERIFIED: frozen exact/CLI comparisons; native duplicate, authenticated-provider, and thinking-suffix cases |
| Fuzzy model selection | provider-prefixed matching precedes cross-provider fuzzy matching; an authenticated provider can disambiguate fuzzy results | VERIFIED: frozen parse/CLI comparisons; native provider-prefix and authenticated-fuzzy cases |
| Scope matching | minimatch treats `/` as a literal part of the reference; literal model IDs ending in a valid thinking-like suffix are matched before suffix parsing; result order and deduplication are retained | VERIFIED: frozen scope comparison; native slash, suffix-precedence, duplicate-ID, and invalid-suffix diagnostics cases |
| Scope catalog choice | default scope uses available models; callers can request all models, including unauthenticated entries | VERIFIED: native runtime test covers both options and the empty-pattern result |
| Disabled models | explicit disabled provider/model references return not-found diagnostics rather than resolving another model | VERIFIED: native CLI test; registry predicates are shared with the model registry |
| CLI and initial selection | provider flags, custom IDs, inferred provider, auth, defaults, scope, and continuation rules | VERIFIED: frozen CLI/initial comparisons and native registry-backed selection test |
| Session restoration | `restoreModelFromSession` is absent from the pinned resolver; session restoration belongs to the AgentSession path | VERIFIED: no resolver export at pin `258073c32`; the retired helper is not kept as a compatibility path |

`ModelResolverRegistry` is a testable read surface implemented by `ModelRegistry`; it exposes catalog/availability, exact lookup, auth, and disabled-model queries. `ResolveModelScopeOptions::include_unauthenticated` maps the source option. The CLI enables it when `--api-key` is nonempty so the supplied key can be used with an otherwise unauthenticated scoped model.

## Test commands and results

- `cargo test -p pi-coding-agent --test suite_modes model_resolver::` — VERIFIED: 46 passed, 0 failed, 177 filtered.
- `cargo test -p pi-coding-agent --test differential_model_resolver` — VERIFIED: 11 passed, 1 ignored child-process probe.
- `cargo test -p pi-coding-agent --test main runtime_factory_api_key_scope_runs_in_an_isolated_process` — VERIFIED: the real runtime factory selects `anthropic/claude-opus-4-8` from scope with empty stored auth, applies `fixture-key`, and makes no provider request.

The frozen oracle imports the pinned resolver, registry, and AuthStorage. It uses in-memory fixture models and does not call live providers. The native list-model color and runtime API-key probes run in isolated child processes. Adversarial runtime/type shapes remain outside the accepted parity bar.
