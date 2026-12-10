# interactive-mode (`coding-agent/src/modes/interactive/interactive-mode.ts`)

> **Scope after the [direct-provider removal decision](../../specs/retired-direct-providers.md).** The common login flow remains; the Bedrock setup dialog and its test below are historical.

Ported to `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs`.

## Fatal import exit: PTY input lifetime

VERIFIED: `target/gate-b7678e082-nextest.log:5353–5357` reports exit 0, expected 1. Decoding the `JsString` UTF-16 units shows `Replace current session with bad-session?`, `→ Yes`, then the empty editor; there is no fatal error text in the capture. The gate did not record input bytes.

VERIFIED: With util-linux `script -qefc` 2.42.4 and a raw PTY child, writing Enter and closing the input pipe delivered `0d 04`; holding the pipe open delivered only `0d`. At `a3bd31073`, the unchanged exact test passed once without a scheduling delay. To reproduce the race, run the same CLI and directory fixture under `script`, wait for the confirmation, pause only Pi’s main thread (`PTRACE_SEIZE`/`PTRACE_INTERRUPT`), send Enter, and detach after six seconds. Closing the pipe before detach reproduced exit 0; keeping it open produced exit 1. The terminal reader stayed live in both runs. Ctrl+D on an empty editor requests shutdown.

The scripted PTY helper now keeps its input pipe open until child exit. The fatal-import assertion still requires exit 1 with the same 25-second deadline; on failure it prints readable terminal text. No runtime behavior changed.

## Pin 0da55c1d3: default editor prompt history

Frozen `main.ts:1327–1336` passes the global control DB path even with `--no-session`; `interactive-mode.ts:640–647` gives it and the session's prompt templates to the default editor. Rust now passes both to `CustomEditor`. An absent path still disables migration and persistence. Initial transcript replay adds eligible messages in memory only; `/reload` restores the existing default editor and rebuilds the chat without reloading history.

`main_interactive::default_interactive_editor_searches_and_persists_global_prompt_history` starts a fresh native CLI under a PTY with two saved prompts, one now a skill-backed template. Ctrl+R must show the ordinary prompt as `1/1` before and after `/reload`. The test also checks that the filtered row stays in SQLite, new input is written, and `--no-session` writes no transcript. RED: Rust showed `0/0` in both searches and a mixed run left the prior rows unchanged. The actual pinned CLI wrote those rows and showed `1/1` in both searches. [Component-level persistence proof](interactive-custom-editor.md).

## Pin 0da55c1d3: settings theme refresh

Frozen `interactive-mode.ts:1066–1071,5151–5155` applies the theme on highlight or confirmation and refreshes the live TUI. Rust applies the theme and queues any settings write in the callback, but invalidates the live tree before rendering, after the selector's input borrow ends. The shared refresh also covers the extension theme setter and live file reload; the file watcher invokes it from a local task, not from input dispatch. The pin does not dispatch `/theme` as a built-in command.

`settings_theme_preview_renders_and_confirm_persists` drives the mounted `/settings` selector. It checks the light accent in terminal output without a write, then confirms dark, checks the dark accent in the returned settings list, and reads `"theme": "dark"` from disk. RED reproduced both the dark preview and a `RefCell already borrowed` panic on confirmation. Logs: `/tmp/pi-rust-fix-settings-theme-w112-red.log`, `/tmp/pi-rust-fix-settings-theme-w112-green.log`.

## Pin 0da55c1d3: session transition errors and status cleanup

VERIFIED: `session_transition_resume_failure_uses_frozen_catch_boundaries` restores a persisted interrupted transcript without the model's credentials. The normal selector, extension switch, and `resume_session` tool now reach the fatal handler (chat error `Failed to resume session: No API key found for faux.`, TUI stop, exit 1), rather than report `Resumed session`. Startup still catches the continuation failure without exiting; the confirmed missing-CWD retry returns switch and continuation rejections to its caller (selector displays the error; extension and tool reject without a success status). These are the separate catch boundaries in frozen `interactive-mode.ts:5862–5865, 5923–5985`; the initial `SessionOpenElsewhereError` also remains a rejection, covered by `resume_open_elsewhere_error_is_returned_before_current_session_teardown`.

Frozen discrepancy, superseded by approved delta [`ebf931b92`](../deltas/reopen-session-cwd.json): the pin omits `cwdOverride` when binding metadata, which can restore the missing saved cwd. The delta passes both the control DB and the selected cwd. The selector, extension and tool retry cases now reach continuation without fixture metadata repair. For `retry-switch-error`, the test writes non-session JSONL to the target after the missing-cwd prompt appears and then confirms. The second switch rejects with `Session file is not a valid pi session: <path>`; the current session ID, file and cwd remain unchanged. The delta's `agent-session-runtime.ts:314–319` and `session-manager.ts:1001–1024` reject the same file before teardown; deleting the plain file would instead open a new session.

VERIFIED: `session_transition_stops_outgoing_working_loader` holds a real model response and the `session_before_switch` hook, then exercises extension new and resume into an idle session. Both now stop and release the outgoing loader and clear its status region before the transition (frozen `interactive-mode.ts:1425–1432, 5946–5953`), as well as after it. RED: extension new retained the visible animation and resume detached it without stopping it. The existing import status cleanup is reused without changing its behavior.

Proof: `/tmp/pi-rust-fix-session-switch-red-final.log` (both regressions failed on unchanged production code) and `/tmp/pi-rust-fix-session-switch-green.log` (both regressions and six existing controls passed). After porting `ebf931b92`, `/tmp/pi-gate-44f0e18b4-nextest.log` failed only the obsolete retry error assertion. The updated eight-case test passes (`/tmp/pi-gate-44f0e18b4-resume-failure-nextest.log`), and a direct TypeScript delta switch probe confirmed the replacement error and unchanged current session.
## Pin 0da55c1d3: batched terminal input

Frozen `/settings` opens the selector before the next key (`interactive-mode.ts:3278–3294`). Provider selection mounts the API-key prompt before its first await (`login-flow.ts:144–164,305–323`). Rust now drains mode actions and UI requests after each terminal event. Queued async actions run on local tasks; the input loop waits for their first-poll acknowledgement, not their completion.

| One terminal read | Native test | RED → GREEN |
| --- | --- | --- |
| Enter then Down after `/settings` | `batched_keys_after_settings_submit_move_the_selector` | First row → second row |
| Enter then `a` on an API-key provider | `batched_keys_after_provider_selection_reach_the_api_key_prompt` | Empty prompt → `a` in the prompt and an empty main editor |

Logs: `/tmp/fix-batched-keys-red-interactive.log`, `/tmp/fix-batched-keys-green-interactive-final.log`. The login test uses a faux provider and does not submit the prompt. Directly polling the action in the UI task overflowed the stack in `tree_selector_navigates_to_the_selected_entry`; the baseline passed, and the local-task first-poll acknowledgement preserves that pass (`/tmp/fix-batched-keys-baseline-tree.log`, `/tmp/fix-batched-keys-green-action.log`).

## Re-pin 0da55c1d3: tree navigation queue flush

Frozen `interactive-mode.ts:5757–5784, 6005–6013` starts queue delivery from the successful navigation-result handler without waiting for it. Rust now removes the queued batch and its preview synchronously in that shared path, then starts delivery as a local task, so the tree selector stops the branch-summary loader, clears its activity, and restores Escape without waiting for prompt preflight. `branch_summary_cleanup_does_not_wait_for_queued_prompt_preflight` selects an earlier tree entry, queues a message during real branch summarization, blocks its extension input preflight, checks those controls, then releases the preflight and checks delivery. RED: the old code still displayed the branch-summary loader (`/tmp/claude-tree-flush-red-native.log`).
## Pin 0da55c1d3: queued retry abort text

VERIFIED: `abort_during_auto_retry_shows_retry_count_in_chat` reproduced `Operation aborted` after a faux provider error, automatic retry, and Escape, with the session counter reset before the UI drains its events; it now displays `Aborted after 1 retry attempt`. The listener formats the cloned aborted message using the emitting session's retry count, matching frozen `subscribeToAgent`/`handleEvent` (3507–3510, 3766–3769); persisted messages and RPC events are unchanged. RED and GREEN logs: `/tmp/pi-rust-fix-retry-abort-msg-red.log`, `/tmp/pi-rust-fix-retry-abort-msg-green.log` (4 retry-filtered tests passed).

## Re-pin e731bb033: compaction queue delivery

VERIFIED: each queued delivery error is reported without dropping adjacent messages. An ordinary prompt that rejects before acceptance is reported and skipped; a prompt that fails after acceptance restores the original compaction batch and clears the session queue. The Rust helper also handles prompt completion without a preflight callback, as the frozen promise handlers do. `rejected_prompts_and_failed_deliveries_do_not_drop_later_messages`, `accepted_prompt_failure_is_reported_after_following_messages_are_delivered`, `native_audit_compaction_flush_delivers_after_a_rejected_command`, and `native_audit_compaction_flush_reports_prompt_rejected_before_acceptance` cover these branches. See [compaction queue delivery trace](compaction-queue-delivery.md).

## Re-pin e731bb033: wait-agent thinking duration

The pinned `addCompletedThinkingDurationBeforeToolCall` omits `wait_agent` when checking for a visible tool row. Native now uses the same name filter. `wait_agent_only_turn_omits_thinking_duration` reproduces the pre-fix extra `Thought for 6s` line and passes alongside the ordinary read-tool duration regression.

## Re-pin e731bb033: duplicate-turn reply filtering

Frozen transcript rebuilds omit assistant messages tagged as duplicate turns. Native records each `DuplicateTurnAssistant` message-end marker for its session and consumes one matching stored assistant message per marker during each rebuild. `render_session_entries_excludes_marked_duplicate_assistant_turn` verifies that two value-identical stored replies still render once; the marker copy is local to each rebuild so later rebuilds remain filtered.

## Re-pin e731bb033: model-cycle status

When cycling cannot select another model, frozen interactive mode shows `No other model in scope; use /scoped-models to choose models to cycle` for both scoped and unscoped targets. Native now uses that exact status; `cycle_model_with_no_alternative_reports_scoped_model_guidance` passes 1/1. Thinking-level cycling calls the viewed target's own `cycle_thinking_level` operation; its capability contract is tracked in [interactive-session-mutation-target](interactive-session-mutation-target.md).

## Re-pin 258073c32: shared model selection

`/model` argument completions and exact model lookup now use the shared `list_selectable_models` helper. With no scoped models, it reads available registry models. With a scope, it preserves order and cached model values but omits provider/model pairs disabled by the current registry. `model_completions_and_exact_lookup_share_selectable_models` passes 1/1 for completion and exact-lookup IDs; `viewed_child_candidates_preserve_target_errors_before_registry_catch` passes 1/1 after updating its fake registry for the new method. [Helper trace](interactive-model-search.md).

## Re-pin 258073c32: coordination text

`add_message_to_chat` now applies the pinned compaction helper before user-message and skill rendering, while retaining original text for editor history. Own question replies remain visible when coordination hiding is enabled and omit the mailbox envelope/request ID. Coordination messages with a leading periodic-checks tag render only that tag. Actual chat tests cover both outputs; see [coordination visibility trace](coordination-visibility.md).

## Re-pin 258073c32: live child tool results

Frozen interactive mode displays a child tool result when `tool_execution_end` arrives, before the parallel batch writes its results to the child transcript. The Rust child-session adapter now retains ended calls until a matching transcript `ToolResult` arrives and exposes both the retained calls and live event subscriptions. The selected-child view replays retained results after transcript rendering, queues live completions onto the UI thread, checks the selected agent ID, and unsubscribes when the view clears. `selected_live_child_view_replays_and_streams_finished_tool_results` covers an already-ended call, a live completion, and subscription cleanup (1/1); `tracks_tool_ends_until_the_transcript_records_each_result` covers finished-map retention/removal (1/1). Logs: `/tmp/pi-rust-repin2/interactive2/live-child-view-test-expanded.log` and `finished-tool-map-test.log`.

## Re-pin 258073c32: extension terminal-input failures

Frozen interactive mode catches extension terminal-input handler exceptions, reports `Extension terminal input handler failed: <message>` in chat, and returns an unconsumed input result. Rust now catches callback panics through the process-hook-aware `uncaught::catch_panics`, reports the payload message on the UI owner, and returns the default listener result. `terminal_input_handler_panics_are_reported_without_stopping_the_tui` passes 1/1 at `/tmp/pi-rust-repin2/interactive2/terminal-input-failure-test-final.log`.

## Re-pin 258073c32: compacted child context usage

Frozen child-footer token estimates do not trust assistant usage from before the latest compaction unless a non-error, non-aborted assistant reply after that compaction reports positive context usage. Rust now calls the shared `estimate_branch_context_tokens` helper, which also powers `AgentSession::get_context_usage`; it uses message estimates while only stale usage remains. `viewed_child_footer_ignores_pre_compaction_usage_until_a_new_reply` covers stale and fresh usage (1/1) at `/tmp/pi-rust-repin2/interactive2/child-context-footer-shared-helper.log`.

## Re-pin 258073c32: pending-message expansion

Frozen tool-output expansion toggles loaded resources, chat, and pending messages. Rust now applies the toggle to the pending-message container too. `tool_output_expansion_includes_pending_messages` covers both expanded and collapsed output (1/1) at `/tmp/pi-rust-repin2/interactive2/pending-expansion-test.log`.

## Re-pin 258073c32: autocomplete command shadowing

Frozen autocomplete removes prompt templates whose names an extension command takes, and filters extension commands by their resolved invocation names so aliases such as `model:1` remain available beside built-in `/model`. Rust now applies those checks in the same order. `autocomplete_hides_templates_taken_by_extension_commands_and_keeps_aliases` covers extension/template name collisions and an unaffected template; VERIFIED: the baseline passes 1/1 at `/tmp/pi-rust-repin2/interactive2/autocomplete-shadow-test.log`.

## Re-pin e731bb033: autocomplete template shadowing

Frozen completions now remove templates taken by built-in commands as well as resolved extension invocation names. Rust builds the same taken-name set. The expanded `autocomplete_hides_templates_taken_by_extension_commands_and_keeps_aliases` case covers `/reload` versus its template and keeps `/alpha`'s template when the extension commands resolve to `/alpha:1` and `/alpha:2`; it passes 1/1 after the added filter. The pre-fix test reproduced the missing alias-adjacent template.

## Re-pin e731bb033: hidden events, extension redraw, and cleanup

VERIFIED (native behavior tests): `hidden_main_event_prepass_updates_notification_and_streaming_status` checks that a hidden main-session start closes a prior completion notification and that the main working label is `Streaming...`, not `Thinking...`, after returning from the child view. `hidden_main_tool_wait_timer_updates_after_returning_from_child_view` checks the main tool-wait timer across a child-view switch. `extension_editor_mutations_render_without_manual_refresh` exercises both `set_editor_text` and `paste_to_editor` through the extension UI queue and checks captured terminal output without a forced render; it passes 1/1 at `/tmp/pi-rust-repin3/modes/interactive-editor-redraw-test.log`. `compaction_start_renders_the_source_loader_and_binds_escape` and `streaming_escape_aborts_compaction_before_turn_cancellation` cover compaction Escape. `clipboard_temp_file_is_removed_after_successful_idle_submission`, `clipboard_temp_file_waits_for_agent_settlement_after_steered_submission`, and `streaming_submit_cleans_clipboard_file_after_agent_settlement` cover immediate cleanup and retention until a streaming run settles. `rebuilding_chat_preserves_live_tool_output_and_stops_timer_after_completion` covers live pending-tool state across transcript reconstruction. Per-message delivery errors are covered by the [compaction queue delivery trace](compaction-queue-delivery.md).

## Re-pin 258073c32: live bash expansion

Frozen interactive mode applies the current tool-output expansion state when it creates a live user-bash component. Rust now applies that state before it inserts the component into chat or pending messages. `live_user_bash_respects_tool_output_expansion` proves the oldest output line stays hidden when collapsed and appears when expanded (1/1) at `/tmp/pi-rust-repin2/interactive2/live-bash-expansion-test-final.log`.

## Re-pin 258073c32: queued input during interrupt

VERIFIED: frozen interactive mode passes ordinary queued steering/follow-up messages to `session.interrupt`, which preserves their text and image blocks. Rust no longer clears those queues into text-only editor content first; it clears only the separate compaction queue and lets `AgentSession::interrupt` rebuild the input. `interrupt_keeps_queued_images_until_session_repackages_input` preserves an image-only follow-up during a blocked run (1/1) at `/tmp/pi-rust-repin2/interactive2/interrupt-queued-images-test.log`. VERIFIED: pinned hunk 88 places ordinary queued user input before the supplied compaction/editor text; `native_audit_interrupt_submits_combined_queued_input` passes 1/1 at `/tmp/pi-rust-repin2/interactive2/interrupt-queue-order-green.log`.

## Re-pin 258073c32: custom extension overlay ownership

VERIFIED: frozen `showExtensionCustom` removes the registered overlay handle, not whichever overlay is currently on top; reset closes registered custom overlays newest first and preserves unrelated overlays (`packages/coding-agent/src/modes/interactive/interactive-mode.ts:1954–1958, 2451–2479`). Rust now registers each mounted custom overlay with its component, removes the exact registration on `Done`, and drains registrations newest first on reset. The reset test proves two custom overlays are removed and disposed once while an unrelated overlay stays open; late `Done` does not dispose again. The completion test proves `Done` removes its own overlay while a newer unrelated overlay remains. `reset_extension_ui_removes_custom_overlays_and_preserves_other_overlays` and `extension_ui_done_removes_its_overlay_without_closing_a_newer_overlay` pass 1/1 each; logs: `/tmp/pi-rust-repin2/interactive2/extension-overlay-reset-green.log`, `/tmp/pi-rust-repin2/interactive2/extension-overlay-done-green.log`. The rejected-factory test also proves a later `Done` does not close an unrelated overlay: `/tmp/pi-rust-repin2/interactive2/extension-overlay-rejected-done-green.log`.

## Extension widget and shortcut parity (0da55c1d3)

- String-array widgets: frozen `setExtensionWidget` creates independent `Text` children (interactive-mode.ts:1910–1919); native now does the same. `extension_string_widgets_omit_blank_entries` asserts that empty and whitespace-only entries render no rows while an internal newline still renders a blank row.
- Custom editor shortcuts: frozen `setCustomEditorComponent` installs a live forwarding closure when the replacement has no handler (interactive-mode.ts:2360–2368). `custom_editor_uses_live_default_extension_shortcuts` mounts a real custom editor before shortcut registration, then verifies terminal input runs both the installed and the replacement handler.

## Re-pin 258073c32: extension editor-dialog stack

VERIFIED: pinned `editorDialogs` keeps only the newest editor-slot dialog visible, removes a specific dialog when it closes, restores the remaining top after a covered dialog closes, and shows the current editor when the last dialog closes (`packages/coding-agent/src/modes/interactive/interactive-mode.ts:543–544, 2226–2257, 2398–2400`). Rust now registers extension dialogs by identity, restores the next top after removal, defers custom-editor display until the stack empties, and closes/disposes the stack on extension reset. The actual `UiRequest::Input` test cancels a covered input and verifies the visible top remains; the custom-component test closes a covered dialog; the editor replacement test verifies the new editor appears after the final dialog closes. `extension_ui_input_stack_keeps_top_dialog_when_covered_input_cancels` passes in the 21/21 `extension_ui` suite; `closing_a_covered_extension_dialog_keeps_the_top_dialog_visible` and `custom_editor_replacement_waits_for_extension_dialogs_to_close` pass 1/1 each. Logs: `/tmp/pi-rust-repin2/interactive2/extension-ui-stack-tests-final.log`, `/tmp/pi-rust-repin2/interactive2/editor-dialog-stack-green.log`, and `/tmp/pi-rust-repin2/interactive2/custom-editor-dialog-green.log`.

Source discrepancy (retained Rust cleanup): at 0da55c1d3, non-overlay `custom()` opens an editor dialog with the default no-op disposer (interactive-mode.ts:1942–1945, 2214–2229, 2445–2451, 2468–2469), so reset leaves it live until `Done`; Rust disposes it on reset, as covered by `reset_extension_ui_disposes_all_editor_dialogs_without_double_disposal`.

