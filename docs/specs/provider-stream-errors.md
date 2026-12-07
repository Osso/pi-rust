# Synchronous stream acquisition failures

Preserve frozen `compat.ts`, `api/lazy.ts`, `types.ts`, agent-loop.ts and Agent lifecycle boundaries at the [common pin](../porting/source-lock.json). A synchronous throw is not a stream error event.

## What it must do

- [x] Registered raw/simple callbacks, missing API/environment lookups and API mismatches reject
  acquisition through CallbackError before a stream exists. Callback, missing-API and mismatch
  rejections are covered (see the proof table); the environment lookup failure (the Vertex ADC
  home-directory error, `SystemError` from `uv_os_homedir` ENOENT, no provider call) is covered by
  `compat::failing_environment_lookup_rejects_acquisition_before_a_stream_exists`.
- [x] Preserve Error branding/properties and arbitrary thrown values, including lone UTF16, without
  alternate dispatch or text projection (`compat::registered_stream_rejections_preserve_branding_and_raw_values`).
- [x] Lazy adapters return their outer stream immediately. Only the frozen async setup catch converts inner acquisition rejection to one assistant error event. A rejection of String(error) itself is process-uncaught, as proven by actual-source child processes.
- [x] Agent.runWithLifecycle converts at its own catch and always clears run state. Low-level
  agentLoop/Continue has no conversion catch: iteration and result reject with the original value
  (`agent::stream_acquisition_failure_ends_the_run_and_the_next_prompt_succeeds`,
  `agent_loop::rejects_stream_acquisition_without_fabricating_an_assistant_message`,
  `agent_loop::continue_rejects_stream_acquisition_with_the_original_value`).
- [x] The six registered built-in chat APIs accept raw and simple requests. A scripted text response
  emits `start`, `text_start`, `text_delta`, `text_end`, and `done` in that order. The final message
  matches the `done` message. The tests check the POST endpoint, headers, prompt, temperature,
  applicable token limit, and final message (see the success matrix).
- [x] A registered OpenAI Responses override receives the model, context, and caller options without
  loss. Raw dispatch omits simple reasoning; simple dispatch preserves it. Registration, partial
  upsert, and refresh replay each preserve ordered `start`/`done` events and settlement. OAuth-only
  upsert preserves the model and request auth. Refresh clears unrelated global registrations.
  Unknown and repeated unregister are no-ops; unregister restores the built-in API and removes the
  override's model, request auth, and OAuth entry
  (`provider_lazy_acquisition::provider_dispatch_matrix_registered_lifecycle`).
- [ ] Preserve successful per-API requests and events on the catalog-model route through
  `ModelsCollection`. The new built-in cases use synthetic models and exercise registered dispatch
  instead.
- [ ] Optional deferred fetch/cancel remain absent. The methods were retired; no callable interface
  or runtime outcome remains for a behavioral test.

## How it works

- [Registry symbol/branch map and checkpoint](../porting/traceability/model-registry.md)
- [Compatibility](../porting/traceability/compat.md)
- [Lazy catch](../porting/traceability/api-lazy.md)
- [Agent](../porting/traceability/agent.md) and [low-level loop](../porting/traceability/agent-loop.md)

ProviderStreams, registered callback and Provider/createProvider acquisition returns Result. ModelsCollection and LazyApi retain infallible outer streams; their setup consumes that Result. Existing StreamFailure wraps the same CallbackError, not a second rejection representation. `throw_callback_uncaught` moved unchanged to pi-js-compat in pure commit0863de71; its old Core path re-exports it. The one process hook remains in Core-base.

## Behavioral proof

| Boundary | Proof |
|---|---|
| Registered direct dispatch | `compat::unknown_api_throws_the_registration_error_before_returning_a_stream` and `compat::api_mismatch_is_reported_as_the_typescript_error_message` cover lookup and mismatch. `compat::failing_environment_lookup_rejects_acquisition_before_a_stream_exists` runs a child probe as a uid without a passwd entry and no `HOME` (`unshare --user --map-user`) and checks the exact rejection. `compat::registered_stream_rejections_preserve_branding_and_raw_values` checks both raw and simple callback rejection, including a renamed TypeError with properties and cause, raw UTF16, object, array and scalar values. |
| Agent and low-level loop | `agent::emits_full_lifecycle_events_for_run_failures` and `agent::stream_acquisition_failure_ends_the_run_and_the_next_prompt_succeeds` check Agent failure events, cleared run state and recovery. `agent_loop::rejects_stream_acquisition_without_fabricating_an_assistant_message` and `agent_loop::continue_rejects_stream_acquisition_with_the_original_value` check raw UTF16 rejections for loop and continue. A failing String conversion has no native test. |
| Lazy setup | `provider_lazy_acquisition`:4full raw/simple Error/raw UTF16 event/result outcomes; separate source/native process proof for uncaught conversion rejection |
| GitLab required consumer | `example_gitlab_duo`:4full backend acquisition negatives across Anthropic/OpenAI paths; source/native process proof for the catch's conversion rejection;6active tests pass |
| Registered override lifecycle | `provider_lazy_acquisition::provider_dispatch_matrix_registered_lifecycle` replaces the lifecycle test deleted in `5885d8c56`. Its six successful dispatches check exact callback inputs (including unpaired UTF-16 units), events, and results. It also checks the model, auth, and OAuth state through registration, upsert, refresh, and unregister. |
| Registered key and source selection | `compat::registered_provider_receives_the_explicit_api_key`, `compat::stream_simple_injects_the_env_key_and_keeps_reasoning_options`, and `compat::unregister_removes_only_the_named_source`. |

### Registered built-in success matrix

| API | Test in `crates/pi-ai/tests/compat.rs` |
|---|---|
| `anthropic-messages` | `provider_dispatch_matrix_anthropic` |
| `openai-completions` | `provider_dispatch_matrix_openai_completions` |
| `openai-responses` | `provider_dispatch_matrix_openai_responses` |
| `openai-codex-responses` | `provider_dispatch_matrix_codex` |
| `google-generative-ai` | `provider_dispatch_matrix_google_generative_ai` |
| `google-vertex` | `provider_dispatch_matrix_google_vertex` |

Codex direct/lazy2controls pass; shared lazy/compat/alias/models47regressions and Agent31/loop43regressions pass. All16existing authority tests pass after the pure move and parent hook-diagnostic merge. Private ignored process entrypoints are exercised by active parent tests, not omitted behavior.

## Checkpoint

Parent36aba9a2 merged at0639d2d8. Workspace/all-target check0errors/0warnings; all-feature warning Clippy0owned findings, including new-signature audit at unchanged callers (1664existing warnings). Strict scoped TS/Biome/fmt and source inventory686rows/186679lines pass. [Registry map](../porting/traceability/model-registry.md#remaining-checkpoint-work) records artifact/revision bounds. Independent acceptance remains the parent's gate; this does not certify whole-provider parity.

## Out of scope

Protocol changes, source patches, dependencies, live endpoints or credentials, and unrelated callback interfaces. The retired deferred fetch/cancel methods have no replacement.
