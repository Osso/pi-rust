# agent-model-tool.ts

## Common pin `0da55c1d3` — serialized result details

`setAgentModel` emits `agentId`, optional `provider` and `modelId`, then `thinkingLevel`. The agent loop carries these ordered details into the session JSONL without reordering. `set_agent_model::live_effective_results_and_effort_literals_match_frozen_session` compares the exact serialized details from the Rust tool and the frozen TypeScript tool on live child sessions.

Re-pin audit for `258073c32`: the delta from `4f9e6f8a4` changes formatting only. No source branch or runtime contract changed; the proof below remains applicable.

## Current lane closure — 2026-10-25

Whole frozen file re-audited against `agent_model_tool.rs`; all source symbols/branches below retain their differential and real-runtime proof. All nine `set_agent_model` tests pass on the current integrated lane (`/tmp/agents-core-model-focused.log`), including both directions of persisted process-owned SQLite mutation. Production bound children now retain this live surface instead of losing it at the transcript wrapper; actual SDK child model/effort/registry/cycle RED→GREEN is recorded in [child-session](child-session.md). Workspace all-target check passes with zero warnings at the child-session checkpoint. This closes this module, not whole agent-session or runtime.ts parity.

Integrated through `58301d0a` by canonical merge `128df8af`. Evidence below is bounded model-tool proof, not completed agent-session parity. Shared-validator optional-null and union-order repairs through `f86144ba` are now integrated by `8d9bb557`; independent bounded proof at `8d9bb557` passes nine model-tool and five viewed-target tests. Model clippy stopped on six control-library diagnostics. Exact commands, scope and remaining gates: `/tmp/pi-rust-repin-validation-model-verify/REPORT.md`. [Control/store integration boundaries](../../specs/control-store-repin.md#integration-status--2026-10-21) remain separate.

Frozen source: `4f9e6f8a4c0065d81b10e7177b28d5082f0bc30d`, `packages/coding-agent/extensions/agents-core/src/agent-model-tool.ts` (whole module).

Rust: `bundled_extensions/agents_core/agent_model_tool.rs`; exact registration in `registration.rs`, child capability suppression in `core/tool_capabilities.rs`; source-implied optional-effort mutation method in `ViewedSessionMutationTarget` and `AgentSessionMutationTarget`; direct live setters/publication in `core/agent_session.rs`.

| Source symbols/branches | Behavioral evidence | Level |
|---|---|---|
| `registerSetAgentModelTool`, complete schema and registration metadata | `set_agent_model::registers_agent_model_tool_without_approval` compares real frozen factory metadata | TS differential |
| `readRequestedModel`: absent/blank pair, half pair, at least one change; validation before lookup | `errors_and_order_match_frozen_registered_tool` | TS differential |
| `resolveLiveAgentMutationTarget`: missing, background-before-inactive, inactive, missing live session | same error differential | TS differential |
| `hasMutationSurface`: no mutation target; optional absent model | `missing_mutation_surface_and_absent_model_properties_match_source`; remaining structural properties are required by Rust trait | TS differential |
| `setAgentModel`: model+effort, JS whitespace, clamped effective result, selected-agent preservation | `live_request_keeps_old_model_next_request_uses_effective_model_and_effort` | Native live AgentSession + faux provider |
| Current request unchanged, no cancellation; next request receives new model/effective effort | same held-request test records provider inputs | Native runtime boundary |
| Existing parent `set_model` delegates without losing default writes; selected-view mutation remains independent | `parent_default_set_model_path_retains_model_and_effort_defaults`; five existing `agent_session_mutation_target` tests | Native targeted regression |
| Source direct setters publish effective metadata; child settings unchanged | same test observes every store publication (not only final state), captured request cancellation token in owning test thread, and global settings | Native runtime boundary |
| Effort-only, model-only, model+effort, unknown model, all effort literals and nonreasoning clamp | `live_effective_results_and_effort_literals_match_frozen_session` (13 cases) uses source factory with real source AgentSession setters | TS differential |
| Optional provider/model result properties and `SetAgentModelDetails` | `missing_mutation_surface_and_absent_model_properties_match_source` compares omitted properties and no-model text | TS differential |
| Ownership rejection and lifecycle revision preserved | `mismatched_persisted_owner_rejects_model_and_effort_before_live_mutation`; real source-created process-owned state, unchanged live model/effort and same TS reader | Cross-runtime SQLite boundary |
| TS-created state → Rust registered tool mutation → same TS reader; reciprocal fresh Rust state → same TS reader | `source_owned_state_and_fresh_native_state_are_readable_by_same_source_after_tool_mutation` covers both directions, model+effort and effort-only | Cross-runtime SQLite boundary |
| Schema runtime argument admission (14 cases) | `schema_argument_admission_matches_source_validation` passes after the shared-validator repair at `8d9bb557` | Independent TS differential |

Five focused behavioral mutants killed: ignore explicit effort; resolve selected instead of requested agent; skip pre-mutation publication; cancel held request; publish requested instead of effective effort. The first cancellation mutant survived because an assertion inside a faux task was swallowed; the assertion now observes the captured token in the owning test thread and kills it. Source/native fixture manifests record frozen source SHA-256, source revision, schema version 15, captured time, initial-state hash and both post-mutation observations.

Historical checkpoint evidence: eight contract tests passed across focused runs, one shared-validator differential failed; five existing selected-view regression tests passed. These runs do not establish post-repair acceptance. At checkpoint `58301d0a`, the broader `agent_session` integration target could not compile unrelated mailbox fixtures (`recipient_host` missing and retired `RuntimeMailboxMessageStatus::Delivered`). That historical failure is not a current canonical test result; fixture repairs are a separate lane, not evidence of broader session acceptance. Frozen source validator retains/coerces optional null strings and rejects null effort; integrated Rust validation no longer strips optional nulls and tries union candidates in declaration order. Independent post-repair model-tool verification now passes; the control-library lint gate remains open. Shared validation still records 118 schema cases, 117 matching and one known nullable-array source throw awaiting user classification, plus the proven per-node hidden-kind representation gap ([validation trace](validation.md), `/tmp/pi-rust-repin-validation/API-PACKET.md`). No workaround or waiver is applied. The current closure above promotes this audited module only; historical evidence does not promote broad agents-core. Governing contract: [spec](../../specs/set-agent-model.md).
