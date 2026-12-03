# rpc-mode traceability

## Warm `get_state` message count

**VERIFIED (2026-12-03):** Release `1137c46a0` (master `cfc768046`) reads the length of the agent's message vector under the same lock instead of cloning it. `repin5_rpc_name_reminder_persists_once_per_unnamed_prompt` returned `messageCount` 4, 8 and 11 in both Rust and the pinned TypeScript process. On `agent-server`, isolated release binaries read a synthetic transcript of 256 messages with 16 KiB of text each, ending with a completed assistant reply. Both returned 256 on all 36 calls. Excluding five warmups, median RPC round-trip time was 0.257 ms at `57b57dc2b` and 0.035 ms at `1137c46a0`. This measures `get_state`, not Desktop attach time.

## Queued input image presence (w105)

At `0da55c1d3`, `rpc-mode.ts:450–459` forwards `command.images` as-is for `steer` and `follow_up`. The Rust dispatch now passes `images.as_deref()` without defaulting absent images to an empty slice. `rpc_input_images_preserve_absent_empty_and_populated_extension_input` sends all three values to the frozen and native RPC processes for `prompt`, `steer`, and `follow_up`; it compares the registered hook's output and the RPC responses. The wire format is unchanged.

## Re-pin 293fea626 — server lane

`30241e444` adds `toolCallStarts` to `get_messages` ([trace](rpc-messages.md)). `29a53ec38` detaches all running tools before killing tracked detached children and disposing on the first POSIX shutdown signal. `293fea626` passes optional question review metadata in question UI requests; `rpc_supervisor_question_review_matches_frozen_dialog_wire` compares the exact request and answer flow.

## Re-pin 180e365a9: missing-model RPC startup

`get_state` omits the internal placeholder and includes `modelError` while the runtime has a missing-model restoration reason and the session has no model. A `prompt` fails with that reason after message and streaming-behavior validation and before preflight. Selecting a model clears the observable error; runtime replacement supplies its own reason. See [session state](rpc-session-state.md). The actual-pinned process differential `rpc_missing_transcript_model_error_and_recovery_match_frozen` compares state, rejected prompt, model selection, selected state, and an accepted faux-provider turn; `main_process::rpc_keeps_running_without_a_restorable_model_until_set_model` exercises the real CLI, new-session and switch-session recovery, and the once-only replacement warning. VERIFIED (2026-11-30): full `differential_rpc_mode::rpc_` filter passes 58/58 at the common pin (`/tmp/pi-rust-repin6/session/final-rpc-differential.log`); the missing-model CLI tests pass 3/3 (`final-rpc-print-json-main-process.log`).

## Re-pin 2e79847ce: Supervisor escalation update

`ExtensionUiDialogOptions.escalated` carries the signal that the open question dialog was escalated. `RpcUiContext.questions` emits `{type:"extension_ui_update", id, review:"escalated"}` only while that dialog is pending. `rpc_supervisor_escalation_updates_the_open_dialog_like_frozen` compares the actual pinned TypeScript and Rust process frames, then answers the still-open dialog. VERIFIED (2026-11-30): this regression passes 1/1 within the 58/58 current-pin RPC filter.

## 0da55c1d3 question JSONL order

VERIFIED: `rpc_queued_questions_preserve_frozen_request_and_result_bytes` sends the same `call_tool` input to both processes and compares the dialog request and queued reply as raw JSONL records. It covers header-first and question-first objects, a description-first option, and optional metadata. Only the generated dialog ID is normalized. The baseline differed in both records; the fix forwards the original JSON questions and builds queued details in source order.

## Re-pin 4d836f6c5: multi-agent event API

**VERIFIED (pinned source diff):** `rpc-mode.ts` accepts optional agent controls and subscribes to store updates after session binding, emitting `{type: "agent_updated", agent}` records.

**VERIFIED (Rust mapping):** `run_rpc_mode` accepts `Option<RpcAgentControls>`; the shared store subscription is retained for the mode lifetime and emits the serialized snapshot envelope. The server lane can pass its store and `SteerMultiAgent` callback through this public option.

**VERIFIED (Rust tests):** `rpc_agent_controls_accept_server_steering_and_a_shared_store` and `rpc_agent_store_updates_emit_the_current_snapshot` pass 2/2. Agent listing, transcript reads, steering, and exact no-controls errors are covered in [RPC agent commands](rpc-agents.md).

## Re-pin 4d836f6c5: clear session name and state snapshot

**VERIFIED (pinned source diff):** `rpc-info.ts` adds `clear_session_name`; `rpc-mode.ts` returns current extension statuses in every `get_state` snapshot.

**VERIFIED (Rust tests):** `rpc_clear_session_name_matches_frozen_and_clears_the_state` compares the command and following state response against frozen; it passes 1/1. **VERIFIED (Node v26.11.1 + Rust):** `rpc_extension_state_filters_custom_entries_and_keeps_live_statuses` passes 1/1 and proves both the non-empty status snapshot and clearing.