## Re-pin 258073c32: extension handler errors

VERIFIED: pinned `handleBashCommand` relies on the extension runner's error event, displays `Extension "<path>" error: <message>` and a trimmed stack, then returns without local Bash execution (`packages/coding-agent/src/modes/interactive/interactive-mode.ts:6422–6430, 1493–1494, 2495–2507`). Rust now routes `ExtensionBindings.on_error` through the UI request queue, renders the same message and stack lines, and keeps the fail-closed return. `failed_user_bash_extension_is_reported_without_local_execution` passes 1/1: it asserts the visible message and stack, and verifies a temp marker file was not created. Log: `/tmp/pi-rust-repin2/interactive2/user-bash-extension-error-green.log`.

## Re-pin 258073c32: rebind ordering and deferred renders

VERIFIED: hunk 41 adds a source-session identity check after asynchronous extension binding. Rust's owner runtime orders rebind callbacks; `runtime_rebind_holds_gate_and_preserves_worker_owner_submission_order` compares the pinned behavior and passes 1/1 at `/tmp/pi-rust-repin2/interactive2/runtime-rebind-serialization.log`. INFERRED: serialized owner callbacks prevent an older rebind from completing after a newer session has replaced it.

VERIFIED: hunks 73–74 schedule transcript-tail and partial-tool redraws through the deferred render path. Rust's `TuiExt::request_render(false)` coalesces requests before a scheduled render. INFERRED: this preserves the visible result while Rust invalidates the whole TUI instead of only the transcript-tail region; render-granularity equivalence is not claimed.

## Re-pin 258073c32: current tree filter after selection

VERIFIED: pinned hunks 102–103 read the tree selector's current filter when a row is selected and reuse it when the summary prompt is canceled. Rust now passes the selected `FilterMode` through the tree-selector callback and reopens with that mode. `native_audit_tree_filter_survives_summary_prompt_cancel` changes the filter to User only, selects an earlier entry, cancels the summary prompt, and checks the reopened selector still shows `[user]`; it passes 1/1 at `/tmp/pi-rust-repin2/interactive2/tree-filter-regression-green.log`. The tree component tests pass 10/10, the pinned component differential passes 1/1, and the tree-selector differential passes 5/5 with one private probe ignored; logs are under `/tmp/pi-rust-repin2/interactive2/tree-filter-*.log`.

## Re-pin 258073c32: output padding on session rebind

VERIFIED: pinned hunks 40 and 111 refresh `outputPad` from the current settings before rebuilding session messages. Rust now updates `output_pad` in `apply_runtime_settings`; `native_audit_session_rebind_refreshes_output_padding` changes the setting from 1 to 0, rebinds, and checks the rebuilt message starts without indentation; it passes 1/1 at `/tmp/pi-rust-repin2/interactive2/rebind-output-pad-green.log`.

## Re-pin model restoration startup warning

Frozen `interactive-mode.ts` at `0da55c1d3`:1133–1135 displays the supplied `modelFallbackMessage` before processing initial messages. The main CLI no longer emits a duplicate startup diagnostic (`9f50456b3`/`180e365a9`), so Rust `InteractiveMode::run` now renders its existing option through `show_warning`. `main_interactive::interactive_startup_shows_unrestorable_model_reason` reproduces the previously hidden message through a real PTY. VERIFIED (2026-11-30): RED and GREEN logs are `/tmp/pi-rust-repin6/session/{red,green}-interactive-model-warning.log`; the regression passes 1/1, and interactive/agent Clippy passes.

## Pin 0da55c1d3: sequential CLI startup prompts

Frozen `main.ts:1326–1329` passes the initial prompt and images separately from the remaining CLI prompts. `interactive-mode.ts:1142–1159` awaits each prompt, reports `Error.message` or `Unknown error occurred` for each rejection, and continues. Rust uses one ordered task so the TUI still processes events during streaming. The image stays on the first prompt; steering into an already active resumed run remains enabled.

`startup_cli_prompts_open_separate_turns` runs the actual mode with a slow faux image reply and requires `agent_end` before the second `agent_start`, without a steering event. `startup_cli_prompts_display_rejections_and_continue` checks both error texts in order before the final reply. With the original source, the second prompt entered the steering queue and the non-Error message was absent. Proof logs: `/tmp/pi-rust-fix-startup-prompts-sequential-{red,green}.log`.

## Pin 0da55c1d3: idle editor input consumer

Frozen `interactive-mode.ts:1142–1198,3483–3503,4357–4368` takes idle editor input from a FIFO after all startup prompts finish and awaits each submission before taking another. Rust's `consume_user_inputs` runs startup and the FIFO on one task. The editor callback still handles commands, compaction, and already-streaming turns directly. There is no task per editor submission. The main-loop prompt still permits steering if independent work, such as mailbox delivery, starts a turn before it can submit.

| Finding | Behavioral regression | RED on reverted source |
| --- | --- | --- |
| w82.1: editor input during a handled startup input hook | `editor_submission_waits_for_all_cli_startup_prompts` | Editor text runs before the remaining CLI prompt, which enters the steering queue. |
| w82.2: second idle submission during an input hook | `idle_editor_submission_waits_for_the_previous_turn_without_steering` | The second input enters the steering queue after the first turn starts. |

Both regressions require two ordered `AgentStart` → user message → `AgentEnd` sequences with no `SteeringMessageQueued` event. Proof: `/tmp/pi-rust-fix-input-consumer-red-reverted.log` and `/tmp/pi-rust-fix-input-consumer-interactive-lib.log`.

## Re-pin 258073c32: startup prompt steering

VERIFIED: pinned hunks 32–33 and 35 pass `streamingBehavior: "steer"` for the initial message, startup message list, and control-DB message. Rust now routes all three through `prompt_startup_message`, which uses `StreamingBehavior::Steer` and preserves optional images. `native_audit_startup_prompt_steers_into_a_running_turn` blocks an active response, submits the startup message, and checks that it enters the steering queue; it passes 1/1 at `/tmp/pi-rust-repin2/interactive2/startup-steer-regression.log`.

## Re-pin 258073c32: startup continuation and compaction labels

VERIFIED: hunk 109's startup continuation flow matches Rust's `run` → `start_resumed_run_at_startup` path: it waits for `AgentStart` or for continuation to finish, while continuation errors are shown in the UI. VERIFIED: hunks 119–120 remove the source-specific progress suffix, and Rust's compaction-start label has no source argument or remote suffix. VERIFIED: hunk 121 removes the remote completion text; Rust's local/unspecified completion messages contain no remote endpoint details. INFERRED: the Rust `CompactionSourceType` currently has only `Local`, so the TypeScript remote source branch is not representable in this Rust type; the comparison proves parity for modeled inputs, not remote-source reachability.

## Re-pin 258073c32: extracted helper oracles and share error classification

VERIFIED: Local source oracles now follow the pinned helper layout: auth completion uses `LoginFlow`, share cases call `shareSessionAsGist`, header tests import `ExpandableText` from `loaded-resources.ts`, and loaded-resource fixtures provide `sessionManager` through the session. Auth completion, header expansion, and loaded-diagnostic tests pass 1/1 at `/tmp/pi-rust-repin2/interactive2/source-oracle-refresh-auth-default.log`, `/tmp/pi-rust-repin2/interactive2/source-oracle-refresh2-startup-header.log`, and `/tmp/pi-rust-repin2/interactive2/source-oracle-refresh2-loaded-diagnostics.log`.

VERIFIED: Pinned hunk 114 and `share-gist.ts` distinguish a `gh` spawn error from a nonzero `gh auth status` exit. Rust now reports “GitHub CLI (gh) is not installed” for a spawn error and keeps “GitHub CLI is not logged in” for a nonzero exit. `share_commands_match_frozen_frames_and_private_effects` covers missing `gh`, auth failure, success, upload error, and cancellation; it passes 1/1 at `/tmp/pi-rust-repin2/interactive2/share-missing-gh-parity-green.log`. The e731 private-temp-directory delta and concurrency regression are tracked in [share-gist](share-gist.md).

## Extracted interactive helper moves

VERIFIED: These re-pinned files only moved helpers out of `interactive-mode.ts`; Rust retains the mapped functions. `loaded-resources-format.ts` maps to `format_display_path`, `format_extension_display_path`, `format_context_path`, `format_scope_groups`, `format_path_with_source`, and `format_diagnostics`, now extracted into `loaded_resources_format.rs`. Compact-list formatting and loaded-section headers and bodies remain in `interactive_mode.rs`. See [loaded-resource formatting](loaded-resources-format.md) for the post-extraction frame comparisons. `loaded-resources.ts` maps to `show_loaded_resources`, `append_resource_diagnostics`, and `add_loaded_section`; `loaded_resources_show_context_rules_and_skills` and `loaded_diagnostic_sections_match_frozen_skill_prompt_extension_theme_order` pass. `login-flow.ts` maps to `handle_login_command`, `start_provider_login`, and `run_provider_login` in `interactive_mode.rs`, plus `is_api_key_login_provider` in `login_options.rs`; authentication completion and OAuth callback/prompt/manual-input tests pass. `tmux-keyboard-check.ts` maps to `check_tmux_keyboard_setup` and `check_tmux_keyboard_setup_with`; the `suite_interactive` target's `interactive_tmux_keyboard` module passes 8/8. Logs: `/tmp/pi-rust-repin2/interactive2/loaded-resource-format-targeted-green.log`, `loaded-resources-targeted-green.log`, `login-flow-targeted-green.log`, `oracle-refresh3-oauth-callback-values.log`, `oracle-refresh3-oauth-prompts.log`, `oracle-refresh3-oauth-manual.log`, and `tmux-keyboard-check-green.log`.

## Import-oracle stall diagnosis

VERIFIED: The four blocked callers were `import_error_class_controls_recovery_and_exit_like_frozen`, `import_command_dialogs_state_and_retry_match_frozen`, `in_memory_import_preserves_the_frozen_empty_directory_discrepancy`, and `fatal_runtime_errors_keep_frozen_unknown_value_display`. `interactive-startup-oracle.mts` waited for the removed `mode.extensionSelector` property, while import confirmation and missing-cwd prompts render in `mode.editorContainer`; it therefore sent no key and left `handleImportCommand` pending. The driver now detects the rendered “Import session” and “Session cwd not found” frames and sends the same Enter/Escape input as the Rust harness. All four targeted callers pass individually with Node 26.11.1; logs are `/tmp/pi-rust-repin2/interactive2/import_command_dialogs_state_and_retry_match_frozen.pinned-node.log`, `/tmp/pi-rust-repin2/interactive2/import_error_class_controls_recovery_and_exit_like_frozen.pinned-node.log`, `/tmp/pi-rust-repin2/interactive2/in_memory_import_preserves_the_frozen_empty_directory_discrepancy.pinned-node.log`, and `/tmp/pi-rust-repin2/interactive2/fatal_runtime_errors_keep_frozen_unknown_value_display.pinned-node.log`.

## Earlier verification history after master `23a446001`

VERIFIED: `cargo check -p pi-coding-agent-interactive --all-targets` passes at `/tmp/pi-rust-repin2/interactive2/interactive-check-after-share-fix.log`; focused interactive Clippy with `--no-deps` and `-D warnings` passes at `/tmp/pi-rust-repin2/interactive2/interactive-clippy-nodeps-after-share-fix.log`. The dependency-inclusive Clippy attempt fails in `crates/pi-ai/src/api/openai_codex_responses.rs:1221` with `clippy::result_large_err`; this is outside the interactive-mode change.

VERIFIED: The 15 test names marked `FAILED` in the partial broad-run output now pass in individual targeted reruns. Logs are under `/tmp/pi-rust-repin2/interactive2/full-suite-followup-*`, `/tmp/pi-rust-repin2/interactive2/source-oracle-refresh*`, and `/tmp/pi-rust-repin2/interactive2/oracle-refresh3-*`, plus the queue-order and share logs above. This does not prove the broad suite. UNVERIFIED: The single broad interactive-library attempt was stopped after about 26 minutes. Four import-oracle requests remained blocked in `TsOracle::request` while their Node processes waited in `epoll_wait`; the process tree was terminated and its descendants exited. `/tmp/pi-rust-repin2/interactive2/interactive-lib-final.log` has no final test summary. This historical attempt has no final summary; current verification follows below.

## Current verification after master `ea2568ed7`

VERIFIED: With `PI_TEST_NODE_DIR=/home/osso/.local/opt/node-v26.11.1-linux-x64`, `cargo test -p pi-coding-agent-interactive --lib -- --nocapture` passes **207 passed, 0 failed, 7 ignored** in174.85s. Log: `/tmp/pi-rust-repin2/interactive2/interactive-lib-node26-final2.log`.

VERIFIED: The first full run after the import-oracle fix had one timeout in `oauth_prompt_device_and_progress_boundaries_match_frozen` (206 passed,1 failed); its wait for the device-code callback expired. The isolated test passes 1/1, and it now runs in a child process like the sibling OAuth callback test. INFERRED: concurrent refresh of the process-global OAuth registry removed the fixture provider during the parallel run; the final full run after isolation passes.

VERIFIED: `cargo check -p pi-coding-agent --all-targets` passes at `/tmp/pi-rust-repin2/interactive2/interactive-check-after-test-target-cleanup.log`. `cargo clippy -p pi-coding-agent-interactive --all-targets --no-deps -- -D warnings`, `cargo clippy -p pi-coding-agent-tool-support --all-targets --no-deps -- -D warnings`, and `cargo clippy -p pi-coding-agent --all-targets --no-deps -- -D warnings` pass; logs are `/tmp/pi-rust-repin2/interactive2/interactive-clippy-final.log`, `theme-tool-support-clippy-green.log`, and `theme-coding-agent-clippy-green.log`. The tmux module passes 8/8 under `suite_interactive`; theme hex, invalid-index, watcher, and language-map proofs pass. Source inventory, Rust formatting, Biome checks for the changed oracles, and `git diff --check` pass.

## Re-pin 258073c32: 121-hunk audit closure

