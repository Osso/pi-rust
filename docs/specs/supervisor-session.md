# Session-bound Supervisor

The `supervisor-session` extension serves Supervisor requests inside the session selected by `supervisor.sessionId`. See [traceability](../porting/traceability/supervisor-session.md) for the pinned source and Rust mapping.

## What it must do

- [x] Start request serving only when the current session ID matches `supervisor.sessionId`; leave other sessions unrestricted.
- [x] Add the Supervisor request policy only to the configured session and restrict its tools to the pinned allow-list.
- [x] Serve durable requests between chat turns, allow `supervisor_response` only during a request turn, and resume a chat interrupted by a pending approval.
- [x] Close the wake socket and stop taking requests on shutdown without waiting for the current evaluation to finish.
- [x] Block chat calls to `supervisor_response` once the request turn settles.
- [x] While a request is open, refuse `end_turn` and name the required `supervisor_response` shape, so that the Supervisor answers in the same turn (`configured_session_serves_a_request_and_gates_supervisor_response`).
- [x] When a request turn ends without an accepted `supervisor_response`, ask once more in the same request before the request fails (`supervisor_rejects_invalid_goal_decisions_and_accepts_retry`).
- [x] For a question request in the hosted Supervisor session, reject invalid `supervisor_response` arguments at the tool gate before the tool executes (live case 60547). The rejection must give the exact question texts from the current request as answer keys and ask for a corrected call in the same turn. Keep the request open for that retry. If the turn ends after a rejected call without a correction, send the missing-response reminder.
- [x] Map each escalated-question answer to the original requester.
- [x] Send escalated questions to the configured TUI panel and suppress the answer reply after cancellation (`escalated_question_opens_tui_panel_and_cancel_sends_no_reply`).
- [x] Open and reopen panels only for recent question rows with `escalated` status; store the user's answer before sending its reply (`reopens_only_persisted_escalated_questions_at_startup`, `user_answer_completes_escalation_and_reaches_the_asking_mailbox`).
- [x] Ingest Supervisor request mail in the configured session and deliver other Supervisor mail through the runtime mailbox handler.
- [x] Register `inspect_session` for local read-only session inspection; an unknown local session returns `No session <id> on host <host>.` (`inspect_session_tool_returns_a_local_session_description`).
- [x] Local inspection (2026-12-12) must retain only the last 30 message objects in file order, not the full transcript. Non-message records do not count. Include signed public narration and omit private thinking. Clip text after 600 UTF-16 units. (2026-12-28) Keep the description within the 10 KiB that the model sees of a tool result: the header with name, cwd and goal stays, the oldest messages are left out, and the heading gives the number of messages shown (`a_long_description_keeps_its_header_and_the_newest_messages`; `supervisor_inspect_session::local_description_*`, `session_inspection::memory_tests`).
- [x] Decode invalid UTF-8 lossily. Parse every nonblank JSONL line, including lines before the tail. A transcript error replaces the message lines with `Transcript unreadable: <error>`; a control DB error still fails the call.
- [x] Register `interrupt_session` to stop a running main-session turn only when the interrupt is from the configured Supervisor; route remote interrupts through the relay and deliver the reason as the next prompt.
- [x] Register `/ask`. Direct mode must resolve one session-ID prefix and preserve the question text. Bare mode must select a target and ask for a question (`ask_command_stores_prefixed_question_and_queues_remote_delivery`, `ask_command_picks_a_local_session_and_reads_the_question`).
- [x] Exclude the current session and configured Supervisor from local targets; include eligible local sessions, running or idle-unloaded managed project mains (`ask_command_of_a_host_session_reaches_a_project_main`) and remote sessions found in stored agent or user questions. Do not store a question after cancelled or blank input (`ask_command_rejects_empty_ambiguous_unknown_and_invalid_targets`, `ask_command_finds_remote_targets_in_stored_user_questions`, `ask_command_does_nothing_when_target_selection_or_input_is_cancelled`).
- [x] Reject a question store configured on another host. Store accepted questions, queue delivery with `answer_user_question` instructions, and report the `u<id>` reference (`ask_command_reports_when_question_store_is_on_a_remote_supervisor`, `ask_command_stores_prefixed_question_and_queues_remote_delivery`).
- [x] Use the global Supervisor ID as the `/ask` mailbox sender, or `pi-questions` if no global ID is set, even in a trusted project.
- [x] A managed project session is described by its own running worker (private `describe_session` worker command), never from the host record, which keeps the directory and goal from before a project move. If it is not running or its worker does not answer, `inspect_session` returns an error that names the session and the reason. The daemon answers only the configured Supervisor. Without a pi server daemon the tool reads only the host database. Over the relay the reply says that a managed session cannot be read from another host. Tests: `file_manager_pilot::the_supervisor_inspects_a_managed_session_live_or_gets_an_error`, `host_relay_store::inspection_tests::a_managed_session_is_not_described_from_the_host_record`.
- [x] Route remote `inspect_session` calls through the relay and propagate cancellation (`inspect_session_tool_dispatches_remote_host_requests_through_the_relay`).
- [x] Render request messages as readable summaries while hiding `objective` and `userMessages` from the display.
- [x] While `supervisor.tasksUrl` is not empty, read due tasks with `/usr/local/bin/lt` (see [lt-watch](lt-watch.md); the address itself is not used), deliver reminders as follow-up turns, acknowledge written reminders, accept a stale acknowledgement (`lt` exit code 3), and release unwritten reminders after a run settles. If one acknowledgement fails, keep only that reminder pending, report the error, and continue other acknowledgements and later due polls.

