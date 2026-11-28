# Supervisor mail re-pin

Source: `packages/coding-agent/src/supervisor/mail.ts` at `4d836f6c5`; storage dependency: `core/session-control-db/supervisor.ts`.

## API mapping

| Frozen export | Rust mapping |
| --- | --- |
| `STORE_PATH` (exported at the current pin) | `tools/src/supervisor/mail.rs::STORE_PATH`, shared by Supervisor mail and interrupt producers. |
| `sendSupervisorReply`, `sendRemoteSupervisorRequest`, `sendRemoteSupervisorCancel`, `sendSessionInspectionRequest` | `pi-coding-agent-storage::core::supervisor_mail` persists canonical `supervisor-mail` rows; `pi-coding-agent-tools::supervisor::mail` exposes the caller API. |
| `submitSupervisorRequest`, `cancelSubmittedSupervisorRequest` | Local route-aware DB operation or remote mailbox queue in `tools/src/supervisor/mail.rs`; cancellation can carry optional local question answers. |
| `isSessionInspectionRequest`, `answerSessionInspectionRequest`, `describeSession` | Storage mail-ID predicate, inspection-answer queue helper, and local session description; `host_relay_store.rs` commits the inbound cursor before queuing the reply. |
| `inspectRemoteSession` | `tools/src/supervisor/inspect_session.rs` watches the route, sends the request, and handles reply, abort, and 30-second timeout. |
| `ingestSupervisorRequestMail` | Parses relayed request/cancel rows, persists the route, and wakes the local Supervisor in `tools/src/supervisor/mail.rs`. |
| `markSupervisorQuestionAnsweredLocally`, `deliverSupervisorMail`, `watchSupervisorReplies` | Process-local route registry, stale-question handling, mailbox-signal wake and one-second poll in `tools/src/supervisor/mail.rs`. |

## Persisted request dependency

VERIFIED: the pinned `supervisor.ts` stores `replyTo` in `supervisor_requests.reply_to_json` and cancels by `senderSessionId` plus `replyTo.requestId`. At the 258073c32 pin, Rust used `SupervisorReplyRoute` for routing and retained the persisted route as raw `JsValue`, including unknown fields, while permitting route cancellation for pending/claimed requests and completed `question` requests. The e731bb033 re-pin below narrows cancellation to pending, claimed, or escalated requests. The existing schema migration already supplies `reply_to_json`.

VERIFIED: the pinned question response union includes `answer` with exact question keys and `{answer, reason}` values, `escalate`, and `error`. Rust request storage accepts those response kinds. The service parser validates that answers cover the exact payload questions with nonblank answers and reasons.

## Local-answer cancellation envelope (e731bb033)

VERIFIED: the pinned source adds optional `localAnswers` to `supervisor_cancel`. Rust appends this field to the remote envelope and passes it to the local question store as a `local` answer with empty reasons. `supervisor_mail::remote_mail_producer_bodies_match_frozen_source` and `supervisor_mail::request_ingestion_persists_routes_created_by_source_and_native_mail` pass within the `supervisor_mail` module's 7/7 focused tests.

## Frozen-source proof

VERIFIED: current re-pin mail tests pass 9/9 (`/tmp/pi-rust-repin3/cli-ext3/supervisor-mail-final.log`), including the callback pair for inspection answers and targeted session-name lookup with temporary-route cleanup. Session descriptions and bidirectional inspection pass 3/3 (`inspect-session-final.log`). The question-center answer/revision source differential passes 4/4 (`question-center-final.log`).

- `repin_control_requests::supervisor_question_routes_and_cancellation_match_frozen_storage_both_ways` — TypeScript and Rust create/read routed rows; source and native cancellation cover pending and completed-question states; exact route JSON with an unknown nested property is compared.
- `supervisor_mail::remote_mail_producer_bodies_match_frozen_source` — source and native remote request/cancel/reply producers write byte-identical JSON bodies.
- `supervisor_mail::supervisor_interrupt_persistence_matches_frozen_source_bidirectionally` — source and native interrupt producers persist matching message payloads and relay mailbox rows after normalizing random IDs and timestamps.
- `supervisor_mail::request_ingestion_persists_routes_created_by_source_and_native_mail` — each runtime ingests the other's request envelope and cancellation; request ingestion restores the relay host in `replyTo`.
- `supervisor_mail::inspection_mail_and_answer_bodies_match_frozen_source` — inspection request/answer envelopes and the prefix predicate match source.
- `supervisor_mail::session_name_inspection_mail_matches_frozen_source` — `answer_session_inspection_request` forwards both `describe` and `lookup_session_names` callbacks; name-only replies match the frozen relay body and do not read a transcript.
- `supervisor_mail::remote_session_name_lookup_filters_and_cleans_temporary_route` — the remote query includes only requested session IDs, ignores blank/unrequested names, and removes the temporary mailbox listener.
- `supervisor_inspect_session::local_session_descriptions_match_frozen_metadata_and_transcript_rules` — metadata, UTF-16 clipping, transcript-tail formatting, and unreadable-transcript errors compare with the frozen module.
- `supervisor_inspect_session::remote_inspection_crosses_frozen_and_native_relays_in_both_directions` — each runtime sends an inspection request through the other runtime's relay-store import and receives the reply.
- `supervisor_inspect_session::remote_inspection_timeout_and_abort_return_pinned_errors` — the timeout and cancellation paths return their pinned error text.
- `host_relay_store::inbound_expiry_and_inspection_bypass_match_frozen_cursor_and_reply_state` and `host_relay_store::ordinary_remote_mail_queues_the_frozen_not_running_notice` — stale ordinary mail advances the cursor without delivery, stale inspection mail still receives a reply, and offline recipients produce the same notice.
- `supervisor_mail::unclaimed_question_reply_retention_matches_frozen_mail` — unclaimed answers reach the inbox; only an escalation after a local answer is dropped.
- `supervisor_mail::source_and_native_reply_watchers_receive_persisted_mail` — source and native watchers receive messages queued by the other runtime.
- `supervisor_mail::not_running_notice_becomes_the_same_error_reply_in_both_runtimes` — a relay not-running message becomes the same routed error reply.
- `differential_supervisor_service::parsed_responses_match_the_typescript_module` and `question_response_preserves_lone_surrogate_keys_both_ways` — wrapper-without-payload and payload-aware parsing compare with the pinned parser; accepted Rust responses are parsed by the source module, including malformed-list filtering, missing/extra questions, blank answers/reasons, escalation, error, and a lone-surrogate question key. Current prompt-text parity is outside this mail slice.

## Boundaries

VERIFIED: an earlier `--test supervisor` run had five oracle-import failures because the pinned tree has no `packages/coding-agent/src/supervisor/main.ts`. Those detached-main tests are retired; the isolated `supervisor` target retains the current stateless instruction-evaluator proof. `supervisor_session::escalated_question_opens_tui_panel_and_cancel_sends_no_reply` passes 1/1 for the escalation handoff.

VERIFIED: the local description and relay-store inspection/not-running/expiry branches are implemented and their focused tests pass. Rust `response_tool.rs` still lacks the pinned `answer`, `answers`, and `escalate` schema fields; that separate source row is not included here. The caller rows `ask-supervisor` and `ask-questions` remain in the tools lane.
