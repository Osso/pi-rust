# Structured questions

The question tools support local user questions and child-parent question relay.

## What it must do

- [x] Accept optional `images: [{question, mimeType, data}]` with text answers in `answer_question` and `extension_ui_response`. Route live and inbox images to the asking agent without local file paths. Use exact question text and canonical standard base64. Accept up to four PNG, JPEG, GIF or WebP images totaling 4 MiB decoded per dialog. Keep text-only payloads unchanged.

- [x] (2026-12-28, user request) A question and each option accept an optional `image`: the path of a PNG, JPEG, GIF or WebP file of at most 20971520 bytes, absolute, `~/…` or relative to the session `cwd`. The tool checks every file before it asks; a file that a client cannot show returns an error that names it, and nothing is asked. The question request, `list_questions`, question events and result details carry the absolute path, never the picture data: a client reads it with `read_session_file` ([server](server.md)) and the `sessionId` of the question. The terminal shows the path. A child question names its pictures to the parent, which can pass them on (`question_queue::questions_carry_checked_pictures_as_absolute_paths`, `question_relay::a_child_question_names_its_pictures_to_the_parent`).

- [x] Emit queued result details in this order: `blocking`, `queued`, `requestId`, `questions`, `answers`, `cancelled`, then `metadata` when present.
- [x] Reject omitted/nonboolean blocking before UI availability and question validation; options are optional for free text.
- [x] Register child-aware ask_questions and answer_question in tool order.
- [x] Relay child requests to the direct parent with child-scoped request IDs; nonblocking returns queued, blocking cancellation retains the sent request.
- [x] Route parent answers only to active direct children. Close the open question and queue its answer in one control-database transaction, for both local delivery and host relay. A failed write keeps the question open in its original order (`question_relay::a_failed_answer_write_leaves_the_original_questions_open_in_order`). For local children, the blocking call claims only its exact child/request and returns durable-acceptance metadata.
- [x] A remote child outside a managed project relays `ask_questions` to its direct parent, not to the child's user inbox. The parent can run in a managed project or in an ordinary session. The parent sees the same question text as for a local child and answers with `answer_question`. The reply reaches the child's tool call when blocking, or its inbox when nonblocking. A new request fails explicitly if the parent is not running or does not support question relay.
- A managed parent receives the question and its open record together in the private mailbox store. This also applies when the direct parent is a local sub-agent of the managed main. The parent closes the question only after the host confirms durable enqueue. The host keeps the answer ID after relay acknowledgment for the normal mailbox retention period so a retry after a crash does not send it again.
- [x] If the parent's daemon restarts after the parent sees a remote child's blocking question, the parent reattaches without waiting for a local answer. The question stays open, and the existing question in the parent's transcript is sufficient to answer it. The remote child receives that answer and continues (`server_remote::spoke_relink::parent_daemon_restart_reattaches_a_child_with_an_open_question`).
- [x] Restarting the child's daemon while a blocking question is open does not ask it twice. The resumed call waits for the same answer, even if the answer was queued while the daemon was down.
- [x] A blocking question of a main session also stays open when the daemon restarts: it is listed again under the same tool call ID, and the agent gets the answer once (`server_daemon::queued_question_restart::a_blocking_question_keeps_waiting_for_its_answer_after_daemon_restart`). A restart from inside the session (`restart_self`) closes it, and the agent is told to ask again.
- [x] A remote child's `manage_questions` lists its open nonblocking requests. Withdrawing a request relayed to a remote parent returns an explicit error; the parent can still answer it.
- [x] Persist tool-result mailbox receipts before deleting claimed answers; do not append the tool result twice.
- [x] A child question stays open in the control database (`multi_agent_open_questions`) until the parent answers it. When a closed parent reopens, a local child whose blocking question is still open keeps waiting: the reopened parent receives the stored request again (same requestId and text), `answer_question` succeeds, and the child resumes once with the answer as its prompt. A question answered before the close is not sent again, and that child resumes from its saved context (QA r145 EEC O3, user decision 2026-12-11; `agents_core_runtime::question_reopen::reopened_parent_receives_the_open_question_again_and_its_answer_resumes_the_child_once`, `agents_core_runtime::question_reopen::a_question_answered_before_the_close_is_not_delivered_again`, `session_control_db::open_questions::open_questions_work_in_a_control_database_created_without_their_table`).
- [x] Serialize panels per UI through settlement even when agent-core abort drops the blocking caller; recover from panel rejection and enqueue nonblocking answers/cancellation correlated by requestId. An aborted or Supervisor-answered request queued behind another panel settles immediately, while the UI queue remains FIFO.
- [x] A nonblocking question to the user outlives the process that queued it. The session transcript is its only record: its queued tool result holds the request ID and questions, and its answer, cancellation or failure is settled once a transcript entry accepts mailbox message `ask_questions:<requestId>` or that message waits in the mailbox. A Supervisor answer that reached the transcript (`supervisor_response:<session>:main:<requestId>:answer`) also settles it; an escalation does not. When a main session starts (restart, deploy, resume), every queued question without a settlement and without a live delivery in the process is queued again under the same request ID, so it is listed and answerable again and its answer reaches the inbox once. Compaction and branch changes must not hide queued results or receipts. Restore questions in transcript order. An answered question is not asked again. Only questions queued less than 24 hours ago (the mailbox retention window, `MAILBOX_MESSAGE_RETENTION_MS`) are queued again; older ones stay closed without a message to the model (live loss 2026-12-15: questions queued before a pi-server deploy were never shown; cutoff is a user decision 2026-12-15; `server_daemon::queued_question_restart::queued_question_is_listed_and_answerable_after_daemon_restart`, `server_daemon::queued_question_restart::restored_session_reopens_only_questions_queued_within_the_mailbox_retention_window`).
- [x] `manage_questions` lets a main session manage its own open nonblocking questions (request from File Manager, 2026-12-22). `action: "list"` returns each open request ID with its question text, in queue order, also after compaction and restart. `action: "withdraw"` with `requestId` closes the question in every client, cancels its Supervisor request, and sends no inbox message. The tool result in the transcript records the withdrawal, so a restart does not queue the question again. If the user or the Supervisor answered first, the withdrawal fails and the answer is still delivered; an answer that an open RPC dialog already accepted counts as first. An ID of another session, or of a settled question, fails as not open. Local child agents do not have the tool (`question_queue::an_agent_withdraws_a_shown_and_a_waiting_question_without_inbox_mail`, `question_queue::withdrawal_after_the_user_answered_fails_and_the_answer_still_arrives`, `question_queue::an_agent_cannot_list_or_withdraw_a_question_of_another_session`, `server_daemon::queued_question_restart::a_withdrawn_question_leaves_the_user_view_and_stays_closed_after_restart`).
- [x] The Supervisor host keeps one open entry per question, identified by asking session and tool call ID, when a restarted session asks it again. A local nonblocking question resumes an existing escalation as specified in [Ask-questions Supervisor integration](ask-questions-supervisor.md). An answered question never becomes pending again, also when the user answered in the session's own dialog. An answer closes every other open entry of the question at once, a second answer is refused with `already_resolved`, and the session gets the answer once. The Supervisor session closes repeated entries that older versions stored when it starts (live incident 2026-12-24: two copies of one question got two different answers; `supervisor_mail::a_remote_question_asked_again_keeps_its_entry_and_delivers_one_answer`, `supervisor_mail::an_answer_closes_every_other_entry_of_the_question_and_refuses_a_second_answer`, `supervisor_mail::a_question_answered_in_its_own_dialog_does_not_open_again`, `supervisor_mail::closing_repeated_questions_keeps_the_last_entry_of_each_open_question`, `server_daemon::queued_question_restart::an_escalated_question_keeps_one_stored_entry_across_restarts`).
- [x] When an eligible main session has a configured Supervisor, submit a routed, non-expiring question request and race its answer against the local panel. Mark the stored request `inbox: true` only for TUI sessions; an RPC dialog is listed by its dialog ID while it is shown, and by its stored request after a restart drops it (see server.md).
- [x] Keep the first local or Supervisor answer; preserve `answeredBy` and Supervisor reason text; notify on escalation without closing the local panel.
- [x] Close the inline panel on a Supervisor answer or blocking turn abort without waiting for it to render. Leave a covering dialog open.
- [x] A nonblocking Supervisor setup error still returns a queued result. Send the correlated failure to the inbox and show it as an error notification.
- [x] On local answer, cancellation, blocking abort, or panel failure, stop the reply watcher and withdraw the submitted question; nonblocking Supervisor answers use the Supervisor inbox title and are excluded from user-answer readers.
- [x] Support tab navigation, free text, Other, multi-select source-order formatting, cancellation and submission.