**VERIFIED (pinned source diff):** `rpc-tree.ts` filters `get_entries` by exact `customType`, adds `branchSummarySkipPrompt` to `get_tree`, and adds `navigate_tree`/`abort_branch_summary`; `rpc-mode.ts` adds `clear_queue` returning the removed steering/follow-up text.

**Native mapping:** `rpc_mode/input.rs` dispatches those tree/queue commands; `rpc_mode.rs` adds the response field. **VERIFIED (Node v26.11.1 + Rust):** `rpc_tree_commands_match_frozen_state_and_navigation` and `rpc_clear_queue_returns_and_removes_queued_messages` pass 1/1 each; the queue test checks exact removal, zero pending messages after abort settlement, and no transcript delivery.

## Re-pin 4d836f6c5: extension question UI and working status

**VERIFIED (pinned source diff):** `rpc-mode.ts` adds `questions` requests with `blocking` and `toolCallId`, converts answer frames to the typed result, emits `extension_ui_dismiss` on abort/timeout, and streams `working_status` for `setWorkingMessage`.

**Native mapping:** `RpcUiContext` sends question requests with optional question-option `preview`, maps answers/cancellation, emits dismiss events from the abort/timeout settlement path, and writes `working_status` records. Its `theme` getter reads the initialized global theme with `try_current_theme`, matching the frozen getter. **VERIFIED (Node v26.11.1 + Rust):** question answer roundtrip/timeout pass 2/2; working-status events pass in `rpc_fire_and_forget_ui_methods_emit_exact_requests_without_editor_state` 1/1; `rpc_noop_surface_and_both_theme_setter_overloads_match_frozen` compares the initialized theme surface 1/1. The built-in tool's RPC dispatch, FIFO, and Supervisor/abort races are covered separately in [ask_questions traceability](ask-questions.md#re-pin-4d836f6c5-rpc-question-ui).

## Re-pin 4d836f6c5: information, session, and selector dispatch

**VERIFIED (pinned source diff):** `rpc-mode.ts` delegates RPC information commands, session listing, and approval/sandbox selectors to the current-pin `rpc-info.ts`, `rpc-sessions.ts`, and `rpc-selectors.ts` modules.

**Native mapping:** `rpc_mode/input.rs` dispatches to the single information-command match in `info.rs`, session listing in `sessions.rs`, and a separate agent-command helper that captures the current session identity/directory. `rpc_command_context_actions` binds both first-party flows in `selectors.rs` to RPC UI dialogs and wraps the extension session-switch callback with restored-session continuation. Module maps: [information commands](rpc-info.md), [session listing](rpc-sessions.md), and [selectors](rpc-selectors.md).

**VERIFIED (Node v26.11.1 + Rust, 2026-11-28):** `differential_rpc_mode::rpc_` passes 53/53 after adding RPC switch validation and automatic continuation of an archived restored transcript through both command ingress and the extension command context. It includes information/session responses, private-gist success, approval persistence, the sandbox theme-error notification with no status frame, and explicit restored-session `continue`.

Historical whole-module checkpoint before the current re-pin deltas: [proof](../rpc-mode-proof.md). Actual frozen/native process29/29 and owned unit/surface/process-oracle9/9 were GREEN at that checkpoint; it is not current-pin acceptance. Approved gaps are enumerated per field below.

## Re-pin e731bb033: closed stdin state

VERIFIED (source diff): `rpc-input.ts` retains `inputEnded` and adds `closed()`, which remains true after stdin EOF and is set before end handling. Rust `StartupInput::is_closed()` exposes the same state; `start()` consults it after replay, and `end()` marks it before resolving startup dialogs. `startup_input_reports_eof_before_and_after_binding` passes 1/1. `rpc_startup_input_routes_dialog_replies_and_queues_commands_until_binding_finishes` and `rpc_startup_eof_cancels_pending_dialogs_and_shuts_down` pass 2/2. Row 23 closes the matching `rpc-mode.ts` consumer; see the re-pin section below.

## Re-pin e731bb033: EOF-aware dialogs and session-level idle

**VERIFIED (pinned source diff, 258073c32→e731bb033):** `rpc-mode.ts:102–104` returns `defaultValue` before allocating a request id or emitting a request when the signal is aborted or `input.closed()`; `:347` uses `session.waitForIdle()` rather than `session.agent.waitForIdle()`.

**VERIFIED (Rust mapping):** `DialogBroker` shares stdin-closed state with `StartupInput`; `create_dialog_promise` returns the dialog default before registering or emitting a request after EOF. The shared `command_context_actions` path invokes `AgentSession::wait_for_idle`.

