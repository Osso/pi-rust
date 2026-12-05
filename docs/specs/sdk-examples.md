# SDK examples

SDK demonstrations follow the frozen `4f9e6f8a4` programs in `packages/coding-agent/examples/sdk/`. [Traceability](../porting/traceability/sdk-examples.md) separates program observer seams from actual SDK state proofs.

## What it must do

- [x] SDK03 replaces the prompt, clears append files, then appends instructions in a second session. Preserve the frozen date/cwd suffix, prompt/output order and disposal.
- [x] SDK09 creates four sessions: default storage/registry, custom storage, shared ephemeral key override and a built-in-only registry sharing default storage. Preserve all labels and disposal order without persisting the override.
- [x] SDK12 uses custom auth storage but an in-memory registry that ignores models.json, explicit Sonnet/off settings and read/bash tools (`example_sdk_full_control::replaces_discovery_settings_prompt_and_tools`, `defaults_use_private_runtime_paths_sonnet_and_environment_key`).
- [x] Console output matches Node formatting, including string arrays and diagnostic objects; JSON formatting is not a substitute. On a color-capable stdout, SDK02/04/13 color inspected values like Node (`color_console_*` tests in `example_sdk_custom_model`, `example_sdk_skills`, `example_sdk_session_runtime`).

- [x] SDK13 queue-output callback failures report on stderr with the frozen session-listener prefix and Error name/message, then continue. No deferred post-transition rejection; V8 stack text is omitted under the approved gap.
- [x] SDK13 replacement does not generate queue updates through an extra pre-disposal abort; frozen teardown does not call abort. Actual runtime source probe and exact stdout differential cover these separately.

## How it works

- [Source mappings and proof](../porting/traceability/sdk-examples.md).

## Implementation inventory

- `crates/pi-coding-agent/examples/sdk/`: opt-in native programs.
- `oracle/sdk-examples-oracle.ts`: complete frozen programs, controlled SDK/provider I/O.
- `oracle/sdk-runtime-state-oracle.ts`: actual registry/storage on disposable files.
- `oracle/sdk-resources-state-oracle.ts`: actual resource-loader/session state.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/example_sdk_custom_prompt.rs`
- `crates/pi-coding-agent/tests/example_sdk_api_keys_and_oauth.rs`
- `crates/pi-coding-agent/tests/example_sdk_full_control.rs`
- `crates/pi-coding-agent/tests/example_sdk_session_runtime.rs`: real source queue-listener catch/replacement plus exact stderr child proof.

## Known gaps (current cycle)

- [x] Current-pin SDK state/oracle migration, resource examples and console formatting: all thirteen `example_sdk_*` targets compare with the pinned programs (the oracle refuses a non-pinned source head) and pass in the full suite (`a6ed076b1`); console colors at `e8dea93f1`.
- [x] Final lane acceptance closes on the current workspace clippy, source inventory and full-suite evidence; inherited historical gaps stay recorded in the [traceability](../porting/traceability/sdk-examples.md).

## Out of scope

Live provider requests and remote SSH hosts are excluded from verification.