- [x] Desktop notification send/close failures log at the frozen catch boundary and do not cancel the question panel. Native notifier/handle boundaries retain `CallbackError`, including arbitrary throws and raw UTF-16.
- [x] Pass the explicit SDK session to ask-questions notifications. Use its trimmed session name, or the cwd basename and first eight session-ID units when the name is empty; do not depend on the runtime provider.

- [x] In RPC mode, use `ExtensionUiContext.questions` when the UI supports it. Forward the original questions with their property order, including options and optional `preview`, plus `blocking` and the tool-call ID. Preserve per-UI FIFO and let user abort or a winning Supervisor answer dismiss the active RPC dialog. Return the frozen unavailable error when the RPC UI does not support questions.

- [x] Preserve the specified registration metadata for child-aware question tools.
- [x] The `question` field description tells the agent to write for a reader who has not seen its work or the code: why it asks, what happens without the change, and the source of any limit (2027-01-01; the user often had to ask for these).
- [x] Normalize single-line field whitespace around CR/LF and truncate the editor label to the panel width. Answer collection follows plain-object string assignment: `__proto__` creates no own answer property.
- [x] Render answers on the call row as results arrive. A retained result component is returned unchanged, including its existing text; incompatible retained call components fail with a TypeError.
- [x] Preserve malformed/unchecked answer payload cast behavior.
- [x] The TUI panel shows control characters in question text, headers, option labels, descriptions and the answer summary as spaces (line feeds in the question body stay); returned answers keep the raw labels (`ask_questions_tool::panel_blanks_control_characters_in_question_text`).