**VERIFIED (tests):** the focused RPC mode unit set passes 11/11 (`/tmp/pi-rust-repin3/modes/rpc-mode-unit-after-mark-fix.log`); the startup reply/EOF process tests pass 2/2 (`/tmp/pi-rust-repin3/modes/rpc-mode-startup-after-mark-fix.log`). `wait_for_idle_spans_retry_backoff_and_queued_continuation` passes 1/1 (`/tmp/pi-rust-repin3/modes/print-wait-for-idle-final2.log`).

## Native stdin pause boundary (2026-10-24)

Frozen :731–735 detaches input listeners and calls `process.stdin.pause()`. Shared native JSONL detach now disables delivery but preserves/drains the owned transport, matching Node's flowing helper. Tokio stdin has no equivalent cancellation/pause of an already-started blocking read, so OS backpressure while the RPC mode is paused is an explicitly approved Node/libuv runtime-oddity gap (main2026-10-24). Observable records remain exact: detached input never reaches dispatch. No generic pause/backend or new test exclusion was added.

## SIGHUP detach/flush correction (2026-10-24)

After parent4c28cdf4, the requested process matrix passed28/29: the fire-fixture output was unchanged, but native startup SIGHUP occasionally exited0. Root: signal shutdown detached the line reader, which dropped the channel sender; the input loop misclassified that intentional detach as stdin EOF and called shutdown0 while the129 path awaited stdout flush. Frozen :731–738 removes `onInputEnd` before flushing. The native input loop now permits an EOF shutdown only while the input subscription remains attached, and otherwise retains the frozen pending lifetime.

`rpc_sighup_detach_does_not_synthesize_eof_while_stdout_flush_is_blocked` supplies a real512KiB notification and holds both private stdout pipes closed to readers. An extension command emits the notification then signals HUP after normal mode binding. Both reach disposal; frozen stays alive awaiting drain while pre-fix native exits prematurely. After release, the same test requires129 and the complete notification. The first startup-flood draft blocked frozen binding before signal registration and was rejected as an invalid fixture; the command-boundary RED is the accepted reproduction. Focused GREEN and final checkpoint gates remain pending. Logs: `/tmp/pi-rust-repin-lossless-interactive/rpc-mode-blocked-flush-*`.

Historical Q15 correction (2026-10-23) applied to `4f9e6f8a4`: `agent_settled` was absent, and the session subscription serialized the complete original event rather than print-mode shaping. The locked re-pin `258073c32` includes `agent_settled`; Rust's generic RPC subscription forwards its exact `{type, aborted}` payload. `rpc_emits_agent_settled_after_agent_end` passed 1/1 through the frozen/native process harness. The earlier six-case RPC result remains historical.

Common-pin source: `packages/coding-agent/src/modes/rpc/rpc-mode.ts`, [source-lock](../source-lock.json).

Proof: `tests/differential_rpc_mode.rs` drives the real pinned TypeScript `runRpcMode` and the Rust
port through `tests/bin/pi_mode_harness.rs` over stdin/stdout with the faux provider, comparing every
response/event line byte-for-byte after substituting only ids, timestamps, durations, and temp paths. For clone after the unsaved context-only fork, each complete serialized response is asserted against the same literal `Entry ` + that runtime's already captured leaf ID + ` not found` template; generated error subjects are not normalized.
The sequence covers every command the mode implements plus unknown and malformed commands, `bash`,
`export_html`, `fork`, `clone`, `new_session`, and `get_entries` with a `since` cursor. Two further
scenarios cover the extension UI dialog round-trip (tool approval select answered with `Allow once`)
and the restored-session continuation. Six unit tests in `modes/rpc/rpc_mode.rs` cover the extension UI
dialog broker.

