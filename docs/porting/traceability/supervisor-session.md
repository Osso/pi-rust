# Supervisor-session extension traceability

Pinned source: `packages/coding-agent/extensions/supervisor-session/src/` at `258073c32c31095f6c887f64585f3820893aa130`. Contract: [Supervisor-session spec](../../specs/supervisor-session.md). Rust: `crates/pi-coding-agent-extensions/src/bundled_extensions/supervisor_session/`.

## Source-to-Rust map

| Pinned source behavior | Rust mapping | Focused proof |
|---|---|---|
| `isSupervisorSession` matches `settings.supervisor.sessionId` to the active session | `is_supervisor_session` | `other_session_keeps_its_tools_and_does_not_start_the_supervisor_server`; `due_tasks_do_not_poll_outside_the_configured_session` |
| `SUPERVISOR_SESSION_TOOL_NAMES`, `blockSupervisorSessionTool`, and request-only `supervisor_response` | `SUPERVISOR_SESSION_TOOL_NAMES`, `supervisor_tool_gate_result`, registered tool gate | `configured_session_serves_a_request_and_gates_supervisor_response` |
| `before_agent_start` appends request policy only for the configured session | `before_supervisor_agent_start` and registered handler | `request_policy_is_added_only_to_the_configured_session_prompt` |
| Start, recovery, wake, claim, request turn, completion, settle, and stop | `SupervisorSessionServer::{start,serve,serve_available_work,evaluate_request_turn,stop}` | `configured_session_serves_a_request_and_gates_supervisor_response`; `supervisor_mailbox_request_is_ingested_and_served` |
| Approval request interrupts a running chat and resumes it after the request queue drains | `chat_interrupted`, `on_agent_settled`, and `SUPERVISOR_RESUME_MESSAGE_TYPE` | `approval_request_interrupts_chat_and_resumes_after_the_queue_drains` |
| Runtime mailbox ingests request/cancel mail for the configured session and delivers Supervisor mail | `handle_runtime_mailbox` and registered mailbox handler | `supervisor_mailbox_request_is_ingested_and_served`; request/reply storage and relay cases in `supervisor_mail.rs` |
| Escalated question replies wrap each answer and route it as a user answer; TUI cancellation suppresses the reply | `ask_user_after_escalation`, `question_answer_reply` | `question_answer_reply_wraps_each_user_answer`; `escalated_question_opens_tui_panel_and_cancel_sends_no_reply` passes 1/1. The registered extension invokes the TUI custom-panel boundary and sends no answer reply after cancellation. |
| `createInspectSessionTool` selects local inspection or relay inspection by host | `create_inspect_session_tool` | `inspect_session_tool_returns_a_local_session_description`; core bidirectional relay tests in `supervisor_inspect_session.rs`; `inspect_session_tool_dispatches_remote_host_requests_through_the_relay` passes 1/1 and observes the requested host's relay queue before cancellation. |
| `formatSupervisorRequestPrompt` splits instructions, hides `objective`/`userMessages`, and formats request fields | `format_supervisor_request_prompt` | `formats_request_fields_and_hides_private_payload_fields`, `formats_question_options_as_nested_bullets`, and invalid-JSON case |
| `renderSupervisorRequestMessage` renders the summary label and body; non-string content uses the default empty summary | `render_supervisor_request_message` | `renders_the_pinned_message_label_and_summary`; `renders_the_default_label_for_non_text_content` |
| `DueTaskDelivery` polls only when `tasksUrl` exists, delivers follow-up reminders, acknowledges written entries, accepts `409`, releases unwritten reminders at settle, and continues after one acknowledgement fails | `DueTaskDelivery::acknowledge_written` reports each acknowledgement error and continues; `acknowledge` retains only the failed pending entry. Requests use `pi_ai::request::Fetch`. | `due_tasks_are_delivered_and_acknowledged_through_a_local_server`, `stale_due_task_acknowledgement_is_accepted_without_retry_or_error`, `failed_reminder_ack_does_not_block_other_acks_or_due_polls`, `dropped_reminder_is_released_at_settle_and_delivered_again`, `due_tasks_do_not_poll_outside_the_configured_session`, plus local fake-server tests in `due_tasks.rs` |

## Registration and retirement boundary

`supervisor_session` is registered as a first-party extension in source order. The pinned source deletes `packages/coding-agent/src/supervisor/main.ts`; the Rust detached service module, `supervisor` command dispatch, `--supervisor` resident-console mode, and their main-specific tests are retired. `ResidentConsoleService` remains for Architect only. The separate `ResidentRole::Supervisor` and old-session filtering remain because the pinned `resident-session.ts` still recognizes those IDs and directories.

## Proof and limits

Post-merge verification after merging `master` at `cc5a1cb42` passes: session integration 10/10, extension unit tests 9/9, Supervisor core differentials 19/19, Supervisor client tests 10/10, Supervisor mail and inspection tests 15/15, host-relay tests 30/30, and Architect console tests 2/2, 3/3, and 26/26. `cargo check -p pi-coding-agent` passes. The six-case runtime differential is included in the 19 Supervisor core tests; its cancellation case now uses the pinned persisted reply-route API in the local oracle fixture.

The extension has focused Rust behavior tests rather than one full TypeScript extension oracle. Due-task HTTP tests bind a local server and inject the existing Fetch implementation; no live tracker or credentials are used. Extension-level TUI cancellation and remote `inspect_session` dispatch pass their focused tests. The shared ask-question panel and bidirectional relay protocol retain their own test coverage.