VERIFIED: The complete `02-interactive-mode.diff` contains 121 hunks. The additional Rust gaps found in this audit were startup steering (32–33, 35), output padding after rebind (40, 111), tree-filter retention after summary cancellation (102–103), and share spawn-error classification (114); each has a targeted regression above. VERIFIED: hunk 88's queued-input order regression passes 1/1 at `/tmp/pi-rust-repin2/interactive2/interrupt-queue-order-green.log`. Hunk 116's extension-handler error is covered in [extension handler errors](#re-pin-258073c32-extension-handler-errors). VERIFIED: hunk 109's startup continuation and hunks 119–121's compaction-label changes match the Rust code for modeled inputs. INFERRED: hunk 41's serialized runtime rebind provides the same stale-session protection as the source identity check, and hunks 73–74 preserve eventual visible frames through coalesced redraws despite broader invalidation. VERIFIED: final interactive-library suite passes 207/0/7 at `/tmp/pi-rust-repin2/interactive2/interactive-lib-node26-final2.log`; the targeted tests and current Clippy/check gates also pass.

## Whole-module closure (2026-10-25)

**Done at Rust `4bb715393` against frozen `4f9e6f8a4`, all7938 source lines.** The lighter-proof policy supersedes historical pending/partial notes below; no new frozen corpus was added after that directive. All seven exports are accounted for: `InteractiveMode`, `InteractiveModeOptions`, `formatResumeCommand`, `isApiKeyLoginProvider`, `bindInteractiveModeSessionMutationTargetResolver`, `formatCompactionStartLabel`, and `formatCompactionFailureMessage`.

Whole-module audit scope:

- Source :1–2274: declarations/defaults/constructor, autocomplete and directory completion, init/main-loop/startup/notices/resource display, runtime binding and tool/shortcut lookup. Retained startup/header/resource, keybindings, runtime718, source-config and conflict/command tests cover these paths; the earlier source/native persistence and runtime boundary proofs remain unchanged.
- Source :2275–3745: status/working/thinking/tool/child timers, layout/prompt activity, extension widgets/header/footer/editor/listeners, trust/cwd prompts, child selection/log/watch/retry/footer and cancellation. Existing extension/custom-editor/focus/child transcript/viewed-target tests remain valid; native cancellation and borrow-lifetime regressions close the found input gaps.
- Source :3746–5740: key handlers, prepared input and selected-child routing, events/retry/compaction, message/custom-entry replay, fatal/signal/shutdown/restart/suspend, thinking/follow-up/queues/external editor. Thirteen native regressions close the audited differences, alongside the existing event/render/process/cancellation/history tests. No new carrier or API was introduced just to model a gap.
- Source :5741–7938: selector callbacks, model/trust/sandbox/approval/fork/tree/resume/login/logout, reload/transfer/name/inventory/help/clear/easter eggs/bash/compact/stop and exported formatting helpers. Retained common-pin selector/auth/transfer/frame tests plus native bash/manual-compaction/settings regressions cover the audited behavior. Output padding's ineffective frozen mode setting is explicitly classified below, not silently improved.

Current proof: `cargo test -j3 -p pi-coding-agent-interactive --lib -- --nocapture` = **173 passed,0 failed**,99.01s (`whole-mode-current-tests.log`); seven ignored entries are process helpers exercised by their normal parents, not skipped scenarios. The expected caught history-error panic is part of its passing behavioral test. Scoped interactive lib/tests clippy succeeds with92 existing diagnostics and **zero primary spans on changed lines**, across the complete lighter-audit delta (`whole-mode-current-clippy-summary.json`). Required pre-commit workspace/all-targets passes with no errors/warnings (`native-audit-lock-workspace.log`); formatting/inventory pass. Existing strict TS/Biome proof remains valid because no oracle changed during this audit. Manual changed-line readability audit checked explicit effect ordering, short helper responsibilities, callback borrow release and lossless boundaries; no warning suppressions or dependencies were added. Documentation-only closure edits do not invalidate this Rust proof. Parent owns train integration and independent final verification.

Standing module gap: approved adversarial/exotic JSON, OS/runtime faults, numeric extremes and Node/V8/libuv scheduling/identity oddities are not reproduced; POSIX behavior and existing lossless carriers stay exact. Windows, highlighter and native-extension approvals remain as recorded in AGENTS.md and their owning module traces; historical Mermaid integration is tracked in [its module trace](interactive-mermaid.md).

## Whole-module audit under lighter proof (2026-10-25)

User policy `e380ab815`: no further frozen differential/frame corpus expansion. Audit the complete7938-line module, retain existing behavioral coverage, and give each found discrepancy one native regression. Persistence/IPC/wire changes retain their separate frozen proof.

Input/queue audit found incorrect Escape routing, missing bash-border refresh, restore-instead-of-interrupt behavior, and dropped compaction input on prompt rejection. Native regressions are `native_audit_escape_preserves_plain_input_and_cancels_edits`, `native_audit_bash_input_refreshes_editor_border`, `native_audit_interrupt_submits_combined_queued_input`, and `native_audit_compaction_flush_restores_rejected_prompt_queue`. Corrected RED uses installed callbacks and a real authentication rejection, not an extension-command exception (AgentSession intentionally catches those). All four pass in `native-audit-input-final.log`; the two other original failures are retained in `native-audit-input-red.log`, corrected baseline failures in `native-audit-input-corrected-red.log`. Frozen execution-error boundaries, queue restore text/order and callbacks are retained without a new public API or carrier. The remaining event/loader, child/extension and transition completeness pass is closed by the whole-module audit above.

Final scoped clippy identified a temporary session-manager borrow surviving the awaited `user_bash` dispatch. The existing native interception regression now reads the session from a blocking worker; it reproduces a real deadlock under a bounded test deadline (`native-audit-bash-lock-red.log`). Capturing cwd before dispatch releases that guard and preserves callback re-entry. The deadline only bounds the regression; production timeouts are unchanged.

The prepared-message pass ports the initial main-loop provisional bubble, replacement callback and sending/started style, hides duplicate-turn guard messages, submits trimmed main input, restores summary-edit-before-child-steering priority, and defaults empty live tool failures to `Error`. Native regressions: `native_audit_prepared_user_transit_and_duplicate_guard_visibility`, `native_audit_main_input_uses_trimmed_submission`, `native_audit_summary_edit_precedes_selected_child_steering`, and `native_audit_live_empty_assistant_error_completes_pending_tool_with_error`. All use existing message/component/marker carriers and native session state. This does not change a persistence or event-wire schema.

The settings/submit pass finds two further realistic differences: ordinary input during a real held compaction failed to clear its editor/update steering previews, and native mode honored Output padding where frozen mode only stores it. The latter is classified as a frozen source quirk: constructors omit the parameter and therefore use default1; matching it is not an approved source-bug fix. `native_audit_submit_during_compaction_updates_editor_and_pending_preview` and `native_audit_mode_keeps_frozen_default_output_padding` reproduce both. All nine native audits pass (`native-audit-settings-{red,green}.log`), with no added frozen corpus.

The next audit pass fixes dropped bash output/interception and pending placement, duplicate/manual compaction display ownership, and the missing global interrupt listener. `native_audit_bash_renders_output_and_honors_interception`, `native_audit_manual_compaction_has_single_event_display_authority`, and `native_audit_global_interrupt_cancels_review_without_editor_callback` reproduce the visible failures natively; all seven audit tests pass (`native-audit-routing-{red,final}.log`). Bash chunks use a new private variant of the existing UI-owner request carrier and drain before the active output target is released; no protocol/schema changes. The existing component carrier retains deferred bash views until normal input. Dialog focus compares the actual stored editor handle, not adapter downcasts. Compaction events stop/resume the working loader and schedule deferred queue flush without blocking the UI owner.

## Interleaved event display checkpoint (2026-10-25)

[Contract](../../specs/interactive-event-display.md). The actual frozen/native initialized modes consume twelve matching event steps: assistant start, invisible tool-call start, visible text with an interleaved tool snapshot, completed tool-use message; empty retry failure; compaction start/manual cancellation; compaction start/empty error; and three provider retry/fallback records. Complete chat/tail/status frames at widths25/120 and cumulative terminal-progress calls are compared, with real component renderers and private sessions. This is handler-boundary proof, not an agent-loop or whole-mode differential.

`event-frames-red-expanded.log` reproduces premature tool rows and wrong final order, missing empty-retry default text, a spurious empty-compaction error, and lost provider retry counters/delay/fallback text. Native message updates no longer mutate tool rows; retry/compaction guards use frozen string truthiness; the private provider-message formatter retains the exact source text and shared JS number conversion. `interleaved_text_tool_and_retry_compaction_frames_match_frozen` passes all24 width-specific frames in `event-frames-final.log`; required pre-commit workspace/all-targets checking and formatting also pass. Full event routing, message replay, editor/input and remaining transition audits stay open.

### Recorded tool replay follow-up

Three additional private-session rebuild cases append real assistant/tool-result records, then invoke actual `rebuildChatFromMessages`/native rebuild and context-entry conversion. Complete frames at widths25/120 reproduce current-clock completion labels instead of recorded timestamps in successful, failed and aborted rows; an empty failed assistant also loses the frozen `Error` default. Native replay now supplies the source timestamps and string-truthiness guard. `replay-frames-{red,green}.log` covers the three replay states plus all twelve unchanged event steps (30 width-specific frames total). No component API or renderer algorithm changes.

## Thinking, dequeue and spaced Ctrl+C (2026-10-25)

[Contract](../../specs/interactive-input-actions.md). Actual saved/live assistant thinking toggles now rebuild/update the source surfaces and report source status. The queue restorer combines and clears both queue authorities in frozen category order, puts queued input before editor input with blank-line separation, filters whitespace-only sections, and uses exact empty/singular/plural dequeue text. Actual Ctrl+C presses750ms apart reproduce the old1000ms shutdown threshold; the source interval is500ms, with the timestamp recorded after clearing.

`editor-frames-red.log` records saved-thinking and four dequeue failures; `editor-ctrl-c-red.log` isolates the spaced-press failure after the other fixes. The expanded actual-mode corpus has31 captured states/62 width-specific snapshots: the previous event/replay cases, saved/live reasoning toggles, empty/single/mixed-compaction/whitespace queue restoration, and two presses with intervening input and a real750ms delay. It additionally compares pending previews, exact editor UTF-16 and the setting. No provider, clipboard, new carrier or new dependency is used. Follow-up submission, Escape/cancellation and remaining input/transition routing are not closed by this bounded set.

## Idle follow-up and expanded paste (2026-10-25)

Two further actual-mode cases use the real installed submit callbacks and an observed main-loop input receiver: plain text and a real bracketed12-line paste. `follow-up-red.log` shows Native queuing session follow-ups instead of submitting idle editor input; the paste also remained a marker rather than expanded text. The source handler now reads expanded text and routes idle input through the existing default submit callback, which frozen :3045 also installs on custom editors. The async action is scheduled like ordinary submit so the UI owner remains available. `follow-up-green.log` preserves all previous cases and compares the actual input receiver values and public follow-up queue as well as the frames (33 states/66 widths). The source compaction/streaming branches and their private queue/prompt helpers are ported in the same handler; their end-to-end follow-up proof is still pending. No new editor trait, carrier or dependency is added.

## Parallel fixture stream ownership (2026-10-25)

The two baseline stalls (`hidden_coordination_queue_keeps_user_input_and_delivery_intact`, `reload_while_streaming_matches_frozen_warning`) pass alone. Their fixture dispatched through the process-global `faux` API, which another fixture registration or registry refresh replaces. The blocked test then waits for a factory that was never called. `fixture_streams_keep_their_responses_across_other_registry_refreshes` reproduces this deterministically: first session receives the second session's answer. The fixture now captures its own provider in the existing Agent stream injection seam, as the session tests already do; production registry behavior is unchanged. The regression uses real complete `end_turn` responses (frozen agent-loop.ts continues otherwise), not a timeout, global lock or weakened assertion. RED/GREEN logs: `/tmp/repin-interactive-2-proof/fixture-completed-{red,green}.log`. Full parallel targeted regression evidence is pending the startup-assertion corrections below.

## Authentication snapshot Number domain (2026-10-25)

Both baseline completion failures reproduce alone: native provider counts serialize as serde `Number(1.0/2.0)`, the frozen oracle JSON parses as serde `Number(1/2)`, and serde equality distinguishes those despite identical JavaScript Number values. The snapshot now compares the same complete model/count/UTF-16 chat/error object through existing `JsValue` on both sides. No fields, ANSI, padding, values or failure assertions are removed. Production behavior is unchanged. All nine ordinary-default/scoped-count scenarios pass; `/tmp/repin-interactive-2-proof/authentication_completion_-red.log` and `authentication-green.log` record RED/GREEN.

## Live tool/startup expansion (2026-10-25)

Frozen :5411–5425 sets the flag, expands the active header and expandable resource/chat children, then requests render. Native previously only set output padding and requested render, leaving the compact header unchanged after Ctrl+O. The setter now implements the source sequence through existing native component types; fallible header callbacks retain `CallbackError`. No new component carrier/API or settings write is added. The existing header oracle now drives the actual pinned setter and renders complete header/resource/chat frames for four startup states and built-in/expandable custom/plain custom/restored headers, each before expansion and after expand/collapse (48 frames total). The plain child and original output pad remain unchanged. The background-keybinding regression first observes collapsed help, presses Ctrl+O, and retains its exact hint, detach-state and status assertions. RED: `header-expansion-red.log`, `background_tool_keybinding_-red.log`; GREEN: `expansion-green.log`, under `/tmp/repin-interactive-2-proof/`.

## Actual startup/resource discovery (2026-10-25)

`startup_resources_provider_count_scope_and_restored_frames_match_frozen` constructs the real frozen SDK/session/runtime/mode, substitutes only a capture terminal, and invokes actual `init`/rebind/extension binding/resource discovery. Native uses the real runtime/mode and DefaultResourceLoader with the same inline `resources_discover` extension and private on-disk skill. Seven fresh/quiet/quiet-scoped/verbose-scoped/scoped/restored/scoped-restored scenarios compare full header/resource/chat UTF-16/ANSI frames, terminal titles, actual stdout model-scope lines, provider count and discovered skill names. The native process child is an explicitly invoked ignored helper; no scenario is skipped or run against live state. RED shows skill loaded but absent from listing and provider count zero; after rebind/bind-tail repair the scoped case exposes the missing console line. GREEN covers all seven. Logs: `/tmp/repin-interactive-2-proof/startup-{red,resource-green-scope-red,green}.log`.

Native init now uses `rebind_current_session(false)` and restores messages only afterward. Extension binding registers the loaded themes, installs autocomplete/shortcuts, lists resources and emits notices in frozen :2133–2139 order. The startup scope console line follows frozen :999–1012, including effective cycle binding and quiet/verbose gates. A subsequent actual-init regression changes the theme through the frozen theme authority and writes a private Git HEAD after the initial render. Frozen repaints both changes; native originally repaints neither. Init now installs the literal theme invalidate/border/render callback and retains the footer branch subscription (owner-thread render request through the existing UI queue). Full original post-theme editor frames and the observed terminal repaint containing the new branch match the pinned mode. RED/GREEN: `startup-watchers-{red,green}.log`. Whole-mode acceptance remains open; this is the realistic startup slice, not a replacement proof matrix for approved gaps.

## Path arguments and import command (2026-10-25)

Frozen :7237–7264 path arguments now preserve command-space validation, trimStart, first matching quote, unquoted whitespace termination, quoted empty values and exact UTF-16 slices. The old native strip-prefix/full-trim accepted `/import\tfile` and included quotes/trailing arguments. `import_export_path_arguments_match_the_frozen_utf16_parser` compares 26 actual-method cases; RED `import-path-red.log`, GREEN in `import-command-green-attempt.log`.

Frozen :7266–7313 now has its native confirmation/cancel, loading/status clear, runtime cancellation, exact success text, typed missing-cwd prompt/retry, typed missing-file recovery and fatal-error branches. `handle_import_command` returns the original retry rejection through existing Result plumbing; no new catch/fallback is added. Real source/native mode processes compare complete dialog/chat/status frames for cancellation, before-switch cancellation, cwd rejection, retry failure, ordinary success, missing file and fatal factory failure (seven scenarios). Successful import also compares restored messages and file-copy state. The fixture now loads Agent initial messages from its supplied manager like the real SDK; previously its manual factory always created an empty Agent, which the new success snapshot exposed. RED `import-command-red.log`, GREEN `import-command-green.log`; all artifacts under `/tmp/repin-interactive-2-proof/`.

Follow-up proof closes successful fallback retry, retry cancellation and quoted-empty usage; successful imports compare complete copied JSONL bytes and restored messages, and the original input stays unchanged. `import_command_dialogs_state_and_retry_match_frozen` covers eight workflow cases; the separate error-class test retains its original two cases. A real Loader is installed in the factory-failure case to exercise stop/clear, not only an empty loading field.

DISCREPANCY, preserved literally: frozen Runtime :637–640 uses the in-memory manager's empty session directory in `mkdirSync('', {recursive:true})`, throwing ENOENT before callbacks. Rust recursive mkdir silently accepts an empty path, so native previously reached a different later failure. The runtime filesystem helper now uses the actual nonrecursive empty-path mkdir syscall for this input and the existing Node error projection. `in_memory_import_preserves_the_frozen_empty_directory_discrepancy` compares the full actual UI fatal frame and exit1. RED `import-retry-and-memory-red.log`; GREEN `import-memory-green.log`.

Shared fatal-runtime display now uses the existing Error.message/JS String authority instead of dropping ordinary non-Error rejections. Actual source/native process frames and exit1 match for a raw UTF-16 string and a plain JSON object (`fatal_runtime_errors_keep_frozen_unknown_value_display`, RED/GREEN `import-raw-fatal-{red,green}.log`). Across these four groups, 13 real process scenarios plus 26 argument vectors cover the [bounded command contract](../../specs/interactive-import.md). Other interactive commands/events remain a separate whole-mode audit.

## Q15 runtime-oddity removal (2026-10-23)

| Frozen branch | Native | Status/proof |
|---|---|---|
| :391–403 display-map inherited truthiness; :6879–6898 inherited default lookup/interpolation | Explicit own-key display/default tables | **gap**, approved runtime-oddity exclusion; own_key_tables regression; ordinary options/default/count assertions retained |
| :5980–6015,6902–6909 first synchronous async poll/resolved-Promise continuation placement | Spawn warning task; no forced first poll or yield | **gap**, approved microtask-interleaving exclusion; nine direct branches and exact settled completion frames retained |

Historical inherited-value and same-turn scheduling proofs below predate this removal and are not current parity evidence. Edit-preview owner-drain remains unchanged: it prevents render-state mutation during synchronous render, rather than emulating microtask timing (main decision 2026-10-23).

## Q15 ordinary defaults and subscription warning

`146ebc26`: four actual-source own-default cases GREEN (no configured default, no available provider models, missing default ID, successful selection). `5eaf1d3f`: nine direct warning cases GREEN, including disabled/once/non-Anthropic guards, stored OAuth versus runtime override, subscription/ordinary API keys and swallowed persisted-key TypeError. `c38fea88` removes the non-frozen settings suffix. New completion phase comparison reproduces API-key warning appearing before completion natively; source defers it, while stored OAuth is synchronous. At `1a696070`, nine direct warning cases plus two completion-phase cases pass with full original frames; API-key warnings are deferred while OAuth renders immediately. The10-case file-key differential also passes after parent NativeNodeError boxing. A fifth default-selection case now drives real TS/Rust AgentSessions against a blocked metadata database parent, testing setter failure after Agent model mutation; all5 cases pass at `4f68b872`, including complete native error properties and full original frames. Both-package all-target check has zero warnings. Final whole-lane gates remain open.

## Q15 login options/command checkpoint (2026-10-23)

Q15 notification-frame correction: earlier GREEN logs below proved caller values and mounted dialog/selector frames, not actual notification rendering. Both login oracles now inherit real frozen notification helpers and render complete chat frames as UTF-16, retaining ANSI, padding, blank lines and prefixes. After merging lane228's literal prefix/Spacer port, revision8805abbd passes9 bounded tests (the ignored child probe is run by its wrapper), q15-login-real-notification-frames.log. One serialized multi-filter invocation covers command, callbacks, inherited completion and counts without fixture races or repeated tests. No helper arguments, stripping, trimming or Text-role reconstruction substitute for rendered output. Later completion/warning and catalog proofs are tracked separately; this checkpoint is not their proof.

[Contract](../../specs/login-options.md). Native login_options.rs extracts frozen6706–6751; no source login-options.ts exists. Exact OAuth-ID command replaces old name/case-insensitive/API-key/fuzzy routing. Old-only completion grouping/search/description and its sole interactive autocomplete consumer are deleted; no pi-tui consumers exist. Method/provider selectors now expose only the fixed frozen choices and return-to-method cancel transition.

`ui_tests::login_command_requires_exact_oauth_id_and_preserves_unknown_text` invokes the actual frozen method with the same OAuth provider dependency and compares native capture UI; q15-login-command-exact-id-red.log reproduces no native status versus frozen unknown-ID status. Native UTF-16 unknown IDs remain unchanged. `login_options_match_frozen_assembly_filtering_order_and_stored_credentials` exercises all/each auth-type filtering, OAuth/API-key duplication and truthy/false stored credentials against the actual source methods. GREEN/checkpoint gates are recorded separately in the lane proof ledger; no whole-mode or auth-callback acceptance is implied. Persisted unknown/missing credential.type remains an explicit error under the [approved gap](../../../AGENTS.md),2026-10-23. `logout_unknown_persisted_types_fail_explicitly_under_approved_gap` records source raw-value/undefined propagation and exact native errors for missing/string/number/null types; this gap row is classified, not a claim of parity.

## Q15 OAuth callback checkpoint (2026-10-23)

| Frozen capability | Native change | Proof |
|---|---|---|
| showOAuthLoginSelect cancel/empty ID/ordinary ID | optional queued response, no empty-string truthiness filter | Three actual-source/full original ANSI frame cases GREEN |
| showLoginDialog onAuth callback-server prompt | mount exact redirect input during onAuth, not during a read | Callback-server false/true original ANSI/OSC frames GREEN |
| one manualCodePromise per login | shared first settlement; exact raw UTF-16, repeated reads, empty stays pending, cancel rejects | Four actual-source process-isolated cases GREEN; owned xdg-open fake, no live browser/provider |
| progress/device/prompt callbacks | existing native paths, no production change | Three actual-source queued-UI scenarios GREEN10672618: full raw ANSI/OSC/UTF-16 frames, absent/empty/raw placeholders, raw/empty input and cancel; q15-oauth-prompt-device-progress.log |
| authentication defaults/provider count | Explicit default lookup; existing live/scoped candidate count | Ordinary default/count cases retained; inherited-default cases retired as approved gap |

RED `q15-oauth-select-callback-red.log` records cancel→Login-cancelled versus frozen undefined. RED `q15-oauth-manual-callback-red-3.log` records the missing early input. GREEN `q15-oauth-checkpoint-tests.log` covers both repaired boundaries. Oracle uses the actual frozen TUI focus authority (requestRender only disabled); no frame sequences are stripped or replaced. Native queued dispatch preserves source dialog restoration and fixture rejection. Logs and exact revision scopes are in the Q15 proof ledger. Completion/warning and catalog consumers have separate later proofs; whole-mode/final clippy/readability acceptance remains open.

## Reload streaming guard checkpoint (2026-10-23)

Frozen :7127–7130 refuses reload while streaming. Native used to reload the
session and emit “Reloaded”. `reload_while_streaming_matches_frozen_warning`
blocks a real faux provider response, invokes `/reload`, then releases and
completes that response; its warning matches the actual frozen handler exactly.
RED/GREEN: `reload-busy-{red,green}.log` in the Q13 proof directory. The rest of
reload (compaction guard, runtime lifecycle wrapper, loading box, full settings/
resources/shortcuts/theme refresh and chat restoration) remains rank-4 work.

## Viewed-session target / cycling checkpoint (2026-10-23)

Frozen :422–450 and :651–659 now have a per-mode resolver and explicit
`ResolvedMutationTarget::{Core, Interactive}` shape classification. Missing and
core-only children report the frozen errors with raw UTF-16 IDs; there are no
optional capability defaults. Main view uses the current live AgentSession.
`ViewedSessionMutationTarget::cycle_model` is required and the existing
AgentSession wrapper forwards to the session's cycle authority. Native errors
and raw HandlerError messages survive the CallbackError conversion.

`ui_tests::viewed_child_cycle_routes_live_targets_and_preserves_frozen_errors`
compares the actual frozen resolver/cycle methods against the capture-terminal
mode: missing/core-only child, interactive child with zero/one/two scoped models,
and main view. RED `viewed-target-red.log`: missing child emitted “Only one model
available”; GREEN `viewed-target-green.log`: six cases pass, main remains unchanged
when the child cycles. Logs live in `/tmp/pi-rust-repin-lossless-interactive/`.

Followup: `get_model_candidates`, `/model` and selector construction/callbacks
resolve the viewed target; the callback resolves again rather than retaining the
mounted target. Target errors propagate before the registry-only catch through
CallbackError. Three frozen/native model-command cases (exact, filtered Enter,
selector arrow+Enter) mutate child while main remains unchanged; RED
`viewed-model-red.log`, GREEN `viewed-model-green.log`.

Main mirrors frozen main.ts:1358–1373: construct once, post-bind once, then branch
benchmark init versus normal run inside LocalSet. No constructor option or
second target registry was added. `update_available_provider_count` propagates
the same carrier; login `complete_provider_authentication` → `run_provider_login`
preserves it to frozen catches :6976–6980/:7113–7117; logout catches its update at
:6838–6849. Existing StorageError::into_callback retains its original rejection.
Scoped-model callback raises at its native callback boundary only.

Footer followup: shared `build_selected_agent_footer_override` now uses persisted
model > published agent model > transcript model, with the same thinking-level
precedence and context-window estimate. Read failures are no longer suppressed
by `.ok()`: builder/render/open/slot/reload propagate CallbackError to the real
bridge/key/event boundaries. Model selection and cycling refresh both footer
consumers inside their frozen mutation catches.

`viewed_child_footer_prefers_persisted_then_published_then_transcript_model`
compares the actual frozen builder to real native manager/control-DB state for
all three precedence branches. RED `viewed-footer-red.log`: published model was
ignored. GREEN `viewed-footer-green.log`: three viewed-child tests pass, including
persisted child model mutation updating the footer without changing main.
Rank-3 proof followup (`viewed-proof-green.log`): six candidate cases establish
main/missing/core/interactive resolution, scoped-child candidate use, and actual
TypeError + `code` + raw surrogate rejection preservation before the registry
catch. The selector rebind differential mounts on child A, changes the resolver
to child B, then sends arrow/Enter: only B changes and main/A remain unchanged.
Five targeted viewed-child tests pass (19 source/native scenarios total).
The retained 11-case main-model regression also passes
`viewed-main-model-regression-phase.log`. Its old fixed 1ms delay raced deferred
publication (initial mounted rows versus source's loaded rows); the fixture now
waits boundedly for observable loaded/no-match rows before keys/frame comparison.
No production timing or selector behavior was changed for this fixture issue.
This closes this bounded ranked finding, not whole-mode parity. Main owns final
clippy/readability/independent gates; whole-mode row remains TODO.

## Diagnostic helper correction (2026-10-23)

[Contract](../../specs/interactive-diagnostics.md). Frozen showError/showWarning :5511–5521 prepend `Error: `/`Warning: ` and a Spacer; native now does so literally. `diagnostic_helpers_match_frozen_prefix_spacing_and_exact_utf16_frames` compares actual frozen helpers/Container/Text against native full frames: widths0/1/5/25/120, unmatched high/low units, astral content, multiline warning and already-prefixed error (15 cumulative frames). RED `diagnostic-helpers-red.log`: prefix/spacing missing; GREEN `diagnostic-helpers-green.log` exact ANSI/UTF-16 parity.

Several older handler oracles captured helper arguments but compared them to native rendered frames; those earlier proofs did not establish framing parity. All six non-login affected oracles now invoke real frozen showError/showWarning/showStatus and render their real Containers/Text (reload body/busy, shortcuts, viewed target, model command and command sequence). Native viewed-target error classification and the explicit unknown-command frame assertion now use the frozen prefix; no assertions are removed. Crate caller audit found102 direct helper definitions/calls (`diagnostic-native-callers.log`); sender-side ui.notify capture contracts remain arguments, not host-frame evidence. Fifteen focused native caller tests pass (12 oracle consumers plus two Anthropic-warning cases and selected-agent history failure), logs `diagnostic-callers-<test>.log`; seven trust cases are superseded by held-lock proof below. Lane226 owns the separate login fixture/oracle reconciliation.

## Signal action lifetime (2026-10-23)

Frozen :5241–5256 starts independent async actions with void restartProcess/shutdown; removing the listener does not cancel a started promise. Native signal-listener tasks now spawn owner-local action tasks instead of awaiting within the listener that stop() aborts. This fixes the executor regression: beforeProcessRestart stopped UI, aborting the SIGHUP listener while it awaited the runtime response, dropping the restart failure and leaving an idle stopped process.

Actual pre-merge baseline is ffb6782c^1 (34be64c0), not 465b2e54 (a descendant of ffb6782c). Existing interactive_crash SIGHUP failure test passed at34be64c0 and timed out atffb6782c; `crash-actual-pre-executor.log` and `crash-runtime-ffb6782c.log`. The four worker stack overflows occur on both revisions; subsequent default-stack correction is recorded below.

GREEN `sighup-action-green-2.log`: native PTY exits1, restores bracketed paste before Error report, matching actual frozen registerSignalHandlers→runtime restart→beforeRestart→stop→restarter rejection in `oracle/interactive-sighup-failure-oracle.mts`. Frozen stop :7844–7850 removes its :5279–5281 uncaught listener before rejection, so the source emits a default Error report, **not** the pi crash banner. The old positive-banner assertion was replaced by this actual source-process comparison; exit/order assertions are retained. `main_interactive`9/9 passed before this change; post-fix focused regressions remain separately ledgered.

VERIFIED (w110, 2026-12-01): frozen `interactive-mode.ts:4527–4550` keeps its SIGHUP listener registered during in-memory restart. Native now keeps receiving SIGHUP and starts each restart in its own action task, so removing a listener still does not cancel an action. `sighup_reloads_an_in_memory_session_twice` waits for the first notice and a `/session` response, then requires a new notice from the same PID after the second signal. Logs: `/tmp/pi-rust-w110-session-lifecycle/{red,green}.log`.

## Default-stack worker startup (2026-10-23)

Existing interactive_crash worker_panic_child process tests overflowed before terminal initialization on34be64c0 and later code. A temporary injected16MiB child stack made the unchanged worker scenario pass; the final fix does not raise stack limits. Temporary diagnostics measured main's inline future at76,192 bytes and ELF poll prologues reserving153,496 bytes in main,469,304 in run_main_inner and153,624 in the worker wrapper (artifacts worker-main-future-size.log/worker-poll-prologues.log). The runner now boxes run_main_inner at its creation boundary so outer async/runtime wrappers retain only the handle rather than repeatedly carrying its state inline. Temporary size diagnostics and stack override were removed.

GREEN `crash-default-stack-green.log`: interactive_crash12/12 executable parent tests pass, including all four worker cases, SIGHUP failure and resource_display_home; three ignored entries are child helpers invoked by those parents. Source main changes only this allocation boundary, not lifecycle behavior or error handling.

## Header registration checkpoint (2026-10-23)

[Contract](../../specs/interactive-header.md). Frozen :285–287 checks non-null object, presence of setExpanded, and typeof setExpanded === function. Native header-only registration preserves `{component, set_expanded: Option<callback>}`; no trait capability/default method is added. Factory and expansion failures retain CallbackError. UI-owner set_header executes synchronously; workers use the existing UiRequest plus a response. Startup :1034–1088 now renders the exact compact/expanded keyHint text rather than old hardcoded, always-expanded text. Header registration/restoration :2724–2762 preserves built-in identity and surrounding spacers, disposes outgoing custom components and applies the actual optional callback. Reload :7178–7181 invokes the same callback for the active header.

`header_startup_and_registration_frames_match_frozen_expandability` uses the actual frozen startup AST block and ExpandableText/isExpandable declarations plus real frozen setExtensionHeader, keybindings and Text. Native real header/container/factory output matches full UTF-16/ANSI frames for compact, expanded with custom keys, quiet and verbose states, each with expandable/plain replacement and built-in restore (16 frames). RED `header-registration-red.log`: old startup content and missing expansion; GREEN `header-registration-green-2.log`. Initial custom fixture returned raw unpadded lines unlike its source Text; native fixture now uses the same real Text behavior, with unchanged exact assertions. `header_owner_and_worker_preserve_frozen_factory_and_expansion_errors` adds four actual source/native cases (owner/worker × factory/setExpanded throw): raw message units, TypeError branding/code, original error identity, unchanged frame and owning callback thread all match (`header-owner-worker-errors.log`). `reload_expands_session_start_header_and_catches_its_raw_failure_like_frozen` adds three real session_start cases (expandable altered after registration/plain/second-call raw failure), matching source callback effects and raw diagnostic arguments (`reload-active-header-proof.log`). Both followups are **characterization, no RED by design**, approved by main after the recorded16-frame RED. Display framing is now refreshed against real frozen helpers, not captured arguments: [diagnostic correction](#diagnostic-helper-correction-2026-10-23). The active-header raw-failure case retains the exact prefixed Error message and original editor restoration. The 24 PTY startup waits/assertions in main_interactive, interactive_crash and resource_display_home now use the source-proven compact onboarding phrase `to show full startup help and loaded resources.` instead of the removed hardcoded `Ctrl+C twice to exit`; exact source-frame assertions remain unchanged.

## Reload body checkpoint (2026-10-23)

Frozen :7136–7219 now mounts the actual reload box, yields before work, calls runtime.reload under its single permit, restores chat before session_start (once), reloads HTTP/keybindings/themes, applies editor/cursor/shrink settings and autocomplete, displays resources/model errors and the full success status, then restores the editor on success or the previous editor on failure. Extension command reload uses the same handler, not a parallel session.reload path.

`ui_tests::reload_body_matches_frozen_loading_settings_status_and_raw_failure` compares the actual source method and real source SettingsManager to the native capture-terminal host with a suspended ResourceLoader.reload, then fulfills or rejects with a raw lone surrogate. Observed output: pending loading frame, final editor settings, cursor/shrink settings, exact UTF-16 status/error lines and restored editor mount. RED `reload-body-red.log`: regular editor remained visible, settings remained old, status was only Reloaded; GREEN `reload-body-green-2.log`: both cases pass. Oracle fixture initially bypassed SettingsManager's setter clamp; frozen settings-manager.ts:1397–1399 clamps padding 7 to3. Fixture now uses that real setter; no assertion weakening or production clamp change.

Compaction guard :7131–7134 is now source/native proven by `reload_while_compacting_matches_frozen_warning_without_reloading_resources`: suspend a real compaction in its source-hint extension hook (isCompacting true, isStreaming false), request reload, then release compaction. RED `reload-compacting-red.log` reloaded successfully; GREEN `reload-compacting-green.log` displays the frozen warning without running reload.

Implicit trust :6012–6036/:7201–7209 now persists and clears the one-shot cwd flag at frozen boundaries; path/resource/constructor failures propagate to the reload catch, while trust-store read/write failures produce the frozen warning. `reload_implicit_trust_matches_frozen_persistence_and_status_branches` compares actual frozen reload + implicit-trust helper + source trust store/settings with the native real reload. Six cases: initial save, existing true/false, mismatched cwd, untrusted settings, absent resources. RED `reload-trust-red.log`: source persisted true, native remained null. The original GREEN `reload-trust-green-2.log` was invalid for the untrusted display branch: the oracle mock incorrectly invoked renderProjectTrustWarningIfNeeded to match native. Corrected oracle now invokes actual frozen rebuildChatFromMessages→renderSessionEntries→renderSessionItems (:5078–5081), which has no initial-load footer/history/trust/compaction notices. `reload-rebuild-literal-red.log` reproduces native's extra trust warning with unchanged assertions. Native rebuild now calls render_session_entries only; GREEN `reload-rebuild-literal-green.log` proves all six persisted-state/full-status cases against that literal source authority. Held-lock catch characterization now passes as the seventh case: both sides hold trust.json.lock during reload, then compare the exact real Warning/status frame, unchanged stored decision and retained one-shot trust flag. All seven cases also assert frozen flag retention/clearing. **Characterization, no RED by design**, approved by main for :6012–6036; `reload-trust-held-lock-proof.log`.

Extension shortcut installation :2215–2273/:7195–7196 is now live after initial extension bind and reload; default editor key handling dispatches matching shortcuts asynchronously and catches raw handler errors at the frozen display boundary. `extension_shortcuts_bind_and_reload_match_frozen_input_context_and_errors` compares actual source setupExtensionShortcuts + real source CustomEditor input with actual native extension registration/editor input: initial bind and post-reload, successful raw UTF-16 editor mutation and failed raw handler message (four cases), plus cwd/hasUI/idle/trust context values. RED `extension-shortcuts-red.log`: no handler/context/editor mutation; GREEN `extension-shortcuts-green.log`: all cases pass. Source captures the runner's context while its active session getters remain live; full compact/restart/abort context-action auditing is still part of the whole-mode matrix.

`reload_restores_raw_transcript_before_session_start_without_replaying_history` compares the actual source pre-start callback/rebuild/entries/items against real native session_start observations: stale transcript replaced by raw-surrogate user text, new hide-thinking setting visible before the event, editor history unchanged, and session_start output survives fallback restore. **Characterization, no RED by design**, approved by main; `reload-pre-start-proof-3.log`. Visible-terminal projection now uses Node stripVTControlCharacters like native terminal stripping (preserving raw content units); source user rendering emits generated OSC133 markers, so the old CSI-only fixture stripper was incomplete. Empty background palette was also corrected to the fixture's matching foreground/background map; no output assertion was dropped.

These bounded rank4a body/branch proofs are complete; whole-mode acceptance and broader theme/settings/provider error audits remain part of the final symbol matrix, not implied by these tests. Existing streaming guard remains proven. This is not full /reload or whole-mode parity.

## Runtime owner hooks (2026-10-23)

Frozen :666–672 constructor hooks now use the one runtime lifecycle authority. UI session reads use runtime.session; alternate adopt_session state/call paths are deleted. Subscriptions retain their outgoing AgentSession alongside the ID, so replacement unsubscribes from the correct owner. Native rebind follows :2142–2203 render-before-bind, short settings application, live extension binding and footer/title/cwd refresh. UI requests schedule lifecycle work with spawn_local rather than awaiting inside the drain. Worker prepare→activate RED/GREEN and interleaved rebind/order differential: [runtime proof](agent-session-runtime.md#ui-owner-dispatch-checkpoint-2026-10-23). Reset/restart branch side effects and bindCurrentSessionExtensions extras still require individual proof; not whole-mode acceptance.

## Deferred session-selector default-directory failure (2026-10-23)

Frozen interactive-mode.ts:6580/6612 evaluates usesDefaultSessionDir only inside the all/archived loaders; session-selector.ts:1005–1017 catches and displays Error.message. Native previously evaluated eagerly while mounting current scope and raised uncaught. Both native loaders now evaluate the live manager lazily, preserving the error until the selector's message boundary. The in-crate session_selector_config_failure test compares a frozen real-selector oracle (zero initial lookups, one all-scope lookup, caught status) and a native capture-terminal subprocess (current scope mounts, Tab displays the native URL error without a process crash). RED: selector-config-catch-red-2.log; GREEN: selector-config-catch-green-differential-2.log.

## AbortSignal consumer audit (2026-10-22)

[Contract](../../specs/interactive-abort.md) · [Shared carrier](shared-abort.md). Parent's workspace-wide signature swap is the starting boundary, not reason parity evidence.

| Frozen consumer | Current state | Proof |
|---|---|---|
| reportInstallTelemetry passes AbortSignal.timeout(5000) to Fetch | shared timeout signal; correct branded TimeoutError/code23 and retained lifetime | actual unmodified source method with mock global Fetch versus real native method with mock Fetch, both pending and immediately completed requests; test-interactive-timeout-reason-red-1.log → green-1.log,1/1 test covering2 real process branches |
| CancellableLoader / BorderedLoader / LoginDialog / editor cancellation | mechanical default-reason producers appear source-aligned; direct boundary proof pending | shared carrier proof does not replace the pending per-consumer audit |
| autocomplete fd completion/abort | mechanical signal preserves reason; late-abort completion ordering still being investigated | not accepted or fixed without reproduced RED |
| login/model-registry15s refresh block | old-only model-runtime path; Q15-owned | not touched by this checkpoint |

The RED observed AbortError/code20 for a pending request and no abort at all after an immediately completed request. Native manual controller/timer cleanup was replaced by the one shared timeout authority, not a new error constructor or fallback. Tests observe supplied Fetch signal metadata/lifetime; all requests are mocked and no network occurs. JS stacks are omitted. Other telemetry conformance helpers/docs remain approved gaps, and no telemetry enablement/statistics behavior or whole-method scheduling parity is claimed. Parent owns final gates.

## Session info and old-only cache removal (2026-10-22)

[Contract](../../specs/session-info.md). The actual frozen private handleSessionCommand is invoked without source edits on a minimal readonly receiver. Its real Text/Container frames are compared against the real native mode handler at widths25/120, in-memory/persisted sessions, empty/populated usage and raw UTF-16 names: eight states. RED `test-session-info-red-1.log`; GREEN1/1 `test-session-info-green-1.log`. Native now emits the exact Session Info/messages/token layout, individual input/cache fields, nullish In-memory file fallback and four-decimal positive cost without $. The old outer-dim show_status route, per-model cost and cache-waste display were removed. The one shared en-US number formatter retains fractions; [numeric proof](js-compat.md).

At this checkpoint, deleted old-only cache_stats module/export/tests, notice insertion at replay and MessageEnd, notice/price helper methods, and cache-notice/Mermaid settings fields/APIs/rows/callbacks. The common pin has none; historical Mermaid settings were later restored ([trace](interactive-mermaid.md)). The old positive notice test is replaced by actual MessageStart→MessageEnd behavior with preserved unknown legacy config: RED emitted Cache miss after10m idle, GREEN emits current assistant content without any notice (`test-cache-notice-removal-{red,green}-1.log`). Settings-query RED→GREEN removes both obsolete options; native retained settings regressions6/6 and output-pad sibling1/1 pass. [Removal classification](cache-stats.md).

The command is /session; no /stats alias was added. These bounded source-handler/event proofs do not establish whole-mode parity; settings-selector and other current coverage gaps remain open. Parent owns final readability/clippy/independent gates.

## Frozen single-renderer reconciliation (2026-10-22)

Frozen `interactive-mode.ts:674` constructs one `TUI`; its stop paths (:5150–5176, :5317) call `ui.stop()` without alternate-screen output modes. Removed unreachable native `switch_tui_mode`, fullscreen teardown/transcript rerender, shared fullscreen flag and fullscreen-only short copy confirmation. Removed old-only settings rows/config/callbacks for TUI mode, fullscreen exit output and scrollbar; frozen `settings-selector.ts` contains none. Existing regular teardown/editor/settings behavior remains.

Deleted four old-only failing UI tests (fullscreen message placement, transcript-on-fullscreen-exit, fullscreen resume-hint preservation, and TUI-mode setting switch). Their RED logs are `lib-*-95fcd282.log`; none has a frozen-valid fullscreen remainder. Retained unrelated status/persist tests. The base fixed-cell extension factory test now explicitly uses regular renderer; it still checks real custom editor input. Removed CLI `--tui-mode`, typed interactive options, help entry and known settings accessors/enums. The removed CLI name follows frozen unknown-flag handling rather than gaining a compatibility alias. Persistent legacy keys remain arbitrary settings data; [settings-manager proof](settings-manager.md#legacy-renderer-key-persistence-2026-10-22) compares frozen load/flush/unrelated-save/reload exactly.

## Exact followup slice parity (2026-10-22)

Former String-boundary U+FFFD approval is superseded by the explicit exact-parity decision. Frozen :407–416 slices the body at 50 UTF-16 units and returns the raw split surrogate. Native production already retains that unit; the old replacement-character expectation was RED (`lib-followup_slices_raw_units_before_display_encoding-95fcd282.log`). The test now compares native JsValue output to the pinned function executed by `interactive-followup-oracle.ts`; the oracle extracts/executes the actual private helper and its constant, not a rewritten algorithm. Cases cover split astral body, goal sender and raw unpaired units. No production scalar projection or fallback introduced.

## Native POSIX parse directory (2026-10-22)

Frozen interactive-mode.ts:1561 uses `path.posix.parse`, whose bare-file directory is empty, not dirname's `.`. Native `parse_posix_path` now extracts the directory at the last non-trailing separator without normalization and preserves root/repeated separators. Existing `parsed_posix_paths_match_node_shape` reproduced bare-file `.` versus empty RED; added local Node-confirmed root/trailing/repeated/empty cases. No user-content encoding or filesystem access occurs in this helper.

## Native extension bridge checkpoint

`UiRequest` and `InteractiveUiContext` dialog arguments/results, widget/status keys/content, title/editor text, custom errors and working/hidden labels retain `JsString` through queues and mounted dispatch. No encoding adapter is added. The e731 re-pin removes agent selection from this extension UI request bridge; `lossless_ui_bridge_tests` covers the remaining raw status/widget/title/editor units. Compilation was RED in `/tmp/q18-ui-context-red.{jsonl,log}` and execution remains blocked by incomplete whole-mode/coding migration. Theme names and remaining scalar host callers are separate pending work; this checkpoint is not whole-mode acceptance.

## Lossless checkpoint (2026-10-21)

Compaction and branch-summary custom instructions retain `JsString` through
session calls; scalar editor input is promoted at ingress. Session-selector
rename input is promoted before the raw control-DB call. Cached footer names
remain raw until rendering ([footer boundary](interactive-footer.md)).
The historical completion claims below do not establish this migration's proof:
Rust tests remain blocked by out-of-lane library diagnostics. Existing raw
renderer/RPC/parser tests are retained, not duplicated. Scalar Text/Markdown,
editor/select/input and TUI-internal truncation remain an unapproved surrogate
display gap; no raw lookup or stored content may use that display projection.

Status: **whole common-pin module remains TODO**; the historical implementation inventory below is not re-pin acceptance. The mode core (construction, TUI layout,
startup resources, session event rendering, editor submission, key handlers,
slash commands, extension UI dialogs, selector components, login/logout,
suspend, clipboard paste, share viewer, startup changelog/telemetry, prompt
activity, render-region layout callbacks, subscription warning and easter
eggs) plus agent slots, the working loader, child footer overrides and
notify-based child transcript reloads are implemented and behavior-tested.

## Exported symbols

| Source symbol | Rust item | Tests |
| --- | --- | --- |
| `InteractiveMode` | `InteractiveMode` | `ui_tests::session_commands::renders_startup_screen_and_prompt_submission`, `ui_tests::session_commands::bash_mode_executes_and_renders_command_output` |
| `InteractiveModeOptions` | `InteractiveModeOptions` | construction in `ui_tests::build_mode` |
| `createInteractiveTui` | `create_interactive_tui` | exercised by `build_mode` (regular); fullscreen renderer construction covered by `pi-tui` renderer tests |
| `createInteractiveTuiReference` | `InteractiveTuiHandle` (stable renderer handle) | construction/renderer swap used by components; no direct test |
| `bindInteractiveModeSessionMutationTargetResolver` | `bind_interactive_mode_session_mutation_target_resolver` | viewed-child cycle/model differential; main post-binds like frozen main.ts:1371 |
| `stop(fullscreenExitOutput = getFullscreenExitOutput())` / `stopInteractiveTui` | `InteractiveMode::stop` / `stop_with_output` / `stop_interactive_tui` | `ui_tests::stop_renders_the_transcript_when_leaving_fullscreen`, `ui_tests::stop_with_resume_hint_keeps_the_fullscreen_renderer`, `ui_tests::renderer_and_footer::stop_clears_terminal_progress_and_disposes_footer_components`, `PI_STARTUP_BENCHMARK` path in `main_runner` |
| `processControlMessage` | `process_control_message` | control-message branch of `run`; `IncomingControlMessage` completion/failure |
| `InteractiveTuiHandle` dispatch | `InteractiveTuiHandle::renderer()` clones the active renderer | pty interactive test (input callbacks request renders) |
| `formatResumeCommand` | `format_resume_command` | unit tests for quoting; `main_interactive::quit_prints_the_resume_command` covers the TTY branch and the `shutdown` output line |
| `custom()` async settlement and rejection-vs-close state (`interactive-mode.ts:3458–3534`) | `show_extension_custom` invokes the factory synchronously, awaits its UI-local future on the LocalSet, mounts only after fulfillment; outer errors remain synchronous throws | `ui_tests::extension_factory_settlement::extension_ui_async_factory_settlement_orders_mount_restore_and_early_done`: eight real-host fulfill/reject/early-Done × overlay cases; pending editor visibility/focus, exact restored text, handle count, Enter completion |
| Overlay unfocus explicit target (`tui.ts:257–276,828–858`) | `InteractiveOverlayHandle::unfocus_to` forwards native `ComponentRef` or null; omitted `unfocus` unchanged | `ui_tests::extension_factory_settlement::extension_ui_unfocus_distinguishes_omitted_explicit_target_and_null` |
| `custom()` non-overlay saved editor text (`interactive-mode.ts:3471–3479`) | `show_extension_custom`: capture before factory, restore only on non-overlay Done | `ui_tests::extension_custom_layouts::extension_ui_custom_restores_text_saved_before_construction_only_without_overlay`: factory-time mutation, open-component `set_editor_text`, actual Enter completion; overlay retains changed text. Synchronous failure retains `extension_ui_factory_error_rejects_custom_without_changing_focus_or_overlay` proof. |
| `ExtensionUIContext` implementation | `InteractiveUiContext` | `ui_tests::extension_dialogs::extension_select_dialog_resolves_and_restores_editor` (select); confirm/input/editor share the same broker |
| `showSettingsSelector` | `show_settings_selector` | `ui_tests::extension_widgets_and_settings::settings_selector_updates_http_timeout_and_writes_settings_file`, `ui_tests::settings_selector_switches_tui_mode_and_reports_status`, `ui_tests::fork_and_model_scope::settings_selector_updates_session_auto_compact_and_thinking_level` |
| `showModelsSelector` / `persistEnabledModelsForSelector` | `show_models_selector` / `persist_enabled_models_for_selector` | `ui_tests::fork_and_model_scope::scoped_models_selector_updates_session_scope_and_persists_selection`; level suffix preservation in `ui_tests::fork_and_model_scope::scoped_models_selector_preserves_thinking_levels_when_toggling_and_saving` ([trace](interactive-scoped-model-patterns.md)) |
| `showTrustSelector` | `show_trust_selector` | `ui_tests::extension_widgets_and_settings::trust_selector_saves_decision_and_reports_status` |
| `showSandboxSelector` / `updateBwrapStatusForSandboxProfile` | `show_sandbox_selector` / `update_bwrap_status_for_sandbox_profile` | `ui_tests::project_grants_and_selectors::sandbox_selector_saves_profile_and_updates_bwrap_status` |
| `showApprovalSelector` | `show_approval_selector` | `ui_tests::project_grants_and_selectors::approval_selector_saves_preset_and_reports_status` |
| `showUserMessageSelector` (`interactive-mode.ts:5530–5546`) | `show_user_message_selector` / `fork_from_entry`: do not restore the editor when selection starts; restore it after the awaited fork result and any draft update, before showing status or error. Session replacement still runs its normal UI reset. | `ui_tests::fork_and_model_scope::fork_selector_keeps_focus_while_before_fork_is_pending`: a held `session_before_fork` leaves the selector visible and prevents draft input until the hook is released. RED: the editor accepted `early draft` (`/tmp/pi-rust-fix-tree-fork-red-fork-native.log`). Existing success proof: `ui_tests::fork_and_model_scope::fork_selector_forks_from_the_selected_user_message`. |
| `showTreeSelector` / `handleTreeSelectionWithoutNavigation` / `startCompactionSummaryEdit` / `materializeCompactionSummaryForEdit` | `show_tree_selector` / `handle_tree_selection` / `start_compaction_summary_edit` / `materialize_compaction_summary_for_edit` | `ui_tests::tree_navigation::tree_selector_navigates_to_the_selected_entry` |
| `showSessionSelector` / `handleResumeSession` / `continueInterruptedResumedSession` | `show_session_selector` / `handle_resume_session` / `continue_interrupted_resumed_session` | `ui_tests::session_transitions::resume_selector_switches_to_the_selected_session` |
| `handleLoginCommand` / `showLoginAuthTypeSelector` / `showLoginProviderSelector` / `startProviderLogin` / `showLoginDialog` / `showApiKeyLoginDialog` / `completeProviderAuthentication` | `handle_login_command` / `show_login_auth_type_selector` / `show_login_provider_selector` / `start_provider_login` / `show_login_dialog` / `show_api_key_login_dialog` / `complete_provider_authentication` | `ui_tests::login_selector_opens_the_ambient_auth_dialog`, `login_options::tests::api_key_login_availability_follows_the_auth_method` |
| `maybeWarnAboutAnthropicSubscriptionAuth` | `maybe_warn_about_anthropic_subscription_auth` | `ui_tests::startup_notices_and_activity::anthropic_subscription_auth_warning_is_shown_once`, `ui_tests::startup_notices_and_activity::anthropic_subscription_auth_warning_respects_the_settings_opt_out` |
| `renderPreparedUserMessage` / `consumePreparedUserMessage` / `removeProvisionalUserMessages` / `submitMainLoopInput` (`onUserMessagePrepared`) | `render_prepared_user_message` / `consume_prepared_user_message` / `remove_provisional_user_messages` / `prepared_user_message_callback` (thread-local mode bridge because `PromptOptions` callbacks are `Send + Sync`) | `ui_tests::queued_input_and_bash::prepared_user_message_renders_at_submit_and_is_reused` |
| — provisional matching detail | TS keys `provisionalUserMessages` by object identity; Rust matches the `AgentMessage` value (`PartialEq`) because the core event carries a clone. Same timestamp/content pairs are the only ambiguity. | `ui_tests::queued_input_and_bash::prepared_user_message_renders_at_submit_and_is_reused` |
| `handleFatalRuntimeError` (:2494) | `handle_fatal_runtime_error` (show error, `stopThemeWatcher`, `stop("transcript")`, exit 1); called from `/clear`, extension `newSession`/`fork`, `/resume`, and `/import` non-file-not-found failures | `main_interactive::import_failure_exits_through_the_fatal_runtime_handler` (process exit 1); other call sites share the helper |
| `handleShareCommand` | `handle_share_command` / `handle_share_command_with_program` | `ui_tests::share_commands::share_command_creates_a_gist_and_reports_the_viewer_url`, `main_interactive::share_command_reports_a_missing_gh_login` |
| `getChangelogForDisplay` / `reportInstallTelemetry` / `showStartupNoticesIfNeeded` | `get_changelog_for_display` / `changelog_display_for` / `report_install_telemetry` / `show_startup_notices_if_needed` | `ui_tests::startup_notices_and_activity::changelog_display_returns_only_entries_newer_than_the_seen_version`, `ui_tests::startup_notices_and_activity::startup_notices_render_new_changelog_entries`, `ui_tests::startup_notices_and_activity::install_telemetry_reports_the_version_through_the_configured_fetch` |
| `setPromptActivity` / `syncWorkingEditorState` | `set_prompt_activity` / `sync_working_editor_state` | `ui_tests::prompt_activity_animates_the_prompt_until_the_source_finishes` |
| `handleEditorLayout` / render-region `place` callbacks | `rebuild_root_compositor` layout callbacks | `ui_tests::startup_notices_and_activity::editor_layout_callback_positions_the_working_editor` |
| `applyFullscreenScrollbarSetting` / `scrollbarStyle` | `build_fullscreen_layout` `scrollbar_style` | `ui_tests::fullscreen_scroll_view_uses_the_scrollbar_thumb_background` |
| `handleArminSaysHi` / `handleDementedDelves` / `handleDaxnuts` / `checkDaxnutsEasterEgg` | `handle_armin_says_hi` / `handle_demented_delves` / `handle_daxnuts` / `check_daxnuts_easter_egg` | `ui_tests::child_agent_fixture::daxnuts_easter_egg_triggers_for_opencode_kimi_models` |
| `showOAuthSelector` (logout) | `show_oauth_selector(true)` | `ui_tests::session_transitions::logout_selector_removes_the_stored_api_key` |
| `setEditorComponent` / `getEditorComponent` / `addAutocompleteProvider` | `set_custom_editor_component` / `get_editor_component` (shared factory cell) / `add_autocomplete_provider` | `ui_tests::extension_editors::extension_context_exposes_autocomplete_and_editor_factories`, `ui_tests::extension_dialogs::extension_select_dialog_resolves_and_restores_editor`, `tests/differential_interactive_components.rs` |
| `AGENT_SLOT_KEYBINDINGS` / `registerAgentSlotKeyHandlers` / `registerGlobalAgentSlotInputHandler` / `selectAgentSlot` | `AGENT_SLOT_KEYBINDINGS` / `register_agent_slot_key_handlers` / `register_global_agent_slot_input_handler` / `select_agent_slot`; an unassigned slot declines the key and the global listener ignores key releases | `ui_tests::child_agent_fixture::agent_slot_keybindings_select_active_agents_and_main`, `ui_tests::child_agent_fixture::inactive_agent_slot_reports_status_without_switching`, `ui_tests::child_agent_fixture::unassigned_agent_slot_binding_inserts_text`, `ui_tests::child_agent_fixture::kitty_agent_slot_release_does_not_reselect` |
| `syncWorkingLoaderVisibility` / `createWorkingLoader` / `stopWorkingLoader` / `getWorkingLoaderMessage` | `sync_working_loader_visibility` / `create_working_loader` / `stop_working_loader` / `get_working_loader_message` | `ui_tests::activity_timers::thinking_and_tool_waiting_timers_update_the_working_loader`, `ui_tests::compaction_display::child_view_overrides_the_footer_session` |
| `getToolWaitingMessage` / `setDefaultWorkingMessage` / `setWorkingMessageForActiveTools` / `startToolWaitingTimer` / `stopToolWaitingTimerIfIdle` | `get_tool_waiting_message` / `set_default_working_message` / `set_working_message_for_active_tools` / `start_tool_waiting_timer` / `stop_tool_waiting_timer_if_idle` | `ui_tests::activity_timers::thinking_and_tool_waiting_timers_update_the_working_loader` |
| `getThinkingWorkingMessage` / `startThinkingTimer` / `stopThinkingTimer` / `addCompletedThinkingDurationBeforeToolCall` | `get_thinking_working_message` / `start_thinking_timer` / `stop_thinking_timer` / `add_completed_thinking_duration_before_tool_call` | `ui_tests::activity_timers::thinking_and_tool_waiting_timers_update_the_working_loader` |
| `startChildActivityTimer` / `stopChildActivityTimer` / `isSelectedChildWorking` | `start_child_activity_timer` / `stop_child_activity_timer` / `is_selected_child_working` | `ui_tests::compaction_display::child_view_overrides_the_footer_session` |
| `auto_retry_start` loader + `retryCountdown` / `stopRetryLoader` / retry escape handler | `AutoRetryStart` branch / `CountdownTimer` / `stop_retry_loader` / `retry_escape_handler` | `ui_tests::activity_timers::retry_loader_counts_down_and_reports_final_failure` |
| `compaction_start` loader + `formatCompactionStartLabel` / `autoCompactionSourceHint` / Escape -> `abortCompaction` | `CompactionStart` branch / `format_compaction_start_label` / `auto_compaction_escape_handler` / `auto_compaction_loader` / `auto_compaction_source_hint` | `ui_tests::compaction_display::compaction_start_renders_the_source_loader_and_binds_escape`, `ui_tests::compaction_labels_match_the_source` |
| `compaction_end` + `formatCompactionSourceLogMessage` / `formatCompactionFailureMessage` | `CompactionEnd` branch / `format_compaction_source_log_message` / `format_compaction_failure_message` | `ui_tests::compaction_display::compaction_end_reports_the_source_and_reason_specific_failures`, `ui_tests::compaction_labels_match_the_source` |
| `checkTmuxKeyboardSetup` | `check_tmux_keyboard_setup` / `check_tmux_keyboard_setup_with` | `tests/interactive_tmux_keyboard.rs` (8 cases: outside tmux, on/always, off, xterm, trimming, non-zero exit, missing format, 2 s timeout) |
| `handleHiddenMainSessionDisplayEvent` / `syncToolExecutionTrackingForHiddenMainEvent` | `handle_hidden_main_session_display_event` / `sync_tool_execution_tracking_for_hidden_main_event` | `ui_tests::child_agent_fixture::agent_slot_keybindings_select_active_agents_and_main` (main events suppressed while viewing a child) |
| `subscribeToMultiAgentStore` / `poll` of store updates | `subscribe_to_multi_agent_store` / `poll_multi_agent_updates` | `ui_tests::child_agent_fixture::agent_slot_keybindings_select_active_agents_and_main` |
| `openChildAgentView` / `watchSelectedAgentTranscript` / `scheduleSelectedAgentTranscriptReload` / `reloadSelectedAgentTranscript` / `retrySelectedAgentTranscriptReload` | `open_child_agent_view` / `watch_selected_agent_transcript` / `schedule_selected_agent_transcript_reload` / `reload_selected_agent_transcript` / `retry_selected_agent_transcript_reload` | `ui_tests::child_transcripts::child_transcript_reloads_after_a_watched_file_change` |
| `renderSelectedAgentView` / `renderLiveAgentPlaceholder` / `findReadableAgentLogPath` / `readAgentLogPreview` | `render_selected_agent_view` / `render_live_agent_placeholder` / `find_readable_agent_log_path` / `read_agent_log_preview` | `ui_tests::compaction_display::child_view_overrides_the_footer_session`, `tests/interactive_child_view.rs` |
| `moveStreamingComponentToChat` / `discardStreamingComponent` | `move_streaming_component_to_chat` / `discard_streaming_component` | `ui_tests::compaction_display::message_end_moves_the_streaming_component_into_the_chat_container`, `ui_tests::fullscreen_message_start_renders_directly_in_the_chat_container` |
| `updateSelectedAgentSelectionWidgets` | `update_selected_agent_selection_widgets` | `ui_tests::child_agent_fixture::agent_slot_keybindings_select_active_agents_and_main` |
| `renderSessionEntries` / `renderSessionItems` / `addCustomEntryToChat` / `getPendingToolStartedAt` | `render_session_entries` / `render_session_message` / `add_custom_entry_to_chat` / `get_pending_tool_started_at` | `ui_tests::transcript_rendering::render_session_entries_renders_persisted_custom_entries`, `ui_tests::transcript_rendering::render_session_entries_replays_tool_calls_and_results`, `ui_tests::custom_renderers::entry_appended_renders_registered_custom_entries` |
| `entry_appended` branch | `AgentSessionEvent::EntryAppended` -> `add_custom_entry_to_chat` | `ui_tests::custom_renderers::entry_appended_renders_registered_custom_entries` |
| `renderInitialMessages` / `renderProjectTrustWarningIfNeeded` | `render_initial_messages` / `render_project_trust_warning_if_needed` | `ui_tests::transcript_rendering::startup_renders_the_project_trust_warning` |
| `completedToolTimings` | `completed_tool_timings` | `ui_tests::transcript_rendering::render_session_entries_replays_tool_calls_and_results` |
| old-only cache-miss notices | removed, no common-pin counterpart | actual `message_end_ignores_removed_cache_notice_setting` RED→GREEN |
| `handleCtrlZ` / `suspendToBackground` | `handle_ctrl_z` / `suspend_to_background` | no direct test (sends SIGTSTP) |
| `detachRunningTool` + `app.tool.background` action + startup hint | `detach_running_tool` + `on_action("app.tool.background")` + `key_hint("app.tool.background", ...)`; when detach declines, the editor can use the key | `ui_tests::editor_shortcuts_and_restart::background_tool_keybinding_detaches_the_running_tool_and_shows_the_hint`, `ui_tests::editor_shortcuts_and_restart::ctrl_b_moves_cursor_without_a_detachable_tool` |
| `registerSignalHandlers` / `unregisterSignalHandlers` / `shutdown({fromSignal})` / `restartProcess({fromSignal})` | `register_signal_handlers` / `unregister_signal_handlers` / `shutdown_from_signal` / `restart_from_signal` | `main_interactive::sigterm_shuts_down_interactive_mode_gracefully`, `main_interactive::sighup_restarts_interactive_mode_in_place` |
| `DEAD_TERMINAL_ERROR_CODES` / `isDeadTerminalError` (:345-354) | `is_dead_terminal_error` (raw errno `EIO`/`EPIPE`/`ENOTCONN`); thrown values go through `payload_is_dead_terminal_error` (only an `io::Error` payload carries a code) | `interactive_crash::dead_terminal_errors_are_eio_epipe_and_enotconn` (EIO/EPIPE/ENOTCONN true; ENOENT, code-less `other`, kind-only `BrokenPipe` false), `tests::only_io_error_payloads_can_be_dead_terminal_errors` |
| `emergencyTerminalExit` (:5561) | `emergency_terminal_exit` (sets `is_shutting_down`, unregisters handlers, `kill_tracked_detached_children`, exit 129, no `ui.stop()`) | `interactive_crash::dead_terminal_exits_129_without_restoring` (pty master closed -> stdin `EIO` -> exit 129, no crash banner) |
| `uncaughtCrash` (:5570-5600) | `uncaught_crash` + pure `crash_action` (dead terminal -> 129; already shutting down -> exit 1; else restore/report/exit 1); each `try { } catch {}` step runs under `uncaught::swallow_panics` | `tests::uncaught_crash_exits_129_for_a_dead_terminal_before_checking_shutdown`, `tests::uncaught_crash_exits_one_while_already_shutting_down`, `tests::uncaught_crash_restores_the_terminal_otherwise`, `uncaught::swallowed_panics_do_not_reach_the_handler_or_stop_later_steps`, `interactive_crash::uncaught_exception_restores_the_terminal_and_exits_one` (exit 1, `pi exiting due to uncaughtException:`, `\x1b[?2004l` / `\x1b[?25h` / `\x1b[<u` restore before the report) |
| `reportAsyncFailure(openExternalEditor())` (:161-165, 3088-3090) and `openExternalEditor` cleanup/error path (:4770-4822) | Rejected editor operations return through `report_async_action_failure` and `show_error` after UI restart | `interactive_crash::external_editor_read_failure_is_reported_and_tui_continues` (Ctrl+G editor removes its file; ENOENT appears in chat, then Ctrl+C exits normally) |
| `terminalErrorHandler` on `process.stdin/stdout/stderr` `error` (:5637-5646) | `terminal_error_action` + `terminal_error_handler`, fed by `handle_terminal_errors` from `Terminal::take_errors` (stdout write/flush failures and stdin read failures queued by `ProcessTerminal`) in the run loop | `tests::terminal_errors_route_dead_raw_mode_and_other_errors_separately` (EIO -> exit, Bun-style `setRawMode failed with errno:` -> ignore, ENOSPC / plain -> rethrow), pi-tui `terminal::write_failures_are_queued_for_the_stream_error_handler`, `terminal::successful_writes_queue_no_errors` |
| `process.prependListener("uncaughtException", ...)` (:5657) | `register_signal_handlers` installs the process crash handler (`uncaught::set_process_crash_handler`) that the panic hook (`install_uncaught_handler`) and therefore `throw_uncaught` run; `unregister_signal_handlers` clears it | `uncaught::process_crash_handler_receives_uncaught_panics`, `uncaught::process_crash_handler_receives_uncaught_throws`, `uncaught::clearing_the_process_crash_handler_restores_the_default_report`, `uncaught::set_process_crash_handler_reports_the_previous_handler` |
| `void this.restartProcess({ fromSignal: true })` rejection (:5623) | `restart_from_signal` -> `throw_uncaught` -> process crash handler -> `uncaught_crash` | `interactive_crash::sighup_restart_failure_restores_the_terminal_and_exits_one` (binary deleted before SIGHUP; exit 1, banner after restore) |
| Command-context `restart` -> `runtimeHost.restart({process: true})` | `UiRequest::RuntimeRestart` always passes `process: true` and returns the runtime error to the extension caller | `ui_tests::editor_shortcuts_and_restart::command_restart_always_restarts_the_process_and_propagates_errors` |

## Implemented branches

- Pure helpers: `quoteIfNeeded`, `formatFollowUpPreview`,
  `formatSessionTokenInfo`, `formatSessionCostInfo`,
  `getCompactExtensionLabels` (index stripping, parent disambiguation, npm/git
  package labels), `buildScopeGroups`, `formatScopeGroups`,
  `formatDiagnostics` (collision groups + other diagnostics), `formatCompactList`,
  `ExpandableText`.
- Startup: theme registration, fullscreen/regular layout, header (the
  background-tool hint is rendered through `key_hint`; the remaining header
  lines are the existing fixed labels), loaded
  resources (context, user rules, tools, skills, prompts, extensions, themes,
  diagnostics), initial messages, extension binding, subscription.
- Session events: agent/model-request lifecycle, user/assistant/custom message
  start/update/end, tool execution start/update/end, queue updates, compaction
  start/end, auto-retry start/end, provider stream retry, session info/thinking
  level changes, bash-message commits.
- Editor submission: slash-command dispatch, bash mode (`!`/`!!`), streaming
  steering, compaction queueing, plain prompts. A second Bash submission during
  an active command warns with the configured `app.interrupt` key; the live
  process test `ui_tests::session_commands::running_bash_warning_uses_the_interrupt_key_text`
  verifies the rendered warning. A prompt submitted during an active turn keeps
  referenced clipboard files until `AgentSettled`; `ui_tests::clipboard_and_queue::streaming_submit_cleans_clipboard_file_after_agent_settlement`
  proves the file remains readable by the queued prompt and is removed later.
- Slash commands implemented: `/help`, `/hotkeys`, `/settings`, `/scoped-models`,
  `/model`, `/thinking`, `/theme`, `/session`, `/tools`, `/extensions`,
  `/changelog`, `/copy`, `/name`, `/unname`, `/compact`, `/reload`, `/export`,
  `/import`, `/cd`, `/clone`, `/new`, `/continue`, `/quit`, `/fork`, `/tree`,
  `/trust`, `/login`, `/logout`, `/resume`, extension commands, prompt templates.
- Key actions: clear/exit/suspend, thinking cycle/toggle, model cycle, tools
  expand, external editor, copy, follow-up, dequeue, new session, tree, fork,
  resume, and the agent switcher (`/agents`, `app.agent.select`). Thinking cycle
  uses the viewed session; `ui_tests::viewed_child_models::thinking_cycle_mutates_the_viewed_child_not_main`
  proves child state changes while the main session stays unchanged. Tree activation
  compares against the session's current leaf, not the leaf captured when the
  selector opened; `ui_tests::tree_navigation::tree_selection_uses_the_leaf_after_a_response_finishes`
  opens the tree during a held response, completes the response, then selects
  the former leaf and verifies that navigation occurs instead of a stale-leaf
  `Already at this point` result. Branch-summary failure cleanup removes only
  its loader; `ui_tests::tree_navigation::branch_summary_failure_preserves_concurrent_compaction_status`
  injects a compaction start while navigation waits and checks that the status
  remains after the provider fails.
- Multi-agent child view: internal TUI actions select a store view and render
  the child transcript in the chat container (or a lifecycle placeholder when
  no transcript exists); `/agents` opens the ported `AgentSwitcherComponent`;
  the selection banner is mounted above the widgets; plain-text submissions
  steer the selected agent; Escape requests cancellation;
  `steering_message_queued` wakes waiting agents. Proof:
  `interactive_child_view` (transcript boundary), `interactive_components`
  (banner/switcher), and `agents_core_runtime` (request routing).

## Re-pin e731bb033: user-owned interactive agent view

Frozen `main.ts` marks the interactive view as user-owned after it creates the mode. The agents-core request handler rejects `agents.select` with the frozen error instead of switching that view; non-interactive modes continue to select through the shared store. Rust uses a shared atomic flag from `main.rs`, removes the obsolete `UiRequest::SelectAgentView` bridge, and keeps internal `/agents` and lifecycle selection on `select_agent_view`. The two request-handler cases pass in the 5-test `suite_core_1` subset; the interactive agent-slot regression and main factory tests also pass. Escape during in-turn compaction now aborts compaction instead of the active turn (`streaming_escape_aborts_compaction_before_turn_cancellation`, 1/1). Rebuilt Bash output follows the current expanded/collapsed setting (`persisted_bash_output_uses_the_current_expansion_setting`, 1/1). Rebuilt running tools retain partial output and stop live elapsed updates on completion (`rebuilding_chat_preserves_live_tool_output_and_stops_timer_after_completion`, 1/1). VERIFIED: approval and sandbox selectors restore the editor before settings writes; refused project writes show an error without leaving the selector open or displaying success (`approval_selector_closes_when_project_save_is_rejected` and `sandbox_selector_closes_when_project_save_is_rejected`, 1/1 each). See [report-failure trace](report-failure.md).
- Tool timers: `ToolExecutionStart.startedAt` / `ToolExecutionEnd.finishedAt`
  epoch milliseconds flow into `ToolExecutionComponent`; elapsed text is
  `finishedAt ?? Date.now() - startedAt` (`pi_js_compat::date::js_now_millis`).
- Share: `gh auth status` gate, session HTML export, cancellable
  `BorderedLoader`, `gh gist create --public=false`, abort kills the child,
  gist id parsing and viewer URL status.
- Startup: fresh-install version recording plus install telemetry through the
  configured `Fetch`; new-entry changelog rendering with collapse setting.
- Prompt activity: `bash`, `branch-summary`, `compaction`, `retry` and
  `summary-materialization` sources drive the working editor prompt.
- [Settings-selector contract](../../specs/interactive-settings-selector.md):
  disabling `showTerminalProgress` persists the setting and immediately sends
  `set_progress(false)` to clear an active terminal indicator. The live-selector
  test `ui_tests::queued_input_and_bash::disabling_terminal_progress_clears_the_active_indicator`
  toggles the setting during an agent turn and checks both persisted state and
  the terminal progress output.
- Compaction UI: `compaction_start` sets terminal progress, stores the source
  hint, replaces the editor Escape handler with `session.abortCompaction()`, and
  renders a `Loader` whose label is
  `formatCompactionStartLabel(reason, sourceHint, "(<interrupt key> to cancel)")`
  (`Compacting context` for manual, `Auto-compacting` otherwise, plus the
  OpenAI-remote/local suffix). `compaction_end` clears progress, restores the
  Escape handler, stops the loader, and reports either the cancellation status,
  `formatCompactionSourceLogMessage(result.source)`, or the reason-specific
  `formatCompactionFailureMessage` (manual failures use `showError`; automatic
  failures append a spacer and an error text to the chat container).
- tmux: `run()` starts `checkTmuxKeyboardSetup()` asynchronously and shows its
  warning. The check queries `extended-keys` and `extended-keys-format` with a
  2 s timeout, ignores failures, and warns only for a non-`on`/`always` value or
  the `xterm` format.
- Regular-mode render regions: transcript-tail flow layout and status region
  receive `place`; the editor layout callback positions/clears the working
  prompt cell.
- Fullscreen: scrollbar thumb uses the `scrollbarThumb` theme background.
- Extension UI: select, confirm, input, editor, notify, requestRender,
  onTerminalInput, setStatus, working message/visibility/indicator,
  hidden-thinking label, string widgets, setTitle, paste/set/get editor text,
  getAllThemes/getTheme/setTheme, tools-expanded, footer/header/custom
  component factories, runtime new-session/fork/tree/switch/reload/restart
  requests, abort and shutdown handlers.

### Interactive extension state readback (W108/W109)

At pin `0da55c1d3`, these setters update the state that their getters read before returning. Rust uses one synchronous UI-owner call for both updates and reads. Worker calls wait for the owner to apply the operation; owner calls run inline. Rendering remains scheduled, not inline. RPC is unchanged.

| Frozen surface | Immediate readback regression |
| --- | --- |
| `interactive-mode.ts:1623–1625,2135`: `setStatus` → footer data provider | `extension_status_is_visible_to_the_footer_before_draining_ui_requests` sets and clears a status. |
| `:2149–2157`: `setEditorText` / `pasteToEditor` → `getEditorText` | `extension_editor_text_reads_set_and_paste_before_draining_ui_requests` checks replacement and bracketed paste. |
| `:2163–2164,2326–2335`: `setEditorComponent` → `getEditorComponent` | `extension_editor_factory_can_be_wrapped_before_draining_ui_requests` wraps the returned factory and renders its editor. |
| `:2180–2181,4709–4722`: `setToolsExpanded` → `getToolsExpanded` | `extension_tools_expansion_is_visible_before_draining_ui_requests` expands and collapses tool output. |

## Process-wide crash restoration

`uncaught::ProcessCrashHandler` is an `Arc<dyn Fn + Send + Sync>` published
under a process-wide mutex. The panic hook clones it before dispatch; clearing
it restores the default report on every thread. Shutdown uses a shared atomic;
dead-terminal errors still take precedence over already-shutting-down exit 1.
Signal task abort handles are Send-able and cleared before child teardown.

`ProcessTerminal::crash_restore` shares saved termios and the exact protocol
stop bytes with `TerminalRestore`. The UI publishes its stop prefix/suffix at
start, color-notification changes, and completed renders. Regular cursor
placement and fullscreen mouse/autowrap/image cleanup and transcript output
share their byte builders with normal `ui.stop()`. The hook restores these
bytes and termios directly, without accessing `Rc`/`RefCell` UI state or waiting
for the UI event loop. Its restore lock excludes subsequent terminal writes
through the final report and process exit. This avoids a timeout/fallback path
when the UI thread is busy. Renderer snapshots describe the committed frame;
terminal protocol state is refreshed as negotiation/progress/drain changes it.

Proof: `interactive_crash::{extension_thread_panic_restores_the_terminal,
blocking_pool_panic_restores_the_terminal,
tokio_worker_panic_restores_the_fullscreen_terminal}` drive real PTYs, checking
exit 1, original termios, banner/error and restoration before the banner.
`worker_restore_matches_normal_ui_stop_bytes` additionally compares complete
normal-stop and worker-restore byte streams in both renderer modes, with
progress and color notifications enabled and modifyOtherKeys negotiated.
The PTY harness captures immutable initial termios immediately after `openpty`,
before spawning the child; worker-crash and stop-output tests use that baseline.
The stop-output regression waits for `STOP_READY` (after `ui.start()`) before
fetching the stored baseline, asserts live raw termios differs, then asserts
final live termios equals the baseline in all four regular/fullscreen ×
normal/worker cases. Sampling live termios after that handshake deterministically
fails the raw-versus-baseline assertion (RED); pre-spawn capture removes the
baseline race. Proof is handshake ordering, not stress reruns; no production
restoration change is involved.
`dead_terminal_error_on_a_worker_exits_129_without_restoring` proves the
process-wide emergency branch. `uncaught` tests prove cross-thread dispatch
and handler removal from another thread.
The triggers exist only in ignored integration-test children; production has
no test environment switch. Existing UI-thread, dead-terminal and SIGHUP
failure tests remain required. OS/process behavior is tested at that boundary,
not through a deterministic TypeScript oracle.

## Runtime loop

`run` binds callbacks, subscribes to session events, calls `init`, and processes
claimed and initial messages. Each loop dispatches terminal events with an action
and UI-request drain between events, then flushes pending renders without another
terminal poll. It also drains requests and actions when no input arrived, and
runs `shutdown` when requested.

`shutdown` mirrors the source: disable theme auto-sync, drain terminal input,
`stop()`, dispose the runtime, then print
`To resume this session: <formatResumeCommand>` when the session is persisted
and its file exists. `stop()` disposes the active selector, clears terminal
progress, stops the loader and child-activity timer, clears the child view,
disables theme auto-sync, unsubscribes extension terminal listeners, disposes
custom/default footer components plus the footer data provider, unsubscribes
agent + multi-agent updates, cancels partial-update rendering (the Rust loop
holds the throttle in `tokio::select!`), drops active bash and pending tool
components, closes the completion notification, cleans clipboard temp files,
then for an initialized TUI runs `stopInteractiveTui` and unregisters signal
handlers. `transcript` exit output leaves fullscreen, switches to the regular
renderer and re-renders; `resume-hint` keeps the fullscreen renderer with
`preserveScreen`.

## Gaps (explicit)

No remaining crash-handler gap. The coverage row stays `partial`: custom-editor
initial-history replay differs from `populateHistory` (below), and whole-mode
TypeScript differential coverage remains unavailable. This slice does not
approve or resolve those pre-existing discrepancies.

The fullscreen dock and transcript-tail layout are placed by the layout root
in the source as well; the fullscreen renderer intentionally has no separate
render-region callbacks.

## populateHistory

| Source | Rust | Test |
|---|---|---|
| `renderInitialMessages` `populateHistory: true`; `addMessageToChat` user branch skips `inputSource === "extension"` and skill blocks; `addRenderedMessageToEditorHistory` (default editor without persistence, custom editor `addToHistory`) | `render_initial_messages` → `render_session_entries_with_cwd(.., true)`, `add_message_to_chat(.., populate_history)`, `add_rendered_message_to_editor_history` | `ui_tests::transcript_rendering::initial_render_adds_interactive_user_messages_to_editor_history` |

## Discrepancies

- `console.error(error)` prints a Node stack; the Rust report is
  `<label>: <message>` (`format_uncaught`) with no stack frames (no JS stack
  exists). Rethrown terminal stream errors use Node's `<syscall> <CODE>`
  message (`terminal_error_message`, tested by
  `interactive_crash::rethrown_terminal_errors_use_the_node_stream_message`).
- **OPEN viewed-child UI target:** the session-level resolver bound in `main.rs` serves extension command contexts; direct UI model candidates/set_model still target the main session. Frozen `resolveViewedSessionTarget` :651–659 requires the selected live child or an explicit throw. This is a separate queued integration slice, not covered by main-session host proof.
- `toLocaleString()` token counts are rendered with `en-US` grouping. The
  TypeScript output depends on the host locale; this port pins `en-US`
  (approved deviation, user decision 2026-10-19).
- `setInterval` timers and the retry `CountdownTimer` are deadline-driven:
  `poll_timers` runs from the TUI loop and advances thinking, tool-waiting,
  child-activity and retry messages once per elapsed second. Observable text
  matches the source; the tick count is not observable.
- `fs.watch` events cross from the notify thread through an `mpsc` channel and
  are drained by `poll_child_view_events`; the 50 ms reload debounce, the
  3-retry schedule and the 5 s watch retry match the source.
- Session replay (`renderSessionEntries`) renders context entries in order,
  including custom entries through their registered entry renderers, and
  reconstructs assistant tool-call components matched with tool results. This
  is shared by startup, child views and the transcript rebuild.
- The share flow accepts an explicit `gh` program path
  (`handle_share_command_with_program`) so tests can run a recording script
  without mutating the process `PATH`; production passes `"gh"` exactly like
  the source.

## Differential

Not implemented for the whole mode: driving the real TypeScript
`InteractiveMode` requires a TTY/faux runtime harness that this slice did not
build, and importing `interactive-mode.ts` under standalone `tsx` fails in the
pinned worktree (`jiti` does not export `./static`). Deterministic compaction
helpers are covered by unit tests ported from
`packages/coding-agent/test/interactive-mode-compaction.test.ts`; the
interactive behavior tests drive the real Rust mode in a capture terminal with
the faux provider. No whole-mode differential is an approved deviation
(user decision 2026-10-20): the behavior tests below are the proof.

Behavior tests drive the real mode through a capture terminal: startup,
prompt submission, bash mode, settings, scoped models, trust, sandbox,
approval, fork, tree, resume, login, logout, changelog notices, telemetry,
prompt activity, editor layout, subscription warning, easter eggs, share,
agent slots, working-loader timers, retry countdown, child footer override,
MessageEnd placement (regular and fullscreen), notify-based child transcript
reloads, and the extension autocomplete/editor factories.
`main_interactive` drives `/share` dispatch through the real binary under a
pty with a fake `gh` on `PATH`.

## Startup extension inventory lock regression

`show_loaded_resources` copies `path` and `source_info` through one registration
guard. Two `extension.read()` temporaries in the same tuple retain the first
mutex guard while acquiring the second, blocking the UI thread in `init`.
Pinned TS `interactive-mode.ts:2158–2166` directly reads both fields; it does
not block or require a test-only startup bypass.

Introduced by `ea57863f`, first merged to master in `04f51bab`: all three tests
below pass at its first parent `5d2454df` and time out at that merge. Temporary
instrumentation at `b5cfa925` reaches the path read, then blocks acquiring
`source_info` in each case. Regression proofs drive the real capture-terminal
startup, then custom-entry rendering or command restart:

| Capability | Behavioral proof |
| --- | --- |
| Startup with a visible extension lists its path | `ui_tests::custom_renderers::entry_appended_renders_registered_custom_entries` (also asserts rendered resource inventory) |
| Live custom entries render after startup | `ui_tests::custom_renderers::entry_appended_renders_registered_custom_entries` |
| Persisted custom entries replay after startup | `ui_tests::transcript_rendering::render_session_entries_renders_persisted_custom_entries` |
| Extension restart reaches process restarter and propagates failure | `ui_tests::editor_shortcuts_and_restart::command_restart_always_restarts_the_process_and_propagates_errors` |

Same-receiver repeated-read audit found no other overlapping tuple reads in
production Rust. Resource-loader filter reads end before loop-body reads;
runner candidates are separate functions. No fixture bypass, source semantic
deviation, or new gap.

## v15 name paths (approved 2026-10-20)

`c248b0067` name-only changes: selector ordering uses each loaded metadata-backed `SessionInfo.name`,
non-current rename calls `write_session_name` directly without opening/appending JSONL, and
`/name`/`/unname` use the fallible shared-manager name methods. Tests: picker ordering cases,
`agent_session` name-state event case, RPC metadata-only name process test. Other interactive
shutdown/crash changes remain outside this slice.

## Extension editor host / component focus

TS `Editor` uses `tui.createFixedCell`, `terminal.rows`, `requestRender` (editor.ts:375,805); `TUI.setFocusInternal` clears/sets optional `focused` (tui.ts:690–697). Rust factory TUI backends resolve the live owning mode and allocate real renderer fixed cells in both screen modes. ExtensionComponentAdapter and AnyEditorHandle forward optional focus. Proof: `extension_ui_factory_builds_real_custom_editor`, `extension_ui_overlay_focus_emits_cursor_and_restores_editor`. No whole-mode differential, per approved capture-terminal proof policy.

The overlay example also requires source `showExtensionCustom` semantics (interactive-mode.ts:3485–3528): resolve optional component width, hide overlay on first done, resolve once, dispose once, skip mounting after synchronous done. Shared component references are weak in the done callback to avoid ownership cycles; disposal remains outside RefCell borrowing. Tests: `extension_ui_overlay_uses_component_width_and_closes_once` drives Enter through the real TUI; explicit-options/synchronous-close test covers override and early done. The subsequent [core UI overlay slice](core-ui-overlay.md) supplies shared/local `onHandle` delivery, nested overlays, focus queries, and UI-local component ownership.

## Q18 native UTF-16 integration (2026-10-22)

`InteractiveModeOptions`, UI text/input/rendering, error presentation and editor/history content now retain JsString. Selector/command matching is unit-native; paths encode only for filesystem access or actual output. The provider-scoped integration `lossless_sdk_boundaries` passed 2/2 real sandbox tests at44a5d91d; this does not establish coding-agent runtime proof. `interactive6` at71cbce6e records 87 total library errors, four owned primary locations, with external accessor/SQL-contract blockers still open.

## Resource-display homedir propagation (2026-10-23)

Formatting paths, compact labels/segments, scope groups and diagnostics propagate shared node_os::homedir failures through ResourceDisplayResult to show_loaded_resources. Helpers never panic. Frozen caller audit: init/bindExtensions :2138 and selectAgentView(main) :3291 have no catch; their native initialization/public bridge boundaries call shared throw_native_uncaught. New-session callback follows the same existing uncaught boundary. Frozen /reload :7174–7221 catches and displays `Reload failed: ${error.message}`; native /reload now calls show_loaded_resources inside its caught success path, matching the missing frozen :7197 call.

`interactive_crash::resource_home::reload_catches_resource_display_homedir_error_without_crashing` runs a real PTY mode/runtime with faux provider and a ResourceLoader fault wrapper. Successful loader reload arms a temporary NSS-failure marker only when the resource-display-only rules getter is read; it therefore bypasses earlier config/package path lookups and exercises formatting → show_loaded_resources → /reload catch. RED (`resource-display-home-red.log`) showed the old handler only reporting “Reloaded” and never invoking resource display. GREEN (`resource-display-home-green.log`) shows the exact EIO `Reload failed: ...` row, no crash banner, and normal exit 0. Private formatting/crash helpers: 21 focused tests GREEN (`resource-display-format-tests.log`). No public helper visibility change or fallible Component API added. Remaining /reload theme/editor/autocomplete/runtimeHost UI-refresh differences stay for the whole-mode audit.

## Exact command dispatch

[Contract](../../specs/interactive-command-dispatch.md). Frozen `setupEditorSubmitHandler` :3969–4196 uses exact command strings except the seven explicit argument forms (`model`, `export`, `import`, `cd`, `name`, `compact`, `login`). Native name/argument splitting formerly consumed `/new extra` as `/new`, replacing the session instead of forwarding the text (RED `interactive-command-dispatch-red.log`). Native now preserves source exactness, removes old-only `/help`, `/thinking`, `/theme`, `/daxnuts` dispatch and deletes the old thinking/theme command-only selectors. The daxnuts easter-egg helper remains because frozen model-selection callbacks still call it.

Actual frozen `setupEditorSubmitHandler` is invoked on a fresh receiver per request (`interactive-command-dispatch-oracle.mts`, receiver/defaultEditor inside the request loop). Native uses a fresh real capture-terminal mode per case with the same `onInputCallback` observation boundary, comparing all 27 literal inputs and unchanged session identity. GREEN `interactive-command-dispatch-green.log`. Forwarding is deliberately not asserted as persisted-user-message success: frozen `agent-session.ts:3041–3044` rejects unknown slash names before `_promptTurn`; its known-name check is :3223–3230.

### Re-pin 258073c32: built-in command separators

The pinned `normalizeBuiltinSlashCommandSeparator` changes only the first ECMAScript whitespace separator after a built-in name to an ASCII space. Native `submit` calls `normalize_builtin_slash_command_separator` after recording editor history, so `/name\nRelease notes` dispatches as `/name Release notes` while history keeps the original newline. Unknown slash-prefixed text remains unchanged. `ui_tests::session_commands::builtin_command_separators_normalize_before_dispatch_and_keep_history_raw` proves real dispatch/history and unchanged fallback input; `suite_core_5::slash_commands::builtin_separator_normalization_matches_frozen_whitespace_and_name_rules` covers newline, tab, FEFF, and multiline suffixes.

### Sequence classification: source-equivalent rejection

The original accumulated-session test reset one faux response before each of these submissions and compared persisted user messages:

```text
/new extra → /settings extra → /scoped-models extra → /share extra → /copy extra → /unname extra → /session extra → /tools extra → /extensions extra → /changelog extra → /hotkeys extra → /fork extra → /clone extra → /tree extra → /trust extra → /logout extra → /continue extra → /reload extra → /arminsayshi extra
```

At the last input the latest persisted user message stayed `/reload extra`; native chat reports `Unknown slash command: /arminsayshi`, streaming/compacting false. Fresh mode per case reproduced that rejection, falsifying accumulated-state loss. Diagnostic `interactive-command-dispatch-diagnostic.log`; the initial oracle observed callback forwarding while native asserted later persistence, so that comparison mixed stages. The follow-up `original_literal_command_sequence_matches_frozen_prompt_validation` executes the exact 19-input sequence against actual frozen editor-submit, submitMainLoopInput, AgentSession.prompt and its working-directory/known-command validation methods. Only the post-validation turn and sequential lock/coordination hooks are fixture seams; no provider/network is used. Native drives the real mode/session with faux responses. Every cumulative accepted-input/error frame matches: 18 persisted user inputs, then `Unknown slash command: /arminsayshi`. GREEN `interactive-command-sequence-green.log`. **Closed as a mismatched test observation stage, not a native input-loss bug.** The dispatcher forwarding proof remains separate from session acceptance. Whole-mode TS runtime parity is not inferred.

## Resume missing-cwd error authority (2026-10-23)

Frozen handleResumeSession :6683–6689 dispatches on the caught MissingSessionCwdError and formats its issue through promptForMissingSessionCwd :2924–2929. Native now downcasts the preserved original error; the alternate session-file reopen/reconstruction helper is deleted. [Session cwd contract and matrix](../../specs/session-cwd.md).

`resume_missing_cwd_uses_caught_issue_after_session_file_changes_like_frozen` runs a real runtime switch, rewrites the selected JSONL after error generation but before UI delivery, then cancels the confirmation. The actual frozen methods retain original-missing; native formerly reread changed-missing (RED). Confirmation title/message and actual rendered cancellation status match after the fix (GREEN); the outgoing session remains unchanged. Oracle: `interactive-resume-cwd-error-oracle.mts`. Logs: `resume-cwd-original-error-{red,green}.log`. This does not close archived resume/trust propagation or whole-mode audit gaps.

## Re-pin live-session resume conflict (e731bb033)

VERIFIED (pinned source): `handleResumeSession` rethrows `SessionOpenElsewhereError` before the missing-CWD prompt and fatal-error handling. The resume-tree caller displays the returned message. VERIFIED (native code path; not a rendered-frame test): Rust checks `ControlDbErrorKind::SessionOpenElsewhere`, returns the preserved `CallbackError` before teardown, routes it to `show_error` in the selector, and sends it to the runtime-switch caller.

VERIFIED (2026-11-26): `resume_open_elsewhere_error_is_returned_before_current_session_teardown` passes 1/1. It registers a distinct live process identity for a persisted target and confirms that the typed `SessionOpenElsewhere` error returns before current-session teardown. The focused `resume_` tests pass 4/4, and `repin_storage_control_eligibility` passes 4/4. Logs: `/tmp/pi-rust-repin3/core-modes/resume-ui-ab9231997.log` and `/tmp/pi-rust-repin3/core-modes/storage-control-eligibility-ab9231997.log`.

## /model main-session host

Frozen `handleModelCommand` :5929–5951 uses `findExactModelReferenceMatch` via candidate refresh/catch :5954–5971; non-exact or absent queries use the actual `showModelSelector` :6121–6152. Native old substring auto-selection and generic ExtensionSelector host are deleted. The actual ModelSelectorComponent mounts/focuses in the editor region, retains the initial search, and restores the editor on selection/cancel; post-selection status/warning/easter behavior is shared by exact-reference and widget paths. Footer provider count uses the same candidate authority rather than another refresh/catch policy.

`model_command_uses_exact_references_and_the_frozen_model_selector` compares actual frozen controller methods + actual ModelSelector widget to the real native mode. Eleven cases: missing/empty query, non-exact substring, id/provider-id/case-insensitive exact references, display-name search, no match, Enter, Escape, and arrow+Enter. It asserts exact UTF-16 widget rows, selected model id, and status rows. RED `interactive-model-command-red.log` showed the generic selector instead of the frozen widget; GREEN `interactive-model-command-green.log`. Source receiver supplies a deterministic registry/model setter but executes real candidate/exact-reference/controller/widget logic; this is not a whole-mode TS runtime differential. Viewed-child targeting and model-select key binding remain open, separately scoped above.

## Diagnostic section ordering

Frozen `showLoadedResources` :1994–2043 renders Skill, Prompt, Extension, then Theme diagnostic sections. Native now uses the same sequence through one section appender; extension diagnostic collection remains after Skill/Prompt formatting, preserving the source error/evaluation boundary. `loaded_diagnostic_sections_match_frozen_skill_prompt_extension_theme_order` runs the actual frozen method and real native mode with all four groups and a low-surrogate Theme warning. Genuine RED `diagnostic-order-red.log`: row8 native `[Theme conflicts]`, frozen `[Extension issues]`. GREEN at `4ad2bd79` (parent `2f63091f` merged): mixed frame 1/1 and existing four-case builtin-conflict regression 1/1; `diagnostic-order-green.log` and `diagnostic-order-conflicts-regression.log`. Workspace/all-targets 0 errors/0 warnings; package all-target clippy 0 changed-hunk findings, 1710 other warnings; strict pinned TS/Biome/fmt pass; inventory PASS686/186679 statuses400/19/88/179. Logs and exact command/revision ledger: `/tmp/pi-rust-repin-lossless-interactive/diagnostic-order-*`. Changed-line manual Rust/TS readability: one small section appender replaces duplicated formatting, original formatting/error sequence retained, no suppressions/fallbacks. [Contract](../../specs/interactive-builtin-conflicts.md).

## Builtin conflict warnings

[Contract](../../specs/interactive-builtin-conflicts.md). `getBuiltInCommandConflictDiagnostics` :772–785 and insertion :2020–2026 now preserve exact builtin matching, resolved order, unchanged/alias messages, raw source paths and ordering between command/shortcut diagnostics. The actual-source oracle invokes `showLoadedResources`, its conflict helper and diagnostic formatting; resolved-command dependency data is supplied explicitly. RED `rank5-builtin-conflicts-red-2.log`: native 0 rows versus frozen 4 for `/model`. GREEN at `8ce43e76`: 1/1, four exact-frame cases including aliased raw source path (`rank5-builtin-conflicts-green.log`). [Checkpoint gates](#rank5-checkpoint).

## Model-select key binding

Frozen `setupKeyHandlers` :3765 binds `app.model.select` to the real model selector. Native now binds that action directly and preserves uncaught callback failures. `rank5_model_select_shortcut_matches_frozen_key_dispatch_and_selection` drives actual source/native editor input (Ctrl+L), then no input, Escape, Enter, or Down+Enter; asserts selected model, exact selector frames and statuses. RED: `rank5-model-shortcut-red.log` showed the missing native selector versus frozen key dispatch. GREEN at `44f4578e`: 1/1, four key-dispatch/selection cases (`rank5-model-shortcut-green.log`). [Checkpoint gates](#rank5-checkpoint).

## Hotkeys page

[Contract](../../specs/interactive-hotkeys.md). `handleHotkeysCommand` :7540–7661 now builds the complete frozen tables and actual Markdown UI rather than the former status placeholder. Effective key displays, shortcut resolution/order, missing-versus-empty descriptions, borders, heading and padding follow frozen consumers. Shortcut descriptions now carry `JsString` through registration and loading. Windows newline-hint execution is a gap; POSIX is the proof scope.

Development RED: `rank5-hotkeys-red.log` showed the placeholder versus the full frozen page; `rank5-hotkeys-utf16-red.log` showed 2 native rows versus 104 frozen rows with lone-surrogate, empty and missing registered descriptions. GREEN at `52e951b5`: `rank5_hotkeys` 2/2; complete exact frames at widths 40/60/100 plus the 104-row raw-description fixture (`rank5-hotkeys-width-matrix.log`). Final unchanged-output refactor/borrow-fix proof at `c0f58a89`: 2/2 (`rank5-hotkeys-checkpoint.log`). [Checkpoint gates](#rank5-checkpoint). Logs: `/tmp/pi-rust-repin-lossless-interactive/`.

At pin `258073c32`, the Markdown body moved into standalone `hotkeys-help.ts`; Rust already implemented the shared tables in `read_hotkeys_markdown`. Re-pin `e731bb033` adds the effective `app.tool.background` key and `Detach running tool to background` row. Rust now includes the same entry in `read_other_hotkeys`. Current `rank5_hotkeys` passes 2/2, including exact rendered pages at widths 40/60/100 and extension descriptions. Before the re-pin, the full-page differential differed by four rendered rows at width 40.

## Rank5 checkpoint

Parent `d7021cee` merged before gates; native code `c0f58a89`. Workspace/all-target check: 0 errors/0 warnings (`rank5-workspace-final.{jsonl,log}`). Package all-target clippy: 0 errors, 0 changed-hunk warnings; 1710 other warnings remain (`rank5-clippy-final.*`, `rank5-owned-clippy-final.json`). Frozen interactive module plus all three owned oracles pass strict pinned tsgo; Biome 3/3/no fixes; fmt check passes. Inventory PASS686/186679, statuses400 done/19 gap/88 partial/179 todo. Exact commands, revisions and invalidations: `rank5-proof-ledger.md` in the log directory.

Changed-line Rust/TS readability audited manually; analyzer executables unavailable. Hotkey state reads/Markdown assembly are separate from UI mutation; action rows remain explicit static data; no suppressions or fallback paths added. This checkpoint covers the named branches/matrices above, not whole interactive-mode parity. Theme-versus-Extension diagnostic section ordering was the next authorized RED/fix, subsequently completed in the [ordering proof](#diagnostic-section-ordering).

## Assigned tmpdir consumers (2026-10-24)

Frozen clipboard-image.ts:162 and interactive-mode.ts:3842/:7328 call tmpdir/os.tmpdir. Assigned native roots now use `pi_js_compat::node_os::tmpdir` and Node path joining; share keeps its path as JsString until filesystem/argv encoding. Test `tmpdir_clipboard_and_share_consumers_match_frozen_mutable_environment` runs three isolated native consumers with fake platform/gh processes and actual frozen controller/module calls, across TMPDIR, empty TMPDIR+TMP, TEMP and trailing-slash/Unicode cases. Source share captures the export path before intentionally rejecting; native export uses a populated persisted local session. This proves the root boundary only, not the rest of the clipboard/share module. Genuine RED `tmpdir-ui-consumers-red-final.log`: all12 native roots stayed at the inherited before directory while frozen followed each current environment. GREEN at `784a31f2` (parent `f540658b` merged):1/1,12 consumer/environment cases (`tmpdir-ui-consumers-green.log`); clipboard12/12 and share1/1 regressions GREEN. Workspace/all-targets0 errors/0 warnings; package lib+tests clippy0 owned findings/1683 other warnings; strict pinned TS/Biome/fmt PASS; inventory PASS686/186679 statuses403/19/87/177. Manual Rust/TS changed-line readability audit found no additional in-scope issues; source path stays JsString until actual OS encoding. Logs and exact commands/revisions/invalidation ledger: `/tmp/pi-rust-repin-lossless-interactive/tmpdir-ui-proof-ledger.md`. [Contract](../../specs/node-tmpdir.md).

## Live compaction display (2026-10-24, queue7)

[Contract](../../specs/live-compaction-display.md). Frozen :579,:3939–3948,:5083–5107 now has native result/timestamp state and edit consumption. Old-only persisted initial-message rebuild removed from live compaction. Fork/reset/tree-selector success clears the state at frozen :2081,:2191,:6257,:6494. Runtime extension navigation :2091–2112 now preserves cancellation and rebuilds/restores the editor/status on success, clearing both states and dispatching queued flush without awaiting. Removed old-only unconditional cancelled:false/result-drop branch. Frozen result dependency is fixture-supplied for this UI-boundary comparison; native executes real session navigation. Independent async producer interleaving remains under the approved runtime-oddity policy. Actual-source full ANSI/UTF-16 frame RED `live-compaction-red-final.log` shows persisted999-token/31ms output instead of returned123→53/kept21/result32/1250ms. GREEN at77769a19: `live_compaction_`2/2 (five live/edit/navigation/reset cases and two raw get/set rejections), fork-options1/1 (Before/At/switch), compaction-event regressions3/3. Full unmodified ANSI/UTF-16 frames include collapsed/expanded/narrow widths, lone surrogates and two successive edits. Timestamp remains2026-10-24T12:34:56.789Z after advancing the native clock; absent context compaction leaves no cache. Runtime extension cancellation retains the live frame/cache; current-session reset clears it. Selector fork/tree clear wiring is source-audited; extension fork/reset/navigation have runtime proofs. Workspace JSON0 errors/0 warnings; package all-target warning-mode clippy0 owned findings/1693 other warnings; strict pinned tsgo/Biome/fmt PASS; inventoryPASS686/186679 statuses403/19/87/177. Exact commands, revisions and logs: `/tmp/pi-rust-repin-lossless-interactive/live-compaction-proof-ledger.md`. Changed-line manual readability: owned cache plus small result/timestamp orchestration, no alternate path/suppressions, fixture loading separated. Analyzer unavailable. Whole interactive-mode row stays TODO; clipboard module is next, not implied complete.

Queue7 callback boundary: frozen :2091–2112 editor get/set rejections belong to the extension command, not the UI-owner drain. `live_compaction_navigation_returns_original_editor_rejections` reproduces owner escape/drop-response in `live-compaction-rejection-red-genuine.log`; the native navigation response now carries the original CallbackError. Fixture setup failures in earlier red attempts are not parity evidence. No panic/catch-unwind transport.

## Help and startup notices (2026-10-25)

[Contract](../../specs/interactive-help-notices.md). The actual frozen hotkeys/key-display helpers already match default/custom configurations and three shortcut description states; no string/table rewrite is needed. Real handler RED `help-notices-red.log` proves cached-only `/changelog`, an empty last-version treated as an upgrade, and PI_OFFLINE empty-string treated as offline. Native now reads all changelog entries per command, uses the frozen bordered title/Markdown layout, normalizes/reverses entries, and keeps truthiness guards literal. `help-notices-next.log` additionally proves empty cached startup Markdown incorrectly rendered borders; it now renders nothing after setting the once-only flag.

The private injected-fetch comparison exposed the separately approved [User-Agent runtime token](pi-user-agent.md#runtime-gap), not a telemetry defect. The test explicitly validates/replaces only the Node/Bun runtime token with `rust`; all other header bytes, URL/method, settings and full frames stay compared. Native failure and source Promise rejection are both observed without live requests. Real settings, keybinding managers, Markdown/Text/Container components and package/changelog files drive17 cases; full frames are captured at widths25/120. This is group-level proof, not whole-mode acceptance.

Proof at `9819acb69`: `help-notices-next.log` passes all4 help/hotkey/changelog cases; after the empty-notice correction, `help-notices-green.log` passes9 selection/notice +4 telemetry cases. Earlier passing help scope is unchanged by that guard. Together17 actual-source/native cases compare frames at widths25/120 and exact settings/request values outside the approved runtime token. Strict TS/Biome/fmt and required pre-commit -j3 workspace/all-targets0 errors/0 warnings pass (`help-{typecheck,workspace}.*`). Scoped interactive clippy100 existing diagnostics,0 changed-line primary spans (`help-clippy.*`). Native layout and normalization effects use bounded named helpers; no lint suppression/dependency is added. Source inventory remains686/186679 (634 done/25gap/18partial/9todo after parent6b integration). Artifacts: `/tmp/repin-interactive-2-proof/`.

## Name and inventory commands (2026-10-25)

[Contract](../../specs/interactive-display-commands.md). Actual-source/native RED `display-commands-red.log` shows `/name` usage as Error instead of Warning and inventory output as dimmed ad-hoc lists instead of the frozen table. Native now preserves current-name/help, stored-name success, JSON-quoted normalization warnings, repeated removal, and error propagation. It no longer updates terminal titles directly; normal session-info event ownership remains unchanged. Tools/extensions append plain Text using the shared formatter authority rather than coalescing statuses.

The Native agent_session and extensions modules contain separate `ToolInfo` structs (Vec versus optional prompt_guidelines). The UI projects the existing owned fields into the formatter's existing input; neither contract nor algorithm is changed. The source receiver invokes real InteractiveMode/AgentSession/SessionManager methods with a recording event sink and real Text/Container components. Native uses real mode/metadata operations and subscriptions in isolated processes. Full frames, reopened names, events and title writes are compared at widths25/120. This is handler-boundary proof, not whole-mode event routing.

Final behavior at `f80e52736`: `display-final-ui.log` passes2 parents/16 states, each rendered at widths25/120 (names8, populated inventory4, empty-extension inventory4). `display-list-tools.log` passes3 common-pin tests and `display-list-extensions.log` passes4; both include their four frozen inventory cases plus raw UTF-16 API/newline checks. Strict common-pin TS, Biome and fmt pass. Required pre-commit `cargo check -j3 --workspace --all-targets` passes0 errors/0 warnings (`display-workspace.*`), inventory686/186679 unchanged. Scoped tools/interactive clippy227 existing diagnostics, zero changed-line primary spans (`display-clippy.*`). Manual Rust/TS readability audit: normalization/append effects have named bounded helpers, typed setter errors propagate and no new suppressions/dependencies are added. All artifacts are under `/tmp/repin-interactive-2-proof/`. Whole-mode acceptance remains open.

## Transfer commands (2026-10-25)

[Contract](../../specs/interactive-transfer.md). Actual frozen/native `transfer-red.log` reproduces `/export *.jsonl` writing HTML with the wrong success prefix. The handler now delegates lowercase `.jsonl` to the existing JSONL API, otherwise HTML, and retains the frozen Error-versus-unknown rejection policy. The private-process fixture compares full frames, literal JSONL bytes (replayed export clock), file kinds and temporary cleanup. Both sides receive the same explicit 256-color fixture palette. Three passing process parents cover eleven export/copy/share outcomes; no whole-mode acceptance. The resource-display block owned by276 is untouched. Source receivers invoke the actual frozen InteractiveMode and AgentSession methods with real Agent/SessionManager/TUI/Container collaborators; native tests drive real modes in isolated processes. This is handler-boundary proof, not a whole-mode differential.

`transfer-copy-share-red.log` reproduces the stale empty-copy message and missing-gh guidance. DISCREPANCY, preserved literally: Node `spawnSync("gh", ...)` returns status null on ENOENT rather than throwing, so frozen displays the not-logged-in message even when gh is absent. Native now applies the same nonzero/missing-status branch. The actual clipboard fixture uses a private wl-copy executable and waits for its asynchronous input delivery; it never accesses the host clipboard. `transfer-copy-share-next-red.log` additionally proves the unwanted `Failed to copy:` prefix on an ordinary 80KB response with no clipboard utility and the frozen OSC52 size cap. Native now displays the original clipboard Error.message. That run also exposes a real share Esc cancellation RefCell panic; main approved returning the existing abort callback through CancellableLoader and BorderedLoader so SharedBorderedLoader releases both RefCell guards before synchronous invocation. The source handler may now dispose its own loader without a native panic; `transfer-cancel-signal-red.log` then reaches the actual signal boundary: both cancel frames/focus/temp cleanup complete, but only frozen lets the fake gh TERM handler write its termination marker. Native now sends SIGTERM, matching Node ChildProcess.kill(), rather than SIGKILL. The private child is awaited after cancellation; no process is left running.

Final at `e84b50c5a`: `transfer-final-ui.log` passes three parents/eleven actual process cases (JSONL exact bytes with Japanese text/lone high unit; uppercase suffix HTML; actual in-memory export Error; empty/success/failure clipboard; missing/auth/error/success/cancel gh). `transfer-final-bordered.log` and `transfer-final-cancellable.log` pass the existing actual-source component differentials, preserving repeated callbacks and abort-before-callback behavior. `transfer-check.log` is warning-free. Scoped clippy exits0: UI102 existing diagnostics and loader crates60, zero changed-line primary spans. Strict common-pin TS/ES2024 and Biome pass after adding the required Terminal.setProgress no-op at `092fb53a3`; that interface-only fixture edit does not change executed behavior or invalidate the Rust proofs. Logs are under `/tmp/repin-interactive-2-proof/`. Manual changed-line Rust/TS readability audit: I/O/readiness helpers are named, callback guards end before invocation, and no warning suppression/new dependency is added. Pathological/fault/runtime-race cases retain the project gap policy; no extra matrices.

## UTF-8 file decoding (2026-10-26)

| Common-pin source | Contract | Proof |
|---|---|---|
| `interactive-mode.ts:3504`, `readAgentLogPreviewUnchecked` | Small agent logs use `readFileSync(logPath, "utf8")` replacement decoding, like the existing tail path | `ui_tests::coordination_and_relocation::agent_log_preview_replaces_invalid_utf8`; RED `/tmp/utf8-preview-red.log`, GREEN `/tmp/utf8-preview-green.log` |

## e731bb033 goal continuation preview (2026-11-26)

VERIFIED (source diff): `interactive-mode.ts` imports `GENERIC_GOAL_CONTINUATION` and labels a follow-up as `goal` only when the trimmed message equals that constant. The previous short literal now yields `unknown`.

VERIFIED (pinned constant): `supervisor/goal-continuation.ts` defines the value as `Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text.` VERIFIED (preview behavior): the source keeps the first 50 UTF-16 units of the body and adds an ellipsis; the exact Rust preview is `Follow-up from goal: Continue working toward the active goal. Ask quest…`.

VERIFIED (native test): `follow_up_preview_matches_source` passes 1/1 and asserts the exact preview plus the legacy-short-string result. VERIFIED (frozen-source differential): `lossless_preview_tests::followup_slices_raw_units_before_display_encoding` passes 1/1. The oracle extracts the imported constant from `supervisor/goal-continuation.ts`, so the test exercises the pinned value. Logs: `/tmp/pi-rust-repin3/core-modes/goal-follow-up-preview-unit-540353dd0.log` and `/tmp/pi-rust-repin3/core-modes/goal-follow-up-preview-source-differential-a5f791509.log`.

VERIFIED (cross-lane instruction): Rust uses a local `GENERIC_GOAL_CONTINUATION` constant until the goal-extension shared constant merges. VERIFIED (manual readability audit): no changed-line readability issues or warning suppressions. VERIFIED (tooling): `rust-code-analysis-cli` is unavailable; Biome processed 0 files because its config excludes the repository-root `oracle/` path, while the focused differential executes that TypeScript oracle with `tsx`. VERIFIED (source inventory 2026-11-26): 866 rows / 205,667 lines pass with zero mismatches; log `/tmp/pi-rust-repin3/core-modes/source-inventory-goal-preview.log`. Rerun after the remaining coverage changes. UNVERIFIED: the broader interactive-mode row, current Clippy, and parent integration gate remain open.

## Re-pin 293fea626 (RPC/misc lane)
24ea0bc42: accept absent previous multi-agent snapshot, publish current, and refresh selected child footer model when previous model differs. `viewed_child_footer_refreshes_after_store_model_update` verifies the rendered footer changes after the selected child's published model changes. 9e6b9eacd: import pi-ai narration classifier; `signed_thinking_end_refreshes_hidden_public_narration` verifies the rendering transition. Approved Mermaid delta unchanged.

Bug hunt 2026-11-28 (pin 293fea626): the `/resume` selector rename now follows frozen `renameSessionFromSelector` (interactive-mode.ts:5896-5905). For the active session file it calls the live `set_session_name`, and an empty name clears it. Other files still write to the control DB. Before this fix, every path wrote to the control DB and skipped the live session. Proof: `resume_selector_rename_of_the_active_session_updates_the_live_session_like_frozen`.

Bug hunt 2026-11-28: long-running built-ins (/scoped-models, /model, /clone, /new, /compact, /reload, /login <args>) clear the editor before awaiting, so drafts typed meanwhile survive; /new shows "✓ New session started"; the archived /resume loader keeps recent order (no named-first promotion). Proof: `compact_keeps_a_draft_typed_while_compaction_runs_like_frozen`, `new_command_confirms_the_new_session_like_frozen`, `archived_resume_list_keeps_recent_order_without_promoting_names_like_frozen`.

Delta audit 2026-11-29: /cd parses arguments with parseCommandArgs and rejects empty or extra arguments (dcdd7780c); editor replacement, custom dialogs and queued-message restore keep collapsed paste content via getExpandedText (c4d9cc4ef); queued-message refresh re-adds pending bash components (ecd986669); the extension-command name ends at the first whitespace (4bf0a5537). Proof: `cd_rejects_empty_and_extra_arguments_like_frozen`, `restoring_queued_messages_keeps_collapsed_paste_content`, `queued_message_refresh_keeps_pending_bash_output_visible`, `extension_command_name_ends_at_the_first_whitespace_like_frozen`.
- Bug-hunt fix (w30): Bedrock setup dialog completion callback restores the editor slot like frozen `() => this.restoreEditorSlot()`; test `login_selector_opens_frozen_bedrock_setup_dialog` (Escape).
- Bug-hunt fix (w30): `handleClearCommand` stops the loader, clears status, and only appends the notice; the runtime rebind owns chat/resources/diagnostics. Test `new_command_keeps_output_rendered_by_the_session_rebind`.
- Bug-hunt fix (w30): `checkTmuxKeyboardSetup` treats an empty `TMUX` as unset (`!process.env.TMUX`). Test `skips_the_check_when_tmux_is_empty`.
- Bug-hunt fix (w30): `ExpandableText` keeps getters and re-reads them on `setExpanded`, so resource section headers use the live theme. Test `expandable_text_reads_its_getters_on_every_toggle`.
- Bug-hunt fix (w30): replayed user messages add the compacted coordination text to editor history (`textContent`). Test `replayed_question_replies_enter_history_as_displayed`.
- Bug-hunt fix (w34): removed the Rust-only extension/template intercept in submit; unmatched slash text reaches `session.prompt` like frozen, so a template entered while streaming is steered instead of rejected. Summary-edit and child-steer routing apply only to plain text (frozen `routePlainTextSubmission`). Alt+Enter follow-ups clean referenced clipboard temp files like Enter. Tests `streaming_template_submission_is_steered`, `unknown_slash_command_is_not_steered_to_the_selected_agent`, `streaming_follow_up_cleans_clipboard_file_after_agent_settlement`.
- Bug-hunt fix (w39): both tree-navigation paths share `show_tree_navigation_result` (frozen `showTreeNavigationResult`); empty editor text (image-only prompt) keeps the draft. Test `tree_navigation_with_empty_editor_text_keeps_a_whitespace_draft`.
- Bug-hunt fix (w40): extension `setTheme(themeInstance)` goes through the theme controller, which turns off terminal auto-sync. Test `extension_theme_instance_disables_terminal_theme_auto_sync`.
- Bug-hunt fix (w43): `/cd` success status is `Changed working directory to <session cwd>`. Test `cd_reports_the_changed_working_directory_like_frozen`.
- Bug-hunt fix (w49b): `getToolWaitingMessage` renders `Waiting for command... 5s` like frozen interactive-mode.ts:1696; the extra `Elapsed:` label (which belongs only to tool-execution.ts:239) is removed. Tests `thinking_and_tool_waiting_timers_update_the_working_loader` and the live-bash restore test now assert the frozen text.
- Bug-hunt fix (w49b): `setExtensionFooter`/`setDefaultExtensionFooter` dispose the previous footer component (frozen interactive-mode.ts:2014, 2029), so a replaced default footer stops its PR polling. Test `replacing_extension_footers_disposes_the_previous_ones`.
- Bug-hunt fix (w47): extension confirmations use the same tool-output expansion callback as selectors (frozen `showExtensionConfirm` / `showExtensionSelector`). Test `extension_confirm_toggles_tool_output_without_closing`.
- Bug-hunt fix (w47): extension select/confirm/input honor `AbortSignal` before mounting and while open, settle with the cancel value, and remove the listener on close, including covered dialogs. Tests `extension_dialog_signal_already_aborted_resolves_without_showing`, `extension_dialog_signal_cancels_open_and_covered_dialogs`, `extension_dialog_signal_respects_queue_and_settlement_order`.
- Bug-hunt fix (w56): Ctrl+Z sends SIGTSTP with `kill_current_process_group` (frozen `process.kill(0, "SIGTSTP")`); `Pid::from_raw(0)` is `None`, so suspend always failed with `Could not suspend the process group`. Test `ctrl_z_stops_the_foreground_job` (real PTY under a job-control shell).
- Bug-hunt fix (w56): `cancelSelectedAgentTurn` consumes the returned cancellation result: `Cancelled <name>.` for an aborted lifecycle, `Could not cancel <name>: <error>` for a rejected mutation, and refreshes selection widgets (frozen interactive-mode.ts:2990-3000). `CancelMultiAgent` returns the lifecycle or the rejection code. Tests `escape_cancellation_reports_the_returned_child_outcome`, `runtime_callbacks_read_the_replaced_session_at_invocation`.
- Bug-hunt fix (w52): `/scoped-models` change callbacks resolve IDs against the live registry before the footer refresh (frozen `interactive-mode.ts:5487–5504`); `scoped_models_selector_cycles_to_refreshed_model_metadata` verifies Ctrl+P uses the updated model name after a second toggle.
- Gap (w57): after Ctrl+Z and resume, an external `kill -INT` is still ignored. Tokio's SIGINT registration cannot be removed, while frozen interactive-mode.ts:4598-4603 removes its listener on SIGCONT and restores default termination. Restoring `SIG_DFL` needs `sigaction` (unsafe); not ported. Terminal Ctrl+C is unaffected (raw mode key).
- Bug-hunt fix (w52): closing `/resume` restores the editor but drives outstanding selector promises to completion (frozen `session-selector.ts:550–559,864–889`, `interactive-mode.ts:5858–5865`); `closing_resume_does_not_abandon_a_confirmed_deletion` releases a held trash process only after returning to the editor and verifies metadata cleanup.
- Bug-hunt fix (w53): interactive `addMessageToChat` handles `role: "custom"` and selects the renderer and default label by `customType` (0da55c1d3:4104–4110). Test `custom_message_renderers_and_default_labels_use_custom_type`; the lossless renderer fixtures use the real custom-message shape.
- Bug-hunt fix (w58): idle compaction failures say `No compaction was saved; context remains unchanged.` like manual ones (frozen interactive-mode.ts:6536-6539). Test `compaction_labels_match_the_generic_source`.
- Bug-hunt fix (w51): `tool_execution_update` requests a render after updating the pending tool row, including text-only partial results; `text_only_partial_tool_result_requests_render_before_the_next_event` covers terminal output without another event or timer. Deferred-render throttling remains a recorded gap.
- Bug-hunt fix (w52, pin 0da55c1d3): the interactive event loop drives [editor autocomplete](editor.md) at its deadline and on provider readiness, rendering `/` and debounced `@` suggestions and applying single-match Tab completions without further input. Test `interactive_loop_renders_slash_suggestions_and_completes_single_file`.
- Bug-hunt fix (w60): `run` shows `Migrated credentials to auth.json: <providers>` for `InteractiveModeOptions.migrated_providers` (frozen interactive-mode.ts:1127-1129); the option was set by main but never read. Test `interactive_startup_reports_migrated_credentials` (real PTY).
- Bug-hunt fix (w58 #1, pin 0da55c1d3): `openChildAgentView` and `reloadSelectedAgentTranscript` resolve a stale JSONL path to its archive before testing existence; reload updates the watched path and checks trailing newlines only for plain JSONL (frozen `interactive-mode.ts:2615–2643,2734–2775`). `child_transcript_view_resolves_archived_jsonl` checks selection and reload through the original path, without restoring or modifying the archive.
- Bug-hunt fix (w58 #2, pin 0da55c1d3): child selection, reload, and the transcript reader use `SessionManager::open_read_only` instead of the writable open (frozen `interactive-mode.ts:2632–2643,2763–2775`). `child_transcript_view_leaves_legacy_jsonl_unchanged` reproduced a version-2 to version-3 rewrite on inspection; it checks rendered messages and unchanged transcript bytes on opening, reload, and read.
- Bug-hunt fix (w58b #1, pin 0da55c1d3): the queued `subscribeToMultiAgentStore` UI callback also recognizes a mounted terminal child when the store has already cleared selection. It invokes the same return-to-main path as frozen `interactive-mode.ts:2937–2944` (listener runs before terminal selection clearing). `child_view_returns_to_main_on_terminal_update` checks completed, failed, and aborted children while the parent streams: the parent transcript, footer model, and working loader return, and the child view is cleared.
- Bug-hunt fix (w61): `updateEditorBorderColor` uses the session thinking-level border color (`getThinkingBorderColor(level)`) outside bash mode and requests a render (frozen interactive-mode.ts:4658-4666); Rust always used the generic `border` color. Test `editor_border_uses_the_session_thinking_level_color`.

- `submitSelectedAgentSteering` rejection (interactive-mode.ts:3187-3201): the coordinator error is shown unchanged (it already carries `Could not steer <id>: ...`); Rust no longer adds a second display-name prefix. Test: `rejected_child_steering_shows_the_coordinator_error` (finding w65-fatal-errors 1).
- Bug-hunt fix (w61, pin 0da55c1d3:1105–1140, 5267–5296, 5988–5993): after init, resume continuation and the tmux check launch, `run` displays the migration warning, models.json and keybindings.json errors, then model fallback; it starts the Anthropic subscription-auth check before processing control messages (stored OAuth warns immediately; API-key lookup runs asynchronously). Reload shares `show_config_file_errors` at its original point. Tests `native_audit_startup_anthropic_subscription_warning_precedes_control_message`, `native_audit_startup_models_file_error_precedes_keybindings_error`, and `native_audit_keybindings_file_errors_show_on_startup_and_reload` (the latter now drives `run` and asserts restored history precedes the error, retaining its reload/recovery checks).

- `setHiddenThinkingLabel` (interactive-mode.ts:1872-1883): relabels displayed assistant messages and the streaming component, not only later ones. Test: `hidden_thinking_label_relabels_displayed_messages` (finding w65-extension-ctx-ui 1).
- Bug-hunt fix (w110 #1–3, pin `0da55c1d3`): `editor_action` consumes unit-returning actions and preserves boolean results, so declined detach and agent-slot actions continue editor dispatch (`custom-editor.ts:102–118`, `interactive-mode.ts:2504–2507,3073,3103–3114`). The global slot listener ignores Kitty releases before matching (`interactive-mode.ts:2511–2522`). Capture-terminal RED/GREEN logs: `/tmp/pi-rust-fix-keybindings-w110-{red,green}.log`.