| TypeScript source | Observable behavior | Rust mapping and proof |
|---|---|---|
| `takeOverStdout` + `output` | Every response, event, and UI request is one compact JSON line | `RpcState::output` + `serialize_json_line`; every differential line |
| `success` / `error` | `{id, type, command, success, data?, error?}` with `data` omitted when `undefined` | `RpcResponse::success*` / `error`; every differential response |
| `pendingExtensionRequests` + `createDialogPromise` | Register id, emit request, resolve on response/timeout/abort, default on timeout/abort | `DialogBroker` + `create_dialog_promise`/notification-settled broker; unit tests `dialog_resolves_the_parsed_client_response`, `dialog_times_out_to_the_default_value`, `pre_cancelled_dialogs_resolve_without_emitting_a_request`, `cancelled_dialogs_resolve_with_the_default_value`, `unknown_response_ids_are_ignored` |
| `createExtensionUIContext` dialogs (`select`, `confirm`, `input`, `editor`) | Request payloads and response parsing | `RpcUiContext` implementations; dialog unit tests assert the select payload shape; the approval differential answers a real `select` request |
| `notify`, `setStatus`, `setWidget`, `setTitle`, `setEditorText`, `pasteToEditor` | Fire-and-forget requests with a fresh uuid | `RpcUiContext`; request shapes come from `rpc_types` (differentially covered by `rpc_types.rs`) |
| `requestRender`, working/editor/footer/theme/autocomplete/custom no-ops | No output | trait defaults; `set_theme` returns `Theme switching not supported in RPC mode` (unit test) |
| `setRebindSession` + `rebindSession` | Bind UI context, mode `rpc`, control DB path, command-context actions, shutdown handler, `onError`; resubscribe. Accepted transitions rebind once before the command response. The RPC extension `switchSession` callback (:364–367) forwards options and continues the replacement on a non-cancelled switch. | `set_rebind_session`, `rebind_session`, `switch_with_continuation`; differential exercises `fork`/`clone`/`new_session`; `rpc_extension_switch_session_automatically_continues_the_restored_turn` checks the extension command path; `example_rpc_demo::all_rpc_dialogs_lifecycle_and_commands_match_protocol_frames` checks replacement `session_start` UI frames and response order. |
| `registerSignalHandlers` (historical 4f lines390–407) | `SIGTERM` → shutdown143; POSIX `SIGHUP` → shutdown129 | Historical process proof only; the 258073c32 signal set and repeated-signal behavior are recorded in the re-pin section below. |
| `prompt` | Emit the success response from the preflight callback, otherwise the error; never block the input loop | `start_prompt` on the local set; differential prompt response + events |
| `steer`, `follow_up`, `abort`, `interrupt`, `abort_retry`, `abort_bash` | Send-only or queued interrupt. Frozen RPC `interrupt` calls the session method with an empty message, so the session owns queue capture. | `input::dispatch_prompting` passes an empty message to `AgentSession::interrupt` without draining queues first. `differential_rpc_mode::rpc_interrupt_preserves_queued_images_like_frozen` passes 1/1; it checks normalized abort/replacement events, exact user content, images, RPC source, and normalized provider message histories. |
| `new_session`, `switch_session`, `fork`, `clone` | Runtime transition, one callback-driven rebind when accepted, exact data shapes; RPC switch rejects invalid/missing paths, checks the archive-aware transcript path, and continues an interrupted restored session after a non-cancelled switch (`rpc-mode.ts:624–634`) | `dispatch_transition`, `dispatch_switch_session`, runtime rebind, and `resume_interrupted_session`; `rpc_switch_session_rejects_invalid_and_missing_transcripts_without_creating_them`, `rpc_switch_session_automatically_continues_an_interrupted_archived_transcript`, and the settled-session rebind differential |
| `get_state` | Session snapshot in `RpcSessionState` field order | `session_state`; differential |
| `set_model`, `cycle_model`, `get_available_models` | Model runtime snapshot and `Model not found: <provider>/<id>` | `handle_command`; differential |
| `set_thinking_level`, `cycle_thinking_level` | `null` data when cycling is unsupported | `handle_command`; differential |
| `set_steering_mode`, `set_follow_up_mode` | Persisted queue modes | `handle_command`; differential |
| `compact`, `set_auto_compaction`, `set_auto_retry` | Compaction result / settings writes; manual-compaction failures surface as an error response | `handle_command`; differential scenario `rpc_mode_reports_manual_compaction_failures` |
| `bash` :584–589 (historical 4f) | Call `executeBash` directly; no `user_bash` hook | This was the old-pin behavior only. The 258073c32 source adds `runRpcBash`; current behavior is specified and mapped below. |
| `get_session_stats`, `export_html`, `get_entries`, `get_tree`, `get_last_assistant_text`, `get_messages`, `get_commands`, `get_fork_messages`, `set_session_name` | Exact data shapes; `leafId: null` for empty sessions; `text` omitted when absent; `Entry not found: <id>`; `Session name cannot be empty` | `handle_command`; differential |
| `handleInputLine` parse failure | `Failed to parse command: <V8 message>` | `js_json::parse`; differential malformed line |
| `handleInputLine` unknown command | For string tags, echo the raw tag/id and string error subject. Non-string tags fail the JSONL command-shape check before dispatch. | `input::handle_command` and raw wire response; `rpc_unknown_command_retains_raw_type_and_error_text`, raw UTF16 and raw id tests; `rpc_external_non_string_command_types_are_rejected_at_ingress` |
| `extension_ui_response` routing | Resolve the pending request and emit nothing | `route_extension_ui_response`; unit test |
| `shutdownHandler`, `checkShutdownRequested`, `shutdown` | Schedule checks; defer while commands are in flight or the session is streaming; repeated requests do not interrupt active disposal | `shutdown_wake`, `commands_in_flight`, `check_shutdown_requested`, `shutdown`; `rpc_extension_shutdown_request_exits_after_prompt_finishes` proves prompt-completion exit, and `session_delete_process::rpc_delete_closes_pending_child_deletes_transcripts_and_exits_process` proves /delete cleanup before exit |
| Input end (`rpc-input.ts:21–36`, `rpc-mode.ts:795–798`) | Start the handler for every delivered record, including a final record without LF, before EOF starts `shutdown(0)`. EOF does not join pending command handlers. | `dispatch_input_line` polls each handler once before receiving the next record or channel close. Pending handlers continue on the `LocalSet`. `main_process::rpc_replies_to_final_state_query_at_stdin_eof` requires one successful state reply and exit 0 for 20 launches per line ending; pre-fix Rust exited 0 with empty stdout. |
| `consumeResumeContinuationRequest` / `shouldContinueInterruptedSession` | Continue a restored session, logging failures to stderr | `resume_interrupted_session`; differential scenario `rpc_mode_continues_an_interrupted_restored_session`, plus 6 predicate tests in `tests/session_continuation.rs` |