## How it works

- [Session-bound Supervisor traceability](../porting/traceability/supervisor-session.md)
- [Supervisor request evaluation](supervisor-request-evaluation.md)
- [Supervisor mail and inspection](../porting/traceability/supervisor-mail.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/supervisor_session/mod.rs`: extension registration and lifecycle hooks.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/supervisor_session/ask_command.rs`: `/ask` target selection, question storage, and mailbox enqueue.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/supervisor_session/server.rs`: session-bound request service, tool gate, mailbox handling, and escalation reply mapping.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/supervisor_session/inspect_session_tool.rs`: read-only local and remote inspection tool.
- `crates/pi-coding-agent-storage/src/core/session_inspection.rs`: local metadata lookup and bounded transcript-tail description.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/supervisor_session/interrupt_session_tool.rs`: local and relay-routed Supervisor interrupt tool.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/supervisor_session/request_message.rs`: request prompt summary and renderer.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/supervisor_session/due_tasks.rs`: due-task polling and delivery through `lt`.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/mod.rs` and `crates/pi-coding-agent/src/main_runner/first_party_extensions.rs`: first-party factory registration.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/supervisor_session.rs`, including `/ask` prefix, picker, error, cancellation, store, and mailbox tests; due-task acknowledgement isolation; TUI cancellation; remote inspection dispatch; and interrupt-tool validation/queueing
- `crates/pi-coding-agent/tests/agent_session.rs` (`interrupt` module) and `crates/pi-coding-agent/tests/suite_core_3.rs` (`supervisor_mail` module) for blocked-turn delivery and persistence
- `crates/pi-coding-agent-extensions/src/bundled_extensions/supervisor_session/server.rs` unit tests
- `crates/pi-coding-agent-extensions/src/bundled_extensions/supervisor_session/request_message.rs` unit tests
- `crates/pi-coding-agent-extensions/src/bundled_extensions/supervisor_session/due_tasks.rs` unit tests
- `crates/pi-coding-agent/tests/supervisor_inspect_session.rs` for the shared inspection implementation

## Known gaps (current cycle)

- Memory use still depends on the largest JSONL record and the sizes of the 30 retained messages.

## Out of scope

- A detached Supervisor resident and `supervisor` CLI entrypoint: the pinned source deletes `src/supervisor/main.ts`. The Architect resident console remains.
- Legacy Supervisor session IDs and directories in resident-session filtering: the pinned source still classifies those sessions as resident for listing and cleanup.
- Live tracker calls: due-task tests answer the `lt` calls themselves.
