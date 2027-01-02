# Agent mailbox tools

These model tools send messages to local or remote agents and their parent sessions.

## What it must do

- [x] Register the mailbox tools in the specified order.
- [x] Send body verbatim; do not accept retired model-tool message arguments as a fallback.
- [x] (2026-12-28) `contact_parent`, `send_agent_message` and `steer_agent` resolve a relative `fileRefs` path against the working directory of the caller; the stored message holds the absolute path. Before, the call failed and the agent wrote the whole message again. `agents_core_end_to_end::child_project_mail::relative_file_reference_of_a_child_reaches_the_parent_as_an_absolute_path`.
- [x] Reject blank toHost and remote host without target session. Reject unknown local sessions before producing mailbox rows except for the [managed main route](server.md#managed-project-messages).
- A registered Linux host main can send text to a running managed main with `toAgentId: "main"` and its `toSessionId`. Omit `toHost` and do not attach files. Use the [live managed route](server.md#managed-project-messages) even if the host has an archived pre-move record for the same ID, also while the managed main is down. Success confirms mailbox enqueue, not that the recipient has read the message.
- On Linux, a managed main uses the [daemon over stdio](server.md#managed-project-messages), not `mailbox.sock`. `list_sessions` replaces private rows by session ID with live `mailbox_list` entries, including the caller, same-project siblings, other projects and host mains. Keep private rows absent from the registry unchanged.
- A managed main uses `mailbox_send` for ordinary text with `toAgentId: "main"` and an explicit `toSessionId`, without files. For local delivery, omit `toHost`. A live registry entry takes precedence over a private row that says the recipient is dead.
- [x] A child agent in a daemon worker uses the same route as its main: it shares the main's daemon pipe, and a live target needs no row in the worker's private control DB. The daemon authenticates only the worker, so the recipient sees the message as from the worker's main session (`agent: main`), and replies go to that main. The body stays verbatim; the child's own store records the child as sender (user decision 2026-12-15). `agents_core_end_to_end::child_project_mail::child_of_a_daemon_worker_sends_main_mail_through_the_daemon`.
- [x] A remote child (`--subagent-of`) has no local agent identity. Its `contact_parent` takes the parent from its session header `pi-host://<host>/<owner main>/<parent agent>` and queues a `parent_request` for relay to that host, addressed to the owner main. Files are rejected; a header without such an address fails and queues nothing. The receiving host delivers the request only to that direct parent agent, if it is a live agent under that owner main, also when the owner main is a project worker. It never delivers to the owner main or to another agent. If the parent is gone, it relays a refusal back to the child (user decision 2026-12-15). (2026-12-29) A failed or late delivery to a project worker is not a refusal: the request stays queued for the next delivery. It also stays queued while the managed owner main restarts or is unloaded; the child gets the "Not delivered yet" notice. `agents_core_runtime::part_3::remote_child_contact_parent_queues_a_parent_request_for_its_owner_main_host`, `host_relay_store::remote_parent::*`, `cli::server_worker::tests::worker_requests::project_inbox_*`.
- For another host on the same hub, set `toHost` to the host ID, not a federation address. The daemon checks the exact session ID on the destination host. For an unknown or archived-only session, return `unknown_session` with host and ID instead of queuing. A registered managed main takes precedence over an archived copy. A stopped non-archived session accepts mail. If the link is down, queue for [relay](host-relay.md) and deliver any rejection to the sender’s mailbox after reconnect. Do not retry a failed `mailbox_send`. Success confirms enqueue, not that the recipient has read the message.
- [x] Outside the live managed route, reject messages to archived local sessions with resume guidance and no mailbox writes; ordinary stopped non-archived sessions still queue messages for reopen. `session_coordination_tools::send_agent_message_rejects_archived_local_session_and_queues_stopped_session` (user-approved 2026-12-09, QA r89).
- [x] (2026-12-23) Mail from a main or a sub-agent on another host of the hub reaches a project main through its private mailbox, with or without file references. Before, mail from a sub-agent stayed in the host inbox, and the sender got a false "not running" notice. Test: `server_daemon::project_mail::managed_main_exchanges_mail_over_the_daemon_link`.
- [x] (2026-12-31) The finish notice of a remote job (`remote-job:`) reaches the agent that made the call, also a sub-agent of a managed project. Before, only notices to the project main left the host inbox. Other mail from the host for a sub-agent of a project stays refused. Tests: `server_daemon::project_mail::managed_main_exchanges_mail_over_the_daemon_link`, `project_mailbox::relay::tests::a_sub_agent_of_the_project_gets_only_its_remote_job_notices`.
- [x] Outside the managed route, ordinary daemon workers use `hub_check_mailbox_session` before local enqueue for another host on the same hub. Persist accepted remote messages locally with recipientHost and explicit recipient session/agent; report queued-for-relay.
- [x] Allow a direct main-thread child to address `main`; persist its pending message and enqueue runtime IPC for the parent session, while rejecting nested-child sends to `main`.
- [x] Let an attached agent with no `parentId` contact `main`. Preserve an explicit empty `parentId` as an empty target and validate the persisted parent-request target exactly.
- [x] While a session streams without a delivery checkpoint, a pending steer whose target checkpoint is not `when_waiting` detaches running tools without delivering the steer. A `when_waiting` steer does not trigger detachment; the pending row remains until a valid checkpoint.
- [x] (2026-12-28, reported by Alessio: "a message does not wake up") Ordinary mail, a finished background job and a due schedule move each tool call that already runs for 60 seconds to the background, so that the turn can read them. Younger calls keep running in the foreground; the 30-second mailbox poll moves them when they reach that age. Internal System mail does not count. Test: `agent_session_runtime_mailbox_detach.rs::ordinary_mail_detaches_only_tools_that_run_for_a_minute`.
- [x] (2026-12-23) The model reads accepted mail in transcript order. Acceptance stores mail at once, so mail goes ahead of queued messages that are not stored yet, such as the start-hook messages of a resumed run, and all stored mail goes into the same request, also in `one-at-a-time` mode. Without this, the next restart rebuilt a different order and the provider's prompt cache lost all messages (up to 0.38M tokens written again). Tests: `agent_session_runtime_mailbox::order`.
- [x] Steering an agent, by the user or with `steer_agent`, wakes it at once; the 30 s mailbox poll is only the safety net. A wake or poll also reaches a turn that another message started, and mail that arrives after such a turn's last checkpoint is delivered directly after the turn.
- [x] Each message that the user typed to an agent becomes its own user message with input source `interactive` and exactly the typed text, also when other mail waits with it. Other mail that arrived in a row shares one `extension` message. All of it joins the same run, in order of arrival.
- [x] Reject main/supervisor routing to known local sessions with only child listeners.
- [x] (2027-01-02) `send_agent_message` to an agent of another session fails with the address that works: `toAgentId` “main” with the same `toSessionId`, and the agent named in the text. Before, the error was only `target_not_found`. Test: `agents_core_runtime::part_3::mail_to_an_agent_of_another_session_names_the_main_as_the_address`.
- [x] (2027-01-02) `send_agent_message` to an agent that is neither the parent nor a direct child of the sender fails with the rule and the parent of the target as the way to reach it. Before, the error was only `forbidden_target`. Test: `agents_core_runtime::part_3::mail_to_an_agent_that_is_no_direct_child_names_its_parent`.
- [x] `answer_question` answers only an open question: one the child sent with `ask_questions` under that requestId and that has no answer yet. An unknown or already answered requestId fails with `Could not answer <agentId>: no open question has requestId <requestId>; it is unknown or already answered`, and the child receives nothing (QA r145 EEC F1/F2; `question_relay::answer_question_rejects_a_request_the_child_never_asked`, `question_relay::answer_question_rejects_a_second_answer_without_internal_paths`).
- [x] `send_agent_message` to a direct child that waits in a blocking `ask_questions` fails with `Could not send agent message to <agentId>: agent is waiting on ask_questions requestId <requestId>; use answer_question with agentId "<agentId>" and requestId "<requestId>".` and queues nothing. A blocked child wakes only on `answer_question`, so an ordinary message would wait unread. A nonblocking open question does not block messages (user decision 2026-12-15; `agents_core_runtime::part_3::send_agent_message_rejects_child_blocked_on_ask_questions_and_allows_nonblocking`).

### Drain failures

- [x] A failed automatic mail check during a prompt or after a tool result must not fail the prompt or interrupt the turn. If acceptance fails before steering, leave the mail pending for retry and do not queue it. If a tool already returned the mail, keep its result and receipt together in memory until the write succeeds. Keep the row claimed to prevent redelivery (`question_tool_result_recovers_receipt_after_full_transcript_disk`).
- [ ] When an automatic mail check after a tool result, before the next model call in a restricted session, or after a successful prompt returns an error, report it as an `extension_error` with event `runtime_mailbox`. A wake or poll logs a returned drain error instead.
- [x] An explicit `drain_runtime_coordination()` call must return a drain failure to its caller. A failed delivery before acceptance must leave the mail pending for retry.

### Tool interface

- [x] Expose the exact body/toHost schemas, descriptions and guidelines
- [x] For a successful cross-session `send_agent_message` to `toAgentId: "main"`, return `Sent.` for a local target or `Queued message for relay to <host>.` for a remote target. Do not repeat the supplied session ID in either receipt. A receipt confirms acceptance for enqueue or relay, not delivery or that the recipient read the message. Errors and delivery rules do not change.
- [x] Check for caller-eligible pending runtime messages without claiming them

## How it works

- [Routing traceability](../porting/traceability/session-message-route.md)
- [Runtime mailbox delivery](../porting/traceability/session-control-db.md#runtime-mailbox-delivery)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/mailbox_runtime.rs` — model adapters and source mailbox transport.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/mailbox_runtime/runtime_enqueue.rs` — runtime mailbox enqueue and transport-failure marking; `mailbox_runtime/lifecycle_mirror.rs` — lifecycle notification mirroring.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/session_message_route.rs` — local/remote route validation.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/mailbox_runtime/remote_parent_contact.rs` — remote child `contact_parent`; `crates/pi-coding-agent-storage/src/core/session_control_db/mailbox/remote_parent.rs` — routing a relayed parent request to the direct parent.
- `crates/pi-coding-agent-storage/src/core/multi_agent_store.rs` — persisted direct mailbox messages, including the main-parent target exception.
- `crates/pi-coding-agent-storage/src/core/session_control_db/mailbox/claims.rs` — runtime mailbox eligibility, claims, and claim recovery.
- `crates/pi-coding-agent-storage/src/core/session_control_db/mailbox/delivery.rs` — runtime mailbox reads and delivery acknowledgements.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_delivery.rs::failed_mail_receipt_does_not_steer_or_interrupt_a_tool_turn` — the prompt succeeds, the mail stays pending without steering, and a later drain delivers it.
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_delivery.rs::mailbox_interceptor_failure_releases_unaccepted_claim` — an explicit drain returns the error and leaves the mail pending.
- `tests/question_relay.rs::mailbox_body_and_remote_host_are_literal_and_unknown_local_sessions_are_rejected`
- `crates/pi-coding-agent/tests/agents_core_runtime.rs::mailbox_registration_includes_question_relay_tools`
- `crates/pi-coding-agent/tests/agents_core_runtime.rs::attached_parent_contact_uses_runtime_parent_identity_not_legacy_header`
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_detach.rs::pending_steer_detaches_running_tools_without_delivering_before_a_checkpoint`
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_detach.rs::when_waiting_steer_does_not_detach_tools_during_streaming`
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_user_steering.rs::{steering_wakes_an_idle_child_before_its_next_poll,message_reaches_a_turn_that_another_message_started,user_messages_stay_separate_from_each_other_and_from_other_mail}`
- `crates/pi-coding-agent/tests/agents_core_runtime.rs::main_route_rejects_attached_child_session_and_keeps_direct_child_delivery` — tool-level child-only rejection for `main` and `supervisor`; nothing is queued.
- `crates/pi-coding-agent/tests/agents_core_runtime.rs::mailbox_registration_includes_question_relay_tools`: exact registered descriptions, guidelines, body and target schemas.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_agent_mailbox_pending_probe_does_not_claim_rows`: eligible and ineligible messages, caller scope, unchanged pending statuses and claim fields.

## Known gaps (current cycle)

None.

## Out of scope

- See [Host relay](host-relay.md) for cross-host transfer and receipt.