- [x] In a free-text answer or Other, the configured `app.clipboard.pasteImage` key appends `[image N]` and attaches the normalized screenshot; an empty clipboard leaves text unchanged and shows a warning. Keep up to four attachments per answer and discard an unsubmitted Other draft (`blocking_question_screenshot_reaches_tool_content`, `question_paste_without_image_keeps_text_and_reports_warning`, `question_other_limits_screenshots_and_discards_cancelled_draft`; user request 2026-12-09).
- [x] Blocking answers return image content blocks after the answer text, with question labels; Supervisor replies preserve the images (`blocking_question_screenshot_reaches_tool_content`, `supervisor_answer_wins_the_open_panel_and_keeps_answer_metadata`, `escalated_user_screenshot_reaches_asking_tool`; user request 2026-12-09).
- [x] Queued answers carry images through the mailbox into the recipient's user message (`nonblocking_answers_and_cancellation_arrive_via_correlated_inbox`, `queued_question_screenshot_reaches_user_message`, `two_spokes_forward_mail_replies_and_channels_without_echo`; user request 2026-12-09).
- [x] The inline TUI routes pasted Other screenshots to the asking model (`question_other_pastes_screenshot_into_tool_content`; user request 2026-12-09).

## How it works

- [Core traceability](../porting/traceability/ask-questions.md)
- [Relay traceability](../porting/traceability/question-relay-tools.md)
- [Panel traceability](../porting/traceability/ask-questions-panel.md)

## Implementation inventory

- `src/core/tools/ask_questions.rs` — explicit blocking and validation; `ask_questions/queue.rs` — per-UI FIFO and RPC question dialogs; `ask_questions/inbox.rs` — queued inbox delivery; `ask_questions/execution.rs` — question dispatch; `ask_questions/reopen.rs` — queue unsettled nonblocking questions again at session start; `ask_questions/manage.rs` — list and withdraw open nonblocking questions.
- `src/core/tools/ask_questions_panel.rs` — UI-local tabbed panel and first-answer completion.
- `src/core/tools/ask_questions_supervisor.rs` — routed Supervisor question requests and reply handling.
- `src/bundled_extensions/agents_core/question_relay_tools.rs` — parent request and direct-child answer routing; `question_relay_tools/reopen.rs` — re-delivery and answer wait after a parent reopen.
- `../pi-coding-agent-storage/src/core/session_control_db/open_questions.rs` — durable open child questions.
- `src/core/agent_session.rs` — tool-result receipt acceptance and finally release.