## Fixed while porting

- `CompactionEndEvent.result` serialized as `null` when absent; the source omits `undefined`.
  `result` now skips serialization when `None` (pinned by the compaction differential scenario).
- `should_continue_interrupted_session(&[])` panicked (`..=usize::MAX` slice) in the agent-session
  port; the source returns `false`. Fixed to `..(last_index + 1).max(0)` and pinned by
  `empty_message_list_does_not_continue`; RPC startup on a fresh session exercises it.

## Source discrepancies

- `rpc-types.ts` and `rpc-client.ts` declare and send `get_available_thinking_levels`, but
  `rpc-mode.ts` has no case for it, so the server answers
  `Unknown command: get_available_thinking_levels`. The Rust mode reproduces the response and the
  differential pins it.

## Exclusions and deviations

- Superseded old typed-command parsing exclusion: external server ingress now uses literal JsValue dispatch. The 2026-10-24 per-field conversion/rejection ruling and complete field matrix below govern native core boundaries; client DTOs remain typed.
- Input handlers start in receive order on a `LocalSet` because `export_to_html` holds a non-`Send`
  `Rc` renderer. Only handlers that suspend need a spawned task.
- `get_available_thinking_levels` returning an unknown-command error is a preserved source bug.
- No other source bug found.


## Queue11 lifecycle audit (2026-10-24)

Actual-source/private-process REDs at8622023c plus fixtures: native startup exposed `isStdoutTakenOver=false` instead of true; native `bash` emitted a hook absent in frozen; rebinding removed a replacement session's unrelated observer, whose marker exists in frozen and is absent natively. Corrections use the existing takeover authority, owner-bound subscription IDs, and direct `execute_bash`; the old-only custom-operations RPC test is removed, replaced by source-grounded non-emission proof. `rpc-mode-audit-behavior-red.log`; GREEN3/3 at557de237 in `rpc-mode-audit-three-green.log`. The three first audit cases are GREEN3/3 at557de237 (`rpc-mode-audit-three-green.log`). First-startup-turn signal cases then reproduced a separate native registration race for both TERM/HUP; streams now acquire synchronously, with registration errors propagated instead of silently ignored. Remaining branches are covered by the later audit sections below.

## Additional queue11 error and shutdown boundaries

- Actual-source raw unknown string `odd\\ud800` is echoed in `command` and `error`; native previously silently collapsed it to undefined. `rpc-mode-unknown-raw-behavior-red.log`. Parent cleared `RpcResponse.command: Option<JsString>` and mechanical constructors/callers; command classification retains the raw label. GREEN in final process29/29 and owned module9/9; see current checkpoint proof.
- Repeated TERM during pending real extension disposal: source exits143, native previously hung because the signal receiver awaited the first shutdown. `rpc-mode-repeat-signal-behavior-red.log`. Receivers now remain responsive while shutdown awaits and skip repeated tracked-child cleanup after shutdown starts. Other-kind HUP remains a regression case with the actual frozen default-handler exit129; the draft assumption of OS-status -1 was falsified, not a native bug. GREEN in final process29/29 and owned module9/9; see current checkpoint proof.

## Queue11 callable-status prerequisite (2026-10-24)

Callable prerequisite history: baseline7/7 actual-source process tests GREEN at2235ec7d (rpc-mode-baseline.log). Source :174–181 evaluates a callable status with undefined before emitting setStatus; a throw propagates synchronously to its extension handler. Native now uses the canonical ExtensionStatus/CallbackError carrier. New real-session-start process fixture covers text/undefined/original TypeError with raw UTF16/code; compile-RED recorded before the missing public API was implemented. [Contract](../../specs/extension-status.md). Other command/signal/rebind audit candidates are not claimed fixed by this prerequisite.

## 2026-10-24 external-ingress ruling and field matrix

The parent approved replacing the server's typed command filter with literal `JsValue` dispatch; native client DTOs stay typed. (a) RPC-local property access, strict model/id lookup, truthiness, trim and ToString/ToPrimitive throws are exact. This includes raw `id` echoes, string-only `type` ingress, provider/modelId error subjects, `get_entries.since`, `set_session_name.name` validation/trim, and falsey `new_session.parentSession`. External raw values are not excluded wholesale by the native-core typed-API rule.

(b) First core operations:

