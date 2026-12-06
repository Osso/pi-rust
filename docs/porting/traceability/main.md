# Coding-agent main

Frozen: `packages/coding-agent/src/main.ts` at `258073c32` (1,420 lines).
Native: `crates/pi-coding-agent/src/main_runner.rs`, binary `src/bin/pi.rs`.

**Baseline audit:** parity with `4f9e6f8a4` was established on 2026-10-25. [Contracts](../../specs/main-startup.md), [session cwd](../../specs/session-cwd.md), [HTTP authority](http-dispatcher.md).

## Approved post-pin delta b9f0a260e (2026-12-01)

[Exact delta and evidence](../deltas/startup-session-reuse.json). The common pin remains unchanged. Native `open_with_control_db` from the earlier cwd delta supplies all required constructor support.

| Source branch | Native mapping | Behavioral proof |
|---|---|---|
| `cli/open-session.ts::openSessionOrExit` | `open_session_or_exit` opens with explicit DB after the existing transcript guard, archive restoration and new-path cwd decision. | RED/GREEN `startup_session_paths_and_existing_ids_restore_explicit_db_like_delta`, `session_argument_for_new_file_uses_resolved_startup_cwd`, `session_argument_restores_archive_before_open`; indexed missing-file failure remains covered by the actual CLI. |
| `createSessionManager` `--resume` | `open_picker_selection` restores, opens with explicit DB, checks runtime availability if supplied and returns the manager. `select_session_for_process` returns that owned value; `create_session_manager` returns it directly, stops the theme watcher, and does not restore/open again. | [Picker terminal proof](session-picker.md#approved-post-pin-delta-b9f0a260e-2026-12-01), real `resume_flag_selects_a_session_and_starts_interactive_mode` and queued cancellation/archive PTY tests. |
| `createSessionManager` existing `--session-id` | The exact local-ID branch opens with explicit DB. New ID creation is unchanged. | `startup_session_paths_and_existing_ids_restore_explicit_db_like_delta` compares the actual list/ID/open source calls and checks the native startup branch. The source reads back a native name update. |

VERIFIED: 32 focused native tests and 4 exact-delta picker tests pass; the three startup binding tests failed before production edits. Logs and source invocation are in the delta evidence. Reverse-scan, read-only and continue behavior are outside this slice.

## Startup picker stale rows (568f78172 through ca9ba92c4)

| Source branch | Native mapping | Behavioral proof |
|---|---|---|
| `openSessionFromPicker` restores the archive, then validates the transcript before opening the session or checking runtime availability. | `open_picker_selection` uses the same archive-aware guard as indexed `--session`. It returns `Session transcript is missing: <path>` to picker validation without a CLI `Error:` prefix. Existing archive restoration errors still propagate. | `main_interactive::{resume_picker_rejects_missing_active_transcript,resume_picker_rejects_missing_legacy_archive}` select rows in the active and archived views. RED: both enter the main UI. The tests require the exact error line, Escape cancellation, an unchanged SQLite metadata row during and after selection, and no replacement transcript. |

`ca9ba92c4` describes the missing-copy case in the session help. An explicit new `--session <path>` still opens as before; an indexed `--session <id>` with no transcript still exits with the `Error:` prefix.

`startup_session_paths_and_existing_ids_restore_explicit_db_like_delta` compares the current pin and `b9f0a260e` against Rust. The old values that omitted the explicit DB are checked only with the hash-locked `historical` selector for `0da55c1d3`.

## Re-pin 4d836f6c5: RPC orchestration controls and server dispatch

**VERIFIED (pinned source diff):** `main.ts` passes the first-party orchestration store and steering callback to RPC mode when orchestration exists. The shared controls read `runtime.session.sessionId` when steering or cancellation runs, not only at startup.

**Rust mapping:** `main_runner/runtime_factory.rs::create_interactive_orchestration_controls` now accepts `AgentSessionRuntime` and reads its current session ID inside both callbacks. RPC startup passes `RpcAgentControls { store, steer }` when `FirstPartyOrchestration` exists. `example_rpc_demo_harness` and `pi_mode_harness` pass `None` for the widened RPC API.

**VERIFIED (Rust behavior):** `tests/support/main_orchestration_controls.rs::runtime_callbacks_read_the_replaced_session_at_invocation` replaces the runtime session, then calls steering with the old startup ID and cancels a child owned by the replacement session. Both callbacks act on the current runtime session. **VERIFIED (Rust process boundary):** `main_runner.rs` dispatches `server` before question and control commands; `tests/server_daemon.rs` compares real `pi server`, connector and invalid-usage behavior with the pinned daemon.

## Re-pin audit — 258073c32

The pinned implementation is present and focused proof passes. Whole-workspace integration gates and Clippy remain deferred to the integration gate.

| Pinned source delta | Rust mapping | Proof status |
| --- | --- | --- |
| Register `claude-bridge`, `exit-command`, `periodic-checks`, `supervisor-session`, and `t3-code` in source order. | `FIRST_PARTY_EXTENSION_NAMES`, `create_first_party_extension_factories`, and `register_small_extensions`; Claude Bridge uses the existing native implementation with the package source path. | **VERIFIED (Rust):** `cargo test -p pi-coding-agent --test main` passes 30 tests (1 ignored); `bundled_extensions_commands::registers_all_small_extensions_under_source_ids` passes 1/1. Logs: `main-pin-targeted-current-pin.log`, `bundled-extension-registration-current-pin.log`. |
| Require `--model` when a nonempty `--provider` is set; read `--offline` from parsed options; resolve initial file arguments from the selected startup `cwd`. | `build_session_options`, `offline_argument_is_enabled`, and `prepare_initial_message`. | **VERIFIED (Node v26.11.1 + Rust):** `main_process::provider_without_model_error_matches_pinned_cli` passes 1/1. **VERIFIED (Rust):** `main_pin_behavior_tests` passes 2/2; the `main` target includes startup-cwd file-argument coverage. The differential normalizes only the differing package-root path in stderr. Logs: `main-provider-model-current-pin-node-26.11.1.log`, `main-pin-lib-current-pin.log`, `main-pin-targeted-current-pin.log`. |
| Report runtime diagnostics once before `--list-models` and mode dispatch; report every returned model-fallback message as a warning, and pass the no-model message to interactive login guidance. | `take_unreported_diagnostics`, `write_diagnostics_to_stderr`, `model_fallback_diagnostic`, and `interactive_model_fallback_message`. | **VERIFIED (Node v26.11.1 + Rust):** `main_process::startup_reports_runtime_diagnostics_before_list_and_print_dispatch` passes 1/1 and compares exact stdout, stderr, and exit status for the API-key diagnostic before both `--list-models` and print dispatch. The provider-without-model process differential confirms the no-model warning. **VERIFIED (Rust):** `main_pin_behavior_tests` passes 2/2, including fallback warning and interactive guidance behavior. Logs: `/tmp/pi-rust-repin2/cli/logs/main-runtime-diagnostics-dispatch-node-26.11.1.log`, `main-provider-model-current-pin-node-26.11.1.log`, and `main-pin-lib-current-pin.log`. |
| Allow an external-alias-shaped argument when its resolved filesystem path exists; keep missing aliases read-only and rejected. | `cli/export_terminal.rs` resolves the candidate before applying the alias rejection. | **VERIFIED (Node v26.11.1 + Rust):** `main_process::existing_external_alias_path_export_matches_pinned_cli` passes 1/1. **VERIFIED (Rust):** `export_terminal::` passes 6/6, including existing-path and missing-alias cases. Logs: `main-alias-path-current-pin-node-26.11.1.log`, `export-terminal-current-pin.log`. |
| Rust-only single writer: refuse a session held by another live Pi process. | `load_main_session` calls `refuse_second_session_writer` after `create_session_manager`; `session_directory::find_other_session_writer` reconciles the session's main listeners and excludes the current PID. | `startup_session_name::second_writer_is_refused_while_another_process_holds_the_session` (real RPC first writer, refused second writer with unchanged transcript, reopened after exit).
| Open a missing explicit `--session` path with the resolved startup cwd; reject an indexed session ID whose transcript is missing instead of creating a replacement. | `create_session_manager` selects `open_session_or_exit` with `cwd` and whether the result came from the session index. The helper checks the archive-aware transcript path before restore and passes `cwd` to `SessionManager::open` only when the transcript is absent. | `tests/main.rs::session_argument_for_new_file_uses_resolved_startup_cwd`; `tests/main_process.rs::indexed_session_without_transcript_fails_instead_of_recreating_it`.
| Preserve the already-matched startup session ID for incoming control claims, main rules scope, trust fallback, empty model-scope result, API-key unauthenticated scope, and restart event. | Existing Rust startup and runtime code. Interactive live child lookup uses `multi_agent_runtime_handles`, and cancellation binds to the owner session ID. The e731bb033 selection delta replaces the bridge callback with `FirstPartyOrchestration.is_agent_view_user_owned`, set for the interactive-mode lifetime. | **VERIFIED (source-diff audit):** the session-ID, rules, trust, model-scope, API-key, restart-event, and live-child paths remain unchanged. The new interactive-view ownership predicate and remaining e731bb033 startup deltas are implemented and verified below. |

## Re-pin e731bb033

- **VERIFIED:** runtime diagnostics are written to stderr before `--list-models`, `--list-tools`, `--list-extensions`, and print dispatch. `main_process::startup_reports_runtime_diagnostics_before_list_and_print_dispatch` passes 1/1 (`/tmp/pi-rust-repin3/cli-ext3/main-list-diagnostics2.log`).
- The pinned startup takes over stdout after worktree resolution and before migrations; Rust follows that order in `main_runner.rs`.
- **VERIFIED (Node and Rust subprocesses):** a self-restart handoff with a nonempty session and `--name` preserves the stored name. `main_process::self_restart_does_not_apply_a_cli_session_name_override` passes 1/1 (`/tmp/pi-rust-repin3/cli-ext3/main-restart-name8.log`).
- The question CLI dispatcher runs before generic control handling. Help routing is covered by `questions_tui::tests::command_dispatch_routes_question_help_and_ignores_other_commands` and `questions_control::tests::help_is_written_to_the_expected_stream`.

## Re-pin e731bb033: interactive view ownership

The frozen startup path replaces the interactive view-selection callback with `isAgentViewUserOwned`. Rust shares an `AtomicBool` with the agents-core extension runtime, leaves it false for non-interactive modes, and sets it true after `InteractiveMode` construction and mutation-target binding. This lets `agents.select` reject before changing the selected store view. The request-handler behavior is covered by `suite_core_1::agents_core_runtime::request_handler_rejects_agent_selection_for_user_owned_interactive_view` and `request_handler_selects_agent_in_noninteractive_mode`; `tests/main.rs::first_party_factory_list_partitions_the_source_names` and `first_party_factories_load_and_register_agent_tools` pass 2/2.

## Re-pin `50383689c` — remote sub-agent startup

`create_session_manager` applies `Args.subagent_of` only to a new persisted session. A nonempty reference sets `NewSessionOptions.parent_session` and `is_subagent`; the parsed `--name` becomes `subagent_name`. Resume, in-memory sessions, and other startup paths keep their existing options. The `server_remote` mixed-engine tests exercise this through a real RPC worker process; reciprocal header and metadata proof is in [session storage](session-jsonl-storage.md) and [remote child](remote-child-session.md).

## Common pin `0da55c1d3` — optional first-party factories

`optionalFirstPartyExtensionFactory` excludes `browser-cli`, `claude-bash-hook`, and `pyrun` from the startup factory list when their executables are unavailable. Rust checks the same commands before adding a factory to the load list. Direct extension registration retains its own checks, as in the frozen extensions. `main_process::extensions_command_omits_each_unavailable_optional_factory` checks the `pi extensions` rows and count with each executable missing in turn; `extensions_command_lists_the_ported_first_party_extensions` checks the complete inventory when all three are available.

## Exports

- `MainOptions` → `main_runner::MainOptions`: native inline extension factories; factory/load and runtime tests in `tests/main.rs`.
- `main` → `main_runner::main`: `tests/main_process.rs` exercises the actual executable and existing frozen CLI process fixtures; `tests/main_interactive.rs` exercises real terminals.
- `runCliActionOrReportError` → `run_cli_action_or_report_error`: native exit-code/error behavior test.
- `runInteractiveActionOrReportTerminalError` → corresponding native helper: terminal-error classification, callback, and original error propagation tests.

## Whole-module audit

- Startup order: removed relay command rejection; read-only terminal export; standalone validation; resident consoles; architect/supervisor services; offline environment; bootstrap settings/proxy/HTTP configuration; package/config/login/control/debug/sessions dispatch; restart handoff; coordination and first-party factories; diagnostics/version/export/catalog refresh. Existing process tests cover exact stdout/stderr and early-exit ordering. Terminal export and resident/relay implementation proof remains in their own module traces.
- Session setup: app-mode/stdout selection, RPC file rejection, fork/session-ID validation, worktree/migrations, startup settings/first setup, session-dir precedence, empty-session sweep, selection, metadata binding, missing-cwd recovery, interrupted tools/restart notice, name validation and incoming-message claim. Native helper, process and PTY tests cover these paths, including standalone skipping restart/coordination/sweep/reconciliation.
- Runtime creation: per-cwd trust cache and startup UI, exact resource-loader options/extension flags, main-session rules scope, shared auth storage, diagnostic aggregation, scoped/CLI model and thinking/tool/API-key choices, internal orchestrator capability, shared-channel callback and mutation resolver. `tests/main.rs` exercises concrete services, supplied trust contexts, scoped choices, and repeated runtime creation.
- Final dispatch: runtime HTTP settings, help/model/tool/extension lists, piped stdin and file/image preparation, theme/deprecation/runtime diagnostics, missing models/benchmark guards, RPC/interactive/print modes, terminal errors and cleanup. Existing process/PTY tests cover metadata/list output, print/JSON/RPC, embedded assets, offline child environment, resume, setup, shutdown/restart and fatal import.
- First-party factory list follows frozen order and command availability. Re-pin 258073c32 deletes the OpenAI remote-compaction extension and its Rust registration, endpoint tests, oracle, and interactive endpoint labels. Provider-native saved-history loading, request serialization, materialization, and editing remain.

## Successor corrections

- Missing `.jsonl.zst` names are transcript paths. Cross-project `--session` opens the original rather than prompting/forking. Explicit and picker-selected archives restore through the control DB before opening. Native RED/GREEN: `/tmp/settings-models-main-sessions-{red,green}.log`.
- Removed the old-only new-session warning and cross-project confirmation workflow.
- Global httpProxy is applied before bootstrap configuration and after runtime settings load, preserving existing environment values including empty strings. A real child with `--version` proves this. The factory owns one AuthStorage so runtime-only API keys survive recreation. Native RED/GREEN: `/tmp/settings-models-main-runtime-{red,green}.log`.
- Main and package trust prompts now use the existing startup selector on a process terminal. The adapter propagates Result and runs the Rc TUI on one blocking worker/current-thread runtime with read-only settings. Both real PTY tests assert the saved Trusted decision: `/tmp/settings-models-trust-pty-{red,green}.log`.
- The old fatal-import PTY fixture did not answer frozen's confirmation. It now waits for the actual confirmation and sends Enter; its exit-code-1 assertion is unchanged. No production import behavior changed.

## Proof

- Native main helpers/runtime: 27 tests, `/tmp/settings-models-main-merged-native.log`.
- Existing actual process fixtures: 20 tests, `/tmp/settings-models-main-merged-process.log`.
- Current process-fixture corrections (Node v26.11.1 + Rust): `main_process::embedded_theme_assets_are_byte_copies_of_the_pinned_source`, print, JSON, print-with-embedded-assets, and empty-RPC-stdin tests pass 1/1 each. The theme comparison covers the two copied JSON themes only; the Rust package's `package.json` contains Rust-specific build/dependency entries and is not a byte-copy asset. `write_models` now emits valid JSON, so each mode reaches the mock provider. Logs: `/tmp/pi-rust-repin2/triage-tools/isolated/24_embedded_theme_assets-correct-target-after-6230ad690.log`, `25_json_mode-correct-target-after-6230ad690.log`, `26_print_mode-correct-target-after-6230ad690.log`, `27_print_mode_embedded-correct-target-after-6230ad690.log`, and `28_rpc_empty_stdin-correct-target-after-6230ad690.log`. The same fixture also passes the Supervisor-rules and offline-child process tests; logs `main_process_configured_supervisor_session_loads_supervisor_rules_in_main_process-after-6230ad690.log` and `main_process_offline_environment_reaches_child_processes_differential-after-6230ad690.log`.
- Re-pin Supervisor rules scope: `main_process::configured_supervisor_session_loads_supervisor_rules_in_main_process` passes 1/1 with an isolated mock provider and captures the real provider request.
- Main PTY subset: all 11 tests pass after final parent integration in `/tmp/settings-models-main-merged-pty.log`.
- Proxy/default HTTP and settings persistence proof: [HTTP](http-dispatcher.md), [settings](settings-manager.md).
- Final checkpoint/revision ledger: [successor proof](../settings-models-successor-proof.md).

## Approved gaps

Debug REPL remains the existing approved gap; Windows-only branches and adversarial/exotic inputs, numeric extremes, OS/runtime fault shapes and scheduling races follow AGENTS.md. Existing native-extension, embedded-asset and stack-text approvals remain unchanged. No new semantic deviation is introduced.

- Re-pin 293fea626 (`b468dfc02`): `create_session_manager` rejects `--resume` on non-terminal stdin before opening the picker. `main_process::terminal_required_resume` holds the input pipe open and requires status 1, empty stdout and the frozen `--session <id>` suggestion.

- Re-pin 20f811c34 / 88c17d82f removes session autostart and both standalone relay handlers. `removed_relay_commands_fail_before_starting_a_session` checks both commands, exact stderr, status 1, no stdout or session directory.

Bug hunt 2026-11-28: empty `--session-dir`/`PI_CODING_AGENT_SESSION_DIR` fall through to settings.sessionDir (frozen main.ts:1027-1031 truthiness). Proof: `empty_session_dir_flag_and_env_fall_through_to_the_configured_directory_like_frozen`.

Re-pin 9f50456b3 / 180e365a9 supersedes the previous no-model warning rule. Startup's missing-model reason is reported by the mode: interactive gets the exact fallback message, RPC starts and reports it in state and prompt replies, and print/JSON exit 1 with the exact reason before emitting output. Replacement sessions add a runtime warning; initial startup does not add a duplicate warning. `main_process::rpc_keeps_running_without_a_restorable_model_until_set_model`, `print_mode_exits_with_unrestorable_model_error`, and `json_mode_exits_without_emitting_output_for_unrestorable_model` cover the real CLI. `runtime_factory_creates_services_and_reports_missing_models` checks that startup supplies the reason without the duplicate diagnostic. `main_interactive::interactive_startup_shows_unrestorable_model_reason` checks the visible warning on a real PTY. VERIFIED (2026-11-30): CLI missing-model tests pass 3/3, including a model-less → new → restored-session transition and the single replacement warning; runtime factory and interactive PTY tests pass 1/1 each. The existing startup list/print diagnostic differential passes 1/1. Logs: `/tmp/pi-rust-repin6/session/final-rpc-print-json-main-process.log`, `green-main-factory-no-model.log`, `green-interactive-model-warning.log`, and `final-main-diagnostics.log`.

Delta audit 2026-11-29: an explicit startup thinking level (--thinking or a model suffix) is written to session metadata even when unchanged (88cd3c867). Proof: `cli_model_thinking_suffix_is_saved_to_the_session`.
At pin `0da55c1d3`, `main.ts:1219–1222` checks the live model, which is `unknown/unknown` after failed resolution. Rust writes the effective `off` level for `--thinking high` in this case. `main_process::cli_thinking_with_placeholder_model_is_saved_as_off` resumes a nonempty transcript in both CLIs and reads `off` from their control DBs after RPC exits. The metadata format and writer are unchanged; the frozen reader also read `off` from the Rust DB (`/tmp/pi-rust-fix-placeholder-model-gates-db-cross-read.log`). RED with the original Rust gate returned `None` (`/tmp/pi-rust-fix-placeholder-model-gates-red.log`).

Bug hunt 2026-11-29: string flags `--fork`, `--session`, `--export`, `--api-key` and `--permission-prompt-tool` use JS truthiness (an empty value is absent), and `--name` uses JS `trim`. Proof: `empty_session_and_fork_values_are_absent_like_js_truthiness`.

Bug hunt 2026-11-30: runtime factory startup trust consults the saved trust decision before the no-resources default (frozen `cached ?? override ?? trustStore.get(cwd) ?? !hasTrustRequiringResources`); a saved "Do not trust" for a resource-free project was ignored. Proof: `startup_trust_honors_a_saved_decision_for_a_resource_free_project`.
- w28 alignment: `--list-tools`/`--list-extensions` bind extensions before writing unreported diagnostics (frozen main.ts:1264-1265). Runtime diagnostics are fixed at runtime creation, so the order is observable only when binding throws (frozen then prints nothing); no dedicated test.
