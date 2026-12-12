# RPC mode

Port the headless JSONL server in frozen `packages/coding-agent/src/modes/rpc/rpc-mode.ts`. [Traceability](../porting/traceability/rpc-mode.md) records exact branch coverage and source discrepancies.

## What it must do

### Commands and input
- [x] Emit command responses and original session events, retain raw UTF-16 values, and use the approved fixed native AssistantMessage order. Existing actual-source command-matrix, raw-id, continuation, compaction-failure and callable-status tests cover their named paths.
- [x] Start stdin reading before the first extension bind. Route `extension_ui_response` lines during startup, queue other lines until binding finishes, and cancel pending dialogs if stdin ends before startup completes.
- [x] `detach_running_tool` returns `{detached: boolean}` and detaches the newest accepting running tool, if one exists.
- [x] RPC input requests include `secret: true` for masked input; omit the field otherwise.
- [x] Forward newly published agent snapshots and wake active `wait_agent` after main-session steering is queued.
- [x] Route RPC `bash` through `user_bash`. Record a handler-supplied result, pass handler-supplied operations to local execution, and do not fall back when a handler throws or returns an invalid result.
- [x] Echo an unknown string command and its error text without losing raw UTF-16 units.
- [x] A login-required failure carries a top-level `loginRequired: {"provider": "<provider id>"}` field (user-approved 2026-12-10): on the failed `prompt` response (and `steer`/`follow_up` when they validate auth the same way) when the missing-auth check fails before the turn starts, and on `message_end` (and `agent_end` when it carries the failed message) when an assistant `stopReason: "error"` message carries a runtime-owned login-required error. For a pool, the provider is the first pool member named by the error. Provider HTTP 401/rejected-token errors and other failures carry no field. Nothing is persisted for this field.
- [x] Dispatch external JSON using literal frozen JsValue semantics; preserve raw ids/types and RPC-local strict equality, truthiness and ToString throws. Retain typed native client APIs.
- [x] Interrupt resubmits queued RPC text and images, including image-only follow-ups, through the session interrupt path.
- [x] `clear_session_name` clears the display name, and a later `get_state` omits `sessionName`.
- [x] `clear_queue` returns and removes queued steering/follow-up text.
- [x] (QA r144 EEA F2) `steer` and `follow_up` reject every slash command that `prompt` would execute, including the internal `/model`, with the `cannot be queued` error. They queue nothing and send no command text to the model (`rpc_mode_wire_b::part_2::rpc_steer_and_follow_up_reject_a_queued_model_command`).
- [x] (QA r144 EEA F4, user decision 2026-12-11) `prompt`, `steer` and `follow_up` with an empty or whitespace-only `message` and no images fail with `Cannot <command>: the message is empty` and change nothing: no model call, no interruption of a streaming reply, nothing queued. A message with images and empty text is valid (`rpc_mode_wire_b::part_2::rpc_prompt_rejects_empty_and_whitespace_messages_without_a_model_call`, `rpc_mode_wire_b::part_2::rpc_whitespace_steer_is_rejected_and_the_streaming_reply_finishes`, `rpc_mode_wire_b::part_2::rpc_empty_follow_up_is_rejected_but_an_image_only_follow_up_queues`).
- [x] (QA r144 EEA F3) `call_tool` without `params` fails with `RPC field call_tool.params requires an object at the typed core boundary`. A non-object `params` fails with `Tool "<name>" arguments must be an object, got: <JSON value>`. The value is never wrapped as `{"value": ...}` (`rpc_mode_wire_b::part_2::rpc_call_tool_rejects_non_object_and_missing_params`).
- [x] `abort` also cancels a running manual or automatic compaction, like Escape in the TUI; a manual `compact` then fails with `Compaction cancelled` and saves nothing, and a threshold compaction ends with an aborted `compaction_end` and no compaction entry (user-approved 2026-12-07; `rpc_mode_wire_b::rpc_abort_cancels_a_running_manual_compaction`, `rpc_mode_wire_b::rpc_abort_cancels_a_running_threshold_compaction`).
- [x] Tree commands filter custom entries, report the branch-summary prompt setting, navigate to an entry, and abort an active branch summary.
- [x] `update_compaction_summary {entryId, summary}` persists plaintext and rebuilds context; returns no data. `get_tree` and `get_entries` already expose `summary` and optional `providerNative`. For a provider-native entry, call `materialize_compaction_summary {entryId}` first; it returns `{summary}` or `{aborted: true}` and does not persist the text. A materialization waits for the model or abort instead of the normal 30-second RPC deadline. `abort_compaction_summary_materialization` cancels the active materialization and returns no data. All three require control attachment (materialization calls the model and can incur cost).
- [x] `get_messages` returns conversation messages and `toolCallStarts`, a map from current-branch tool call IDs to their assistant entry append time in Unix milliseconds.
- [x] With shared controls, list agents, read their transcript messages, and steer by agent id. Without controls, return the frozen unavailable error; unknown agents return the frozen unknown-agent error.
- [x] `get_agent_messages` adds `contextUsage` (`tokens`, `contextWindow`, `percent`, same shape as `get_session_stats`) computed by the child's own live runtime in this process. Omit it when the child has no live runtime here (finished, remote or not yet started) or its model has no context window; never report the parent's usage (`agents::tests::agent_messages_report_context_usage_only_from_a_live_child_runtime`).
- [x] `get_agent_messages` adds `detachableToolCallIds` (string array, oldest registration first) from the live child runtime's detach registry: the tool calls that can move to the background now. Omit it when empty or when the child has no live runtime in this process. Every listed id has its assistant `toolCall` in `messages` and no tool result yet (`agents::tests::agent_messages_advertise_only_the_live_child_s_running_detachable_calls`).
- [x] `get_agent_messages` adds `backgroundJob` (`toolName`, optional `command`, `output`) when the agent snapshot has a "Pyrun output" or "Bash output" file ref in `result.fileRefs`: `toolName` is `pyrun_eval`/`bash` respectively; `command` is the "Pyrun script" file text or `args[1]` of `launch.json` beside the Bash output (`["-c", "<command>"]`), omitted when missing/unreadable or a different shape; `output` is the Bash log text or, for Pyrun, the concatenated `update.text` of `progress`/`console` JSONL records with any `truncation` record's `message` inserted as its own line, capped to the last 64 KiB (char-boundary cut, `[Showing last 65536 bytes]\n` prefix) as in the TUI log preview. `messages` is unchanged (empty for these agents) and agents without such a ref get no `backgroundJob` field (`background_job::tests::*`).
- [x] `detach_agent_tool {agentId, toolCallId}` (both required strings) detaches exactly that running call of a live child in this process and returns success with no data. It never detaches the parent's or another call, and never cancels or reruns. Errors: `Unknown agent: <id>`, `Agent has no live runtime in this session: <id>`, `No active detachable tool call: <toolCallId>` (completed, not detachable, or unknown), `Tool call did not detach: <toolCallId>` (the handle refused, e.g. already detaching) (`agents::tests::detach_agent_tool_detaches_exactly_the_named_live_call`).
- [x] Return active tool descriptions, loaded extension paths/errors, effective keybindings/shortcuts, changelog text, and scoped model records. Set scoped models from string IDs and return the updated records.
- [x] `cycle_model` accepts optional `direction`: `"forward"` (also the default when omitted) selects the next scoped model; `"backward"` selects the previous scoped model. Both wrap at the end of the scope. Reject all other values, including null, with an error naming `direction`.
- [x] Read and set project trust for the current cwd, relocate to a valid cwd, import a valid JSONL session, and reload an idle runtime.
- [x] (user decision 2026-12-11, QA r142 F1) A successful `reload` response has `data.diagnostics`: an array, empty when there are none, of the reloaded skill then prompt-template diagnostics, each `{type, message, path?, collision?}` with `type` `warning`, `error` or `collision` (the loader's resource-diagnostic shape). The same diagnostics also go to stderr as at startup (`print_mode_wire::resource_paths::rpc_reload_returns_and_prints_resource_diagnostics`).
- [x] (QA r144 EEB-3, decided 2026-12-11) After every command, RPC writes the pending settings load and save errors to stderr as `Warning: (<command type>, <scope> settings) <message>`, so a settings change that could not be saved (for example while `settings.json` is invalid) is reported at once, not at the next `reload`. Each error is written once. A normal save writes nothing. Stdout is unchanged (`rpc_mode_wire_b::part_2::rpc_change_while_settings_are_invalid_applies_and_warns_once_without_saving`, `rpc_mode_wire_b::part_2::rpc_settings_change_saved_normally_writes_no_warning`).
- [x] Continue an empty or restored session and return when the run starts. Return successful private-gist viewer URLs from the session-share flow.
- [x] Reject missing, non-string or empty `switch_session.sessionPath` values and paths without a plain or archived transcript. After an accepted RPC or extension command-context switch, automatically continue an interrupted session or one with a pending extension continuation request. Hidden context messages (`display: false`, for example the session-name reminder) that follow the interrupted prompt do not hide the interruption (QA r136 F2; `session_continuation::a_prompt_followed_by_a_hidden_context_message_still_continues`).
- [x] (2026-12-11, QA r147 EEH F2) When RPC opens a session (startup `--session`, restart, `switch_session`, extension switch) that continues, the continuation runs first and mail queued while the session was closed (such as a finished job's notice) is delivered after it. The restored batch adopts the finished job and saves its real result, the model never gets `No result provided` for that call, and stderr gets no `Failed to continue restored session` line. A session that does not continue gets its queued mail at once. Tests: `main_process::restart_batches::rpc_reopen_continues_the_restored_batch_before_the_pending_job_notice`, `main_process::restart_batches::restart_gives_a_finished_background_bash_call_its_job_result`.
- [x] (QA r139 F2) `new_session`, `switch_session`, `fork` and `clone` sent while a turn runs abort that turn first, so the client gets its `agent_end` before the transition. The TUI does the same for `/new`, `/clone`, `/fork`, `/resume`, `/import` and `/tree` and stops its working loader. Transitions started by a tool inside the turn (for example `resume_session`) do not take this path. Tests: `rpc_mode_wire_b::part_2::rpc_session_transitions_end_the_running_turn_first`, `ui_tests::session_commands::clone_during_a_running_turn_ends_the_turn_and_its_working_loader`.
- [x] List session summaries for the current project or all projects, with `path`, `id`, `cwd`, optional `name`, ISO `modified`, `messageCount`, and `firstMessage`.
- [x] Let extension command contexts open the approval-preset and sandbox-profile selectors through RPC select requests; mark current choices, save selected values, and send notifications.
- [x] Match the frozen RPC sandbox-selector theme failure: after a profile update, report `Theme not initialized. Call initTheme() first.` as an error notification.

### Lifecycle
- [x] Take over stdout before extension binding, using the shared output authority.
- [x] After resources load at startup, report each skill and prompt-template diagnostic once on stderr as `Warning: <message>` with its path when present; never emit them on the RPC protocol (only the `reload` response returns them). Emit nothing when there are no diagnostics (`print_mode_wire::rpc_warns_once_for_missing_prompt_template_without_changing_protocol`; user-approved 2026-12-09, QA r88).
- [x] Start RPC even when the session's model cannot be restored. While no model is selected, `get_state` omits `model` and includes a `modelError` string; `prompt` fails with that same error before starting a turn. Selecting a valid model removes `modelError` and permits prompts again.
- [x] Auto-resuming a restored pending turn without a model writes `Failed to continue restored session: <modelError>` to stderr and does not start the turn; it does not report a missing API key (`main_process::rpc_auto_resume_reports_the_unavailable_model`).
- [x] On every rebind, write unreported runtime diagnostics to stderr and subscribe to session and agent events before extension binding. Remove subscriptions from their original owner; preserve unrelated replacement-session observers.
- [x] Rebind each accepted session transition once through the runtime callback; emit replacement-session `session_start` UI requests before the command response.
- [x] Use shared `shutdownSignals()` and `signalExitCode()`: POSIX SIGINT/TERM/HUP exit 130/143/129; Windows uses SIGINT/TERM. The first signal detaches running Bash/Pyrun calls, kills tracked detached children and starts shutdown. A repeated signal exits immediately with its own code.
- [x] Keep the input reader active during startup dialogs. On shutdown, detach input and skip stdout flush after SIGINT/SIGTERM; other shutdown paths flush stdout.
- [x] Start all received command handlers before stdin EOF starts shutdown, including the handler for a final record without a newline. Flush the responses that have been queued without waiting for pending commands to finish.
- [x] Forward the `agent_settled` session event unchanged as one JSONL event with its exact `aborted` value.

### Extension UI
- [x] Evaluate callable statuses immediately with no session override; emit an omitted statusText for undefined, and propagate the original throw. See [status contract](extension-status.md).
- [x] Preserve dialog response/abort/timeout notification order, cancellation precedence and empty-reply defaults; ignore unsupported factories and reject both theme-setter overloads consistently.
- [x] If stdin is already closed, resolve a new extension UI dialog to its default without emitting a request.
- [x] Include current extension footer statuses in `get_state`, including status clearing. Before `reload` or a session rebind, clear every status and emit a clearing `setStatus` for each; extensions that stay loaded set theirs again (`main_process::rpc_reload_clears_the_status_of_an_unloaded_extension`).
- [x] Accept optional shared multi-agent controls and emit `agent_updated` snapshots when the store changes. An unchanged republish (the terminal outbox republishes the terminal snapshot) emits nothing, so each terminal transition appears once (`rpc_agent_store_updates_emit_the_current_snapshot`, QA round 105).
- [x] Use session-level `waitForIdle` for command contexts, including retry backoff and queued continuation work.
- [x] Emit exact fire-and-forget UI requests without retaining editor state; check asynchronous shutdown after command/prompt completion or agent settlement, defer while commands are in flight or the session is streaming, and let an active disposal finish on repeated requests.
- [x] Send `questions` requests with blocking/tool-call options, preserve optional option `preview`, include `review: "supervisor"` if the questions were also posted to the Supervisor, and emit `extension_ui_update` with `review: "escalated"` when the Supervisor escalates while the dialog remains pending. Parse answers and emit `extension_ui_dismiss` when an abort or timeout settles the dialog.
- [x] Emit `working_status` events for `setWorkingMessage` calls, including omission when the message is undefined.
- [x] Shutdown (stdin EOF, `end_worker` on a tool session) aborts every running `call_tool`, so its tool stops its child process instead of keeping the worker and the child alive (live 2026-12-10: a hung `browser-cli` outlived its stopped tool-session worker).

## How it works
- [Source/branch traceability](../porting/traceability/rpc-mode.md)
- [JSONL framing](rpc-jsonl.md)

## Implementation inventory
- `crates/pi-coding-agent/src/modes/rpc/rpc_mode.rs`: RPC lifecycle, command routing, optional multi-agent controls, extension UI and output.
- `crates/pi-coding-agent/src/modes/rpc/rpc_mode/agents.rs`: agent listing, read-only transcript reads, and steering commands.
- `crates/pi-coding-agent/src/modes/rpc/rpc_mode/info.rs`: TUI information, scoped models, session controls, project trust, and session sharing.
- `crates/pi-coding-agent/src/modes/rpc/rpc_mode/selectors.rs`: approval and sandbox selector flows.
- `crates/pi-coding-agent/src/modes/rpc/rpc_mode/sessions.rs`: RPC session listing and summary projection.
- `crates/pi-coding-agent/src/modes/rpc/jsonl.rs`: input framing, serialization authority, and startup-input EOF notification.
- `crates/pi-coding-agent/src/modes/rpc/rpc_mode/input.rs`: startup input queue/dialog routing, RPC Bash routing, literal command ingress, and approved per-field core boundary checks.
- `crates/pi-coding-agent/src/modes/rpc/rpc_types.rs`: RPC command and event wire records, including UI-question and session-state fields.
- `crates/pi-coding-agent-data/src/core/output_guard.rs`: shared takeover/output/backpressure authority.

## Tests asserting this spec
- `crates/pi-coding-agent/tests/rpc_mode_wire_a.rs::rpc_unknown_command_retains_raw_type_and_error_text`: unknown command errors retain raw text.
- `crates/pi-coding-agent/tests/rpc_mode_wire_b.rs::rpc_mode_command_matrix`: command responses and events match the expected native wire frames.
- `crates/pi-coding-agent/tests/rpc_mode_wire_b.rs::rpc_switch_session_restores_the_original_session_and_rebinds_events`: switching restores the session and event routing.
- `crates/pi-coding-agent/tests/rpc_mode_wire_b.rs::rpc_startup_eof_cancels_pending_dialogs_and_shuts_down`: EOF cancels the startup dialog and ends the process.
- `crates/pi-coding-agent/tests/rpc_mode_wire_b.rs::rpc_stdin_eof_stops_the_child_of_a_running_call_tool`: stdin EOF during a `bash` call_tool ends the worker and the tool's child.
- `crates/pi-coding-agent/tests/rpc_mode_wire_a.rs::rpc_interrupt_preserves_queued_images`: interrupt preserves queued images.
- `crates/pi-coding-agent/tests/main_process.rs`: `rpc_replies_to_final_state_query_at_stdin_eof` requires the final state response and exit 0 with and without a trailing newline.
- `crates/pi-coding-agent/src/modes/rpc/rpc_mode.rs`: `rpc_agent_controls_accept_server_steering_and_a_shared_store`, `rpc_agent_store_updates_emit_the_current_snapshot`, `agent_commands_list_transcripts_and_route_steering`, `dialog_after_stdin_eof_returns_default_without_emitting_request`, and dialog behavior tests.
- `crates/pi-coding-agent/tests/agent_session.rs`: `wait_for_idle_spans_retry_backoff_and_queued_continuation` covers the shared session-level wait used by the RPC command context.

## Known gaps (current cycle)
- Approved deep-core/image/return-field representability gaps and runtime timer-warning gap are listed per field in [traceability](../porting/traceability/rpc-mode.md); no silent coercion or drop.
- Rust signal registration remains Unix-only; Windows signal handling is untested.

## Out of scope
- The 2026-10-24 RPC ingress ruling supersedes a blanket typed-command parsing exclusion: apply a simple first-core JS conversion where defined; otherwise reject deep wrong-typed core inputs explicitly and list every affected field as an approved gap in traceability. RPC-local operations remain exact for all JSON values.
- Client/type redesign, unrelated provider behavior and live external services are not part of this module slice.