| Field | Frozen first use | Native boundary |
|---|---|---|
| `steer.images` | agent-session.ts:3416–3420, `if(images)` before spreading | Falsey values produce no images; truthy image arrays remain exact |
| `follow_up.images` | `_queueFollowUp`, `if(images)` before spreading | Same falsey conversion |
| `export_html.outputPath` | `rpc-mode.ts:616` passes the field unchanged; `export-html/index.ts:281–286` defaults only with `??` and resolves against `sm.getCwd()` | Absent/null use the default; strings, including `""`, reach the core path resolver. Non-null non-string values are explicitly rejected at the native typed boundary (approved error-shape gap). |

(c) Approved per-field gaps under the 2026-10-24 ingress ruling: missing required values and unrepresentable deep core values reject explicitly with `RPC field <field> requires <shape> at the typed core boundary`; they are never coerced or silently dropped. Optional missing properties remain absent. These are boundary gaps, not claims about frozen's failure messages/side effects for those invalid deep inputs.

| Field | Accepted native domain; explicit rejection gap | Frozen core boundary |
|---|---|---|
| `prompt.message` | UTF-16 string | agent-session.ts:3014/3233; command expansion, recovery and prompt pipeline |
| `prompt.images` | Image array, absent | :3064; extension input handlers and prompt content |
| `prompt.streamingBehavior` | `steer`/`followUp`, absent | prompt streaming/queue options |
| `steer.message` | UTF-16 string | :3360; startsWith/expansion/queue |
| `steer.images` | Reject truthy non-image arrays/values | :3416; spread into typed content |
| `follow_up.message` | UTF-16 string | :3393; startsWith/expansion/queue |
| `follow_up.images` | Reject truthy non-image arrays/values | `_queueFollowUp`; spread into typed content |
| `new_session.parentSession` | Truthy UTF-16 string; falsey handled locally | runtime.newSession/session-manager construction |
| `set_thinking_level.level` | Native ThinkingLevel enum | :4230; capability clamp, persistence, publication |
| `set_steering_mode.mode` | `all`/`one-at-a-time` | :4314; store in agent and settings |
| `set_follow_up_mode.mode` | `all`/`one-at-a-time` | :4323; store in agent and settings |
| `compact.customInstructions` | UTF-16 string, absent | :4337; extension hook, compaction, summary instructions |
| `set_auto_compaction.enabled` | Boolean | :5156; stored unchanged by settings |
| `set_auto_retry.enabled` | Boolean | :5791; stored unchanged by settings |
| `bash.command` | UTF-16 string | :5807; shell prefix/execution/history |
| `bash.excludeFromContext` | Boolean, absent | :5841; stored in bash message |
| `export_html.outputPath` | UTF-16 string or absent/null; reject all other non-null types at the native boundary | `rpc-mode.ts:616` passes raw input; `export-html/index.ts:281–286` uses nullish defaulting then `resolvePath(..., sm.getCwd())` |
| `switch_session.sessionPath` | Nonempty UTF-16 string (explicit RPC validation of missing/wrong/empty values) | archive-aware existence check, then runtime.switchSession/restore/path handling |
| `fork.entryId` | UTF-16 string | runtime.fork/session lookup/lifecycle |

Image representability ruling (parent2026-10-24): reject, do not project or drop. `data` is base64 and `mimeType` is opaque; their unpaired-unit rejection follows the scalar approval. A lossless unknown-property carrier is a separate pi-ai item.

| Field | Approved gap (2026-10-24 image representability ruling) |
|---|---|
| `prompt.images[].type` | Reject non-image/non-scalar tag |
| `prompt.images[].data` | Reject non-string or unpaired units explicitly |
| `prompt.images[].mimeType` | Reject non-string or unpaired units explicitly |
| `prompt.images[].<unknown property>` | Exact retention through the shared [ImageContent carrier](../../specs/image-content-properties.md); retired rejection gap |
| `steer.images[].type` | Reject non-image/non-scalar tag |
| `steer.images[].data` | Reject non-string or unpaired units explicitly |
| `steer.images[].mimeType` | Reject non-string or unpaired units explicitly |
| `steer.images[].<unknown property>` | Same shared decoder/carrier; retired unknown-property rejection gap |
| `follow_up.images[].type` | Reject non-image/non-scalar tag |
| `follow_up.images[].data` | Reject non-string or unpaired units explicitly |
| `follow_up.images[].mimeType` | Reject non-string or unpaired units explicitly |
| `follow_up.images[].<unknown property>` | Same shared decoder/carrier; retired unknown-property rejection gap |

Implementation: `rpc_mode/input.rs`; no typed-command fallback remains. Tests: `rpc_external_non_string_command_types_are_rejected_at_ingress`, `rpc_unknown_command_retains_raw_type_and_error_text`, `rpc_external_model_lookup_uses_strict_raw_value_equality`, `rpc_external_local_trim_and_since_use_frozen_js_operations`, `rpc_external_core_boundaries_reject_instead_of_coercing_or_dropping`, and `rpc_external_steer_truthiness_and_export_html_nullish_paths_match_frozen`. Initial RPC-local RED2/2 is `rpc-mode-external-json-red.log`; current-pin targeted results are recorded below.