Paths above are relative to `crates/pi-coding-agent/`.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/rpc_mode_wire_a.rs::rpc_queued_questions_preserve_request_and_result_bytes`: queued result key order and original question and metadata order.
- `crates/pi-coding-agent/tests/question_relay.rs`
- `crates/pi-coding-agent/tests/server_remote/spoke_relink.rs`: `a_remote_child_gets_its_blocking_answer_and_queued_steering`, `a_remote_child_gets_its_blocking_answer_after_a_spoke_restart`, and `a_remote_child_can_list_its_nonblocking_question_until_the_answer_arrives`.
- `crates/pi-coding-agent/tests/server_daemon/queued_question_restart.rs::queued_question_is_listed_and_answerable_after_daemon_restart`: a queued question is listed again after a daemon restart, its answer reaches the model, and it is not asked again after the next restart.
- `crates/pi-coding-agent/tests/server_daemon/queued_question_restart.rs::restored_session_reopens_only_questions_queued_within_the_mailbox_retention_window`: a restored session lists a fresh queued question from before the compaction cutoff and not one older than 24 hours.
- `crates/pi-coding-agent/tests/ask_questions_tool.rs`
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests.rs::supervisor_answer_closes_visible_and_covered_questions_before_render`
- `crates/pi-coding-agent/tests/question_queue.rs` — RPC answer, FIFO, abort, nonblocking delivery, and Supervisor-win dialog dismissal.
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions_panel.rs` (unit tests)
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions_supervisor.rs` (unit tests)
- `crates/pi-coding-agent/tests/agents_core_runtime.rs::mailbox_registration_includes_question_relay_tools`
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox.rs::question_tool_result_persists_receipt_before_consuming_answer`
- `crates/pi-coding-agent/tests/question_relay.rs::gap_ask_questions_child_registration_metadata`: child-aware labels, prompt metadata, modes and answer schema.
- `crates/pi-coding-agent/tests/ask_questions_tool.rs::gap_ask_questions_single_line_fields_and_proto_answer`: CR/LF whitespace and omitted `__proto__` assignment.
- `crates/pi-coding-agent/tests/ask_questions_tool.rs::gap_ask_questions_editor_label_fits_narrow_panel`: exact narrow editor label and answer.
- `crates/pi-coding-agent/tests/ask_questions_tool.rs::gap_ask_questions_result_updates_call_and_retains_result`: call answers, retained result text and TypeError.
- `crates/pi-coding-agent/tests/question_relay.rs::gap_ask_questions_malformed_and_unchecked_answer_payloads`: malformed stored reply errors, omitted and truthy cancellation, unchecked array answers.

## Known gaps (current cycle)

- The daemon rejects a remote child start in a managed project before launch: managed start requests accept only fresh main sessions. Neither `ask_questions` nor `contact_parent` runs on that path. The launcher also does not pass a parent reference. Enabling the start would require both passing the reference and bridging outbound parent requests and inbound answers between the private mailbox store and the host relay.

- [x] Three independent screenshot mutations (wrong question association at persistence, omitted mailbox sidecar, omitted mailbox user-message images) fail their corresponding regression tests. Sources restored (user request 2026-12-09).

- [x] Five production mutants are killed by behavioral failures; all source restored.
- [x] Lone-surrogate text/details: result text is `JsString` and details are lossless `JsValue` (`lossless_session::question_parser_and_answer_results_keep_raw_units_and_metadata`, `raw_queue_tests::queued_answer_body_keeps_raw_request_question_and_answer_units`); the panel-rendering mismatch is closed. See [panel traceability](../porting/traceability/ask-questions-panel.md#e731bb033-line-formatting-and-editor-label-re-pin). This is not a typed-core exclusion.
- [x] Late-reply 500ms poll and inactive/unavailable/parent-transport failure fixtures pass.

## Out of scope

- `pi control questions` remains text-only. Clients read their own clipboard; the server receives image data, not clipboard paths.

- Generic session labeling for non-question desktop notifications is owned by core-modes; this contract covers the explicit ask-questions session context. Live desktop/control state; every test runs through the mandatory Cargo isolation runner.
- Whole agents runtime parity is not implied by exact registration metadata.
