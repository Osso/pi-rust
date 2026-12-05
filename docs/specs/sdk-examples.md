# SDK examples

SDK demonstrations illustrate native SDK use. [Traceability](../porting/traceability/sdk-examples.md) separates program observer seams from actual SDK state proofs.

## What it must do

- [x] SDK13 replacement does not generate duplicate queue updates or stale output.
- [x] SDK03 replaces the prompt, clears append files, then appends instructions in a second session. Preserve the date/cwd suffix, prompt/output order and disposal.
- [x] SDK09 creates four sessions: default storage/registry, custom storage, shared ephemeral key override and a built-in-only registry sharing default storage. Preserve all labels and disposal order without persisting the override.
- [x] SDK12 uses custom auth storage but an in-memory registry that ignores models.json, explicit Sonnet/off settings and read/bash tools.
- [x] Console output matches Node formatting, including string arrays and diagnostic objects; JSON formatting is not a substitute. On a color-capable stdout, SDK02/04/13 color inspected values like Node.
- [x] SDK13 queue-output callback failures report on stderr with the session-listener prefix and Error name/message, then continue. No deferred post-transition rejection; V8 stack text is omitted under the approved gap.
- [x] SDK13 teardown does not call abort before disposal.
- [x] Final lane acceptance closes on the current workspace clippy, source inventory and full-suite evidence; inherited historical gaps stay recorded in the [traceability](../porting/traceability/sdk-examples.md).

## How it works

- [Source mappings and proof](../porting/traceability/sdk-examples.md).

## Implementation inventory

- `crates/pi-coding-agent/examples/sdk/`: opt-in native programs.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/example_sdk_session_runtime.rs::queue_subscription_rebinds_without_duplicate_or_stale_output`: queue subscription replacement without duplicate or stale output.
- `crates/pi-coding-agent/tests/example_sdk_custom_prompt.rs::sdk03_replaces_and_appends_prompts_with_ordered_disposal`: replacement and appended prompt requests, date/cwd suffix, output and cleanup order.
- `crates/pi-coding-agent/tests/example_sdk_api_keys_and_oauth.rs::sdk09_four_registries_share_only_the_ephemeral_default_key`: default/custom registry files, shared runtime key, labels, and disposal order.
- `crates/pi-coding-agent/tests/example_sdk_full_control.rs::sdk12_explicit_options_and_private_auth_ignore_custom_models_file`: private auth, built-in-only registry, Sonnet/off and tools in provider context.
- `crates/pi-coding-agent/tests/example_sdk_custom_model.rs::sdk02_model_array_uses_plain_and_colored_node_inspection`: literal plain and colored model-array output.
- `crates/pi-coding-agent/tests/example_sdk_skills.rs::sdk04_skill_and_diagnostic_console_values_have_node_formatting`: literal plain and colored skill-array and warning-object output.
- `crates/pi-coding-agent/tests/example_sdk_session_runtime.rs::sdk13_run_prints_colored_undefined_for_in_memory_session_files`: complete colored session-file output for an in-memory runtime.
- `crates/pi-coding-agent/tests/example_sdk_session_runtime.rs::sdk13_queue_output_failure_reports_stderr_and_continues`: real stderr and successful subsequent colored queue update.
- `crates/pi-coding-agent/tests/example_sdk_session_runtime.rs::sdk13_runtime_disposal_does_not_abort_queued_session_first`: pending queue at invalidation and absence of abort-induced queue update during disposal.

## Out of scope

Live provider requests and remote SSH hosts are excluded from verification.