## Raw extension UI response boundary

`rpc-mode-ui-precedence-red.log`: actual source cancellation wins over coexisting value/confirmed; typed native untagged response parsing chose the other property and returned wrong values. The private broker now carries the complete `JsValue`; routing uses strict generated-string id lookup. Missing selected fields resolve defaults immediately, not a silently ignored response. Native client DTOs are unchanged. GREEN in final process29/29 and owned module9/9; see current checkpoint proof.

`cancelled` uses shared JS truthiness before inspecting the return field (RPC-local exact behavior, not a Boolean conversion of the returned confirmed/value). The following (c) rows are approved by the 2026-10-24 ingress/return-boundary ruling: source returns the raw field unchanged, with no `!!`, equality or String conversion. Unrepresentable return values yield an explicit `Result` error naming the field; they are never silently defaulted.

| Field | Frozen line/operation | Accepted domain / explicit gap |
|---|---|---|
| `select.extension_ui_response.value` | rpc-mode.ts:141, `r.value` unchanged | String or absent; other selected values reject |
| `confirm.extension_ui_response.confirmed` | :146, `r.confirmed` unchanged | Boolean or absent; other selected values reject |
| `input.extension_ui_response.value` | :151, `r.value` unchanged | String or absent; other selected values reject |
| `editor.extension_ui_response.value` | :272, `resolve(response.value)` unchanged | String or absent; other selected values reject |

Proofs: real extension-command round-trip `rpc_ui_responses_apply_cancellation_before_value_and_preserve_raw_text`, `rpc_ui_empty_replies_resolve_missing_field_defaults`; pure return-value coverage `raw_dialog_return_boundaries_reject_unrepresentable_values_explicitly` includes cancellation winning even over unrepresentable values.

## Dialog timer normalization

Source :116–119 schedules a truthy timeout through Node setTimeout. Native now uses shared `node_timers::normalize_timeout_delay` after the frozen truthiness filter; the original numeric request field remains unchanged. Actual-source/private-process overflow2147483648 RED proves source resolves default at1ms while the old native timer never settles within2s (`rpc-mode-timer-overflow-red.log`). GREEN in final process29/29 and owned module9/9; see current checkpoint proof.

Gap (parent2026-10-24, existing Node/V8/libuv runtime-oddity ruling): native omits Node TimeoutOverflowWarning and does not reproduce OS timer precision. The process proof asserts the source warning and native empty stderr separately; no warning filtering, suppression or invented warning subsystem.

## Dialog first-notification settlement

Actual frozen-process oracle `oracle/rpc-dialog-order-oracle.mts` drives real runRpcMode and routes a response/abort synchronously before Promise continuations. The ordered native helper proof reproduced lost response-first values (32 notifications: both Some(answered) and None) in `rpc-mode-dialog-order-red.log`. A biased select is insufficient because abort-first must also win. The broker now removes/sends its one pending slot at response, abort-listener or timer notification; subsequent notifications are ignored. Awaiting only consumes that already chosen result; shared AbortSubscription/timer handles provide cleanup. No new dependency or error-carrier panic is added. GREEN in final process29/29 and owned module9/9; see current checkpoint proof.

## No-op surface and Theme object overload

The actual frozen RPC surface oracle executes ignored widget/header/footer/editor/autocomplete/custom/input factories (they must not run), working/render/tool-expansion no-ops and all synchronous getters. Both source setTheme(string) and setTheme(Theme) return `Theme switching not supported in RPC mode` (:306–310). Native previously inherited `UI not available` for the object overload; actual-source/native RED is `rpc-mode-ui-surface-behavior-red.log`. Both native entry points now use one rejection authority; no broader theme behavior change. GREEN in final process29/29 and owned module9/9; see current checkpoint proof. The first fixture attempt lacked normal entry-point theme initialization; it is not the behavioral RED.

## Shutdown-request discrepancy

| Classification | Frozen behavior | Native/proof |
|---|---|---|
| DISCREPANCY, preserve (parent2026-10-24) | `shutdownRequested` is polled only after input handling (:749–789); an async extension-command ctx.shutdown does not independently wake this check, so another command/EOF is needed | Literal flag/check retained; `rpc_extension_shutdown_request_is_checked_after_the_next_command` asserts the next get_state response and exit0 on both runtimes. Draft immediate-exit expectation failed on source itself (`rpc-mode-extension-shutdown-attribution.log`) and was never acceptance evidence |

`rpc_switch_session_restores_the_original_session_and_rebinds_events` adds a valid persisted-session switch round-trip, asserting restored identity/message count; prior whole-command matrix covers new/fork/clone/error/query/settings paths. Effect-bearing ingress handlers are named `dispatch_*`; manual readability audit uses explicit field boundaries and domain-sized matches, not an opaque DTO conversion pipeline. Rust-code-analysis binary is unavailable on this host; no metric pass is claimed.

