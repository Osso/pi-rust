# Structured questions

Frozen `core/tools/ask-questions.ts`, `ask-questions-panel.ts`, and `extensions/agents-core/src/question-relay-tools.ts` at `4f9e6f8a4` govern user questions and child-parent question relay.

## What it must do

- [x] Reject omitted/nonboolean blocking before UI availability and question validation; options are optional for free text.
- [x] Register child-aware ask_questions and answer_question with exact frozen metadata and tool order (12 tools).
- [x] Relay child requests to the direct parent with child-scoped request IDs; nonblocking returns queued, blocking cancellation retains the sent request.
- [x] Route parent answers only to active direct children in the same persisted control store; blocking claims only its exact child/request and returns durable-acceptance metadata.
- [x] Persist tool-result mailbox receipts before deleting claimed answers; do not append the tool result twice.
- [x] Serialize panels per UI through settlement even when agent-core abort drops the blocking caller; recover from panel rejection and enqueue nonblocking answers/cancellation correlated by requestId. An aborted or Supervisor-answered request queued behind another panel settles immediately, while the UI queue remains FIFO.
- [x] When an eligible main session has a configured Supervisor, submit a routed, non-expiring question request and race its answer against the local panel. Mark the stored request `inbox: true` only for TUI sessions; an RPC dialog is listed by its dialog ID.
- [x] Keep the first local or Supervisor answer; preserve `answeredBy` and Supervisor reason text; notify on escalation without closing the local panel.
- [x] Close the inline panel on a Supervisor answer or blocking turn abort without waiting for it to render. Leave a covering dialog open.
- [x] A nonblocking Supervisor setup error still returns a queued result. Send the correlated failure to the inbox and show it as an error notification.
- [x] On local answer, cancellation, blocking abort, or panel failure, stop the reply watcher and withdraw the submitted question; nonblocking Supervisor answers use the Supervisor inbox title and are excluded from user-answer readers.
- [x] Match frozen tab navigation, free text, Other, multi-select source-order formatting, partial cancellation, submission, and rendering. Normalize single-line field whitespace around CR/LF and truncate the editor label to the panel width. Answer collection follows plain-object string assignment: `__proto__` creates no own answer property.

- [x] Desktop notification send/close failures log at the frozen catch boundary and do not cancel the question panel. Native notifier/handle boundaries retain `CallbackError`, including arbitrary throws and raw UTF-16.
- [x] Pass the explicit SDK session to ask-questions notifications. Use its trimmed session name, or the cwd basename and first eight session-ID units when the name is empty; do not depend on the runtime provider.

- [x] Render answers on the call row as results arrive. A retained result component is returned unchanged, including its existing text; incompatible retained call components fail with the frozen TypeError.
- [x] In RPC mode, use `ExtensionUiContext.questions` when the UI supports it. Forward the original questions with their property order, including options and optional `preview`, plus `blocking` and the tool-call ID. Preserve per-UI FIFO and let user abort or a winning Supervisor answer dismiss the active RPC dialog. Return the frozen unavailable error when the RPC UI does not support questions.
- [x] Emit queued result details in this order: `blocking`, `queued`, `requestId`, `questions`, `answers`, `cancelled`, then `metadata` when present.

## How it works

- [Core traceability](../porting/traceability/ask-questions.md)
- [Relay traceability](../porting/traceability/question-relay-tools.md)
- [Panel traceability](../porting/traceability/ask-questions-panel.md)

## Implementation inventory

- `src/core/tools/ask_questions.rs` — explicit blocking, validation, per-UI FIFO, queued inbox delivery, and RPC question dispatch.
- `src/core/tools/ask_questions_panel.rs` — UI-local tabbed panel and first-answer completion.
- `src/core/tools/ask_questions_supervisor.rs` — routed Supervisor question requests and reply handling.
- `src/bundled_extensions/agents_core/question_relay_tools.rs` — parent request and direct-child answer routing.
- `src/core/agent_session.rs` — tool-result receipt acceptance and finally release.

Paths above are relative to `crates/pi-coding-agent/`.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/question_relay.rs`
- `crates/pi-coding-agent/tests/ask_questions_tool.rs`
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs::supervisor_answer_closes_visible_and_covered_questions_before_render`
- `crates/pi-coding-agent/tests/differential_rpc_mode.rs::rpc_queued_questions_preserve_frozen_request_and_result_bytes`
- `crates/pi-coding-agent/tests/differential_question_queue.rs` — RPC answer, FIFO, abort, nonblocking delivery, and Supervisor-win dialog dismissal.
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions_panel.rs` (unit tests)
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions_supervisor.rs` (unit tests)
- `crates/pi-coding-agent/tests/differential_agents_core_deterministic.rs::registration_metadata_matches_the_pinned_typescript_registration`
- `crates/pi-coding-agent/tests/differential_session_tools.rs::ask_questions_tool_differential`
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox.rs::question_tool_result_persists_receipt_before_consuming_answer`

## Known gaps (current cycle)

- [x] Five production mutants are killed by behavioral failures; all source restored.
- [x] Lone-surrogate text/details: result text is `JsString` and details are lossless `JsValue` (`lossless_session::question_parser_and_answer_results_keep_raw_units_and_metadata`, `raw_queue_tests::queued_answer_body_keeps_raw_request_question_and_answer_units`); the panel-rendering mismatch is closed. See [panel traceability](../porting/traceability/ask-questions-panel.md#e731bb033-line-formatting-and-editor-label-re-pin). This is not a typed-core exclusion.
- [x] Six exact frozen malformed/unchecked answer payload cases pass, retaining source cast behavior.
- [x] Late-reply 500ms poll and inactive/unavailable/parent-transport failure fixtures pass.

## Out of scope

- Generic session labeling for non-question desktop notifications is owned by core-modes; this contract covers the explicit ask-questions session context. Live desktop/control state; every test runs through the mandatory Cargo isolation runner.
- Whole agents runtime parity is not implied by exact registration metadata.
