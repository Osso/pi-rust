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
- [ ] Successful request/event behavior stays unchanged; optional deferred methods are not modified.
  The full dispatch lifecycle matrix has no native test yet (the oracle test was deleted in 5885d8c56).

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
| Positive lifecycle | `compat::registered_provider_receives_the_explicit_api_key`, `compat::stream_simple_injects_the_env_key_and_keeps_reasoning_options`, and `compat::unregister_removes_only_the_named_source` cover parts of dispatch and registration. The full callback/input/event/result and registration/upsert/OAuth/reset/unregister matrix has no native test yet. |

Codex direct/lazy2controls pass; shared lazy/compat/alias/models47regressions and Agent31/loop43regressions pass. All16existing authority tests pass after the pure move and parent hook-diagnostic merge. Private ignored process entrypoints are exercised by active parent tests, not omitted behavior.

## Checkpoint

Parent36aba9a2 merged at0639d2d8. Workspace/all-target check0errors/0warnings; all-feature warning Clippy0owned findings, including new-signature audit at unchanged callers (1664existing warnings). Strict scoped TS/Biome/fmt and source inventory686rows/186679lines pass. [Registry map](../porting/traceability/model-registry.md#remaining-checkpoint-work) records artifact/revision bounds. Independent acceptance remains the parent's gate; this does not certify whole-provider parity.

## Out of scope

Protocol changes, source patches, dependencies, live endpoints/credentials and unrelated callback interfaces. The raw/simple Result migration does not widen deferred APIs.