## Parallel process-fixture publication

Final process integration first ran29 cases concurrently:19 passed and10 native children failed before RPC startup with missing theme/dark.json. `mode_harness::create_package_dir` reused one length-padded directory and used directory existence as a completeness signal while another test was copying files. The helper now creates a unique PID/atomic-sequence package directory per invocation, completes every theme copy before spawning children, and preserves the exact requested path length for token estimates. No protocol assertion, normalizer, production behavior, or test concurrency is relaxed. `rpc-mode-final-process.log` is the original fixture RED; post-fix integration29/29 GREEN ataf555494 (`rpc-mode-final-process-isolated.log`). Owned lib module9/9 passed at that integration revision.

## Historical intermittent observation timeout (acceptance 2026-10-26)

The one-off frozen RPC observation failure (empty source stderr, before import) is a deadline artifact: 19/20 exact-test runs sharing one CPU (`taskset -c 0`) fail identically at the 20 s deadline, while 40/40 ordinary runs pass. It falls under the accepted scheduling/timing gap category; no product change. Evidence: /tmp/accept-intermittents/REPORT.md.

## Re-pin 258073c32 — current-pin acceptance, 2026-11-25

**VERIFIED (pinned source and stored diffs):** `rpc-input.ts:6–41` starts reading before initial binding, routes startup `extension_ui_response` lines, queues other lines until `start`, and cancels pending dialogs on EOF before startup completes. `rpc-mode.ts:328–345` reports unreported diagnostics to stderr and subscribes before binding; `:382–400` uses shared shutdown signal helpers and exits immediately on a repeated signal; `:598–601` routes Bash through `runRpcBash` (`rpc-bash.ts:6–23`), which records handler results or supplies handler operations to local execution and does not fall back after handler failure.

**VERIFIED (Rust source after this re-pin edit):** `StartupInput` attaches before `rebind_session`, routes dialog responses, queues other lines, cancels pending dialogs at startup EOF, and flushes queued input after binding. RPC rebind now drains diagnostics to stderr and installs session/agent observers before extension binding. `run_rpc_bash` emits `user_bash`, records valid replacement results, passes operations through `execute_bash`, and propagates handler failures. RPC signals now use shared signal names/codes and a second signal exits immediately; SIGINT and SIGTERM skip stdout flush as frozen.

**VERIFIED (actual-source/native process tests on this host):** startup dialog reply/queued command and startup EOF cancellation pass 1/1 each; runtime-diagnostic rebind passes 1/1; Bash result/operations/failure cases pass 5/5; signal cases pass 6/6. The EOF case asserts both processes exit 0, persist a cancelled (`null`) dialog result, and produce matching stderr. The Rust JSONL reader calls `StartupInput::end` after final-line delivery; detach suppresses the EOF callback. Logs: `/tmp/pi-rust-repin2/cli/logs/rpc-startup-dialog-targeted.log`, `rpc-startup-eof-targeted-final.log`, `rpc-diagnostics-targeted.log`, `rpc-bash-targeted.log`, and `rpc-signals-targeted.log`.

**VERIFIED (Node v26.11.1 + Rust):** `differential_rpc_mode::` passes 41/41, including the current-source mode comparison, startup input/EOF, runtime diagnostics, Bash routing, signals, command boundaries, and rebinds (`/tmp/pi-rust-repin2/cli/logs/rpc-mode-differential-final-node-26.11.1.log`). Workspace-wide tests and Clippy remain deferred to integration. The approved Node timer-warning/precision gap remains; Rust signal registration is Unix-only, so Windows signal parity is not claimed.

## Re-pin 293fea626 (RPC lane: 58ecce8b0, 5a1081110, 501de3e46)
`rpc_mode/input.rs` routes `detach_running_tool` through `rpc_detach`. `RpcUiContext::input` emits `secret` only for `Some(true)`; editor uses the same existing cancellation/value parsing. `rebind_session` wakes wait_agent after forwarding the queued-steering event. New pinned/native RPC process tests cover idle/active detachment and ask_secret.

Delta audit 2026-11-29: missing or unknown string values for set_thinking_level.level, set_steering_mode.mode, set_follow_up_mode.mode and prompt.streamingBehavior return the frozen `Invalid …: <value>` errors (533c6510f, e01e3bb16, d0f4e4054); wrong-typed values stay typed-boundary errors (recorded gap). Proof: `rpc_external_core_boundaries_reject_instead_of_coercing_or_dropping` (TS differential).

Discrepancy 2026-11-29 (source defect, Rust kept): if stdin reaches EOF during a startup dialog, a later frozen `editor` request is still emitted and awaited, so startup binding hangs (rpc-mode.ts:274-283; compare the guard at :112). Rust returns `None` for every dialog after stdin closes.
