# Agents-core runtime

The agents-core runtime manages child-agent construction, admission, recovery, coordination, and lifecycle. See the [module trace](../porting/traceability/agents-core.md).

## What it must do

### Session construction

- [ ] Read legacy agent records with `worktree` metadata. Omit that field from new records and snapshots without dropping unrelated metadata.

- [x] Child and attached factories forward the parent model registry and configured model, effort, context and extension factories. Goal extensions are excluded.
- [x] Local sub-agent tools follow their main session's computer use flag. See [Computer use](computer-use.md).
- [x] Restricted ordinary child profiles retain `ask_questions`, `contact_parent`, `send_agent_message`, `end_turn`, and `spawn_agent`; read-only consultations have their own tool limit. Child sessions exclude `rename_agent`, `set_session_name`, `change_working_directory`, and supervisor-only tools. The [foreman](foreman.md) also retains `answer_question`.
- [x] Spawned and attached child sessions register `search_parent_session_history` for direct-parent history. It follows `end_turn`, precedes optional browser `read`, and precedes conditional `end_design`.
- [x] A child profile with nonempty `implementAs` receives `end_design` after the other child tools. Its closed handoff schema and metadata match the source; success switches to the exact implementation model and configured effort from the next request, while a repeat call fails with the pinned message.
- [x] Missing profile models, unresolved model references, and targets without configured API keys return the pinned error text.

- [x] Spawned and attached browser agents in managed projects can read the mounted `skills` directory under the Pi agent directory. Ordinary browser agents use the supplied configuration root or the startup `~/AgentConfig` snapshot. Reads outside the canonical root fail. The default browser profile does not include `pyrun_eval`.
- [x] Attached factories restore archived transcripts, validate their session identity and cwd, bind extensions, and leave settings creation to SDK. They do not apply a separate permission override.
- [x] Child settings inherit the parent's project-trust decision for the same cwd. For another cwd, use the stored trust decision; if unknown, trust only when that cwd has no trust-requiring project resources.

### Admission and recovery

- [x] The `spawn_agent` tool describes [foremen](foreman.md), ordinary child consultation limits and main-session context and type defaults. The foreman is the only child profile allowed to call `agents.spawn` over the Pyrun bridge. The child restrictions on `agents.attachSession` and `agents.wait` still apply.
- [x] The `attach_session_agent` schema includes the specified descriptions for its `name`, `path`, and `sessionId` parameters.
- [x] Explicit unknown profiles fail with frozen guidance before persistence admission. Child model metadata uses the configured or parent model and model-clamped configured effort, defaulting to medium independently of parent effort.
- [x] A profile with an `acp` key runs an external program instead of a Pi session: [ACP agents](acp-agent.md).
- [x] A local `spawn_agent` whose profile names a model that the registry does not have fails with `spawn_agent: model <reference> from agent profile <type> was not found` (an error result) and creates no agent or session. It does not use the parent model (QA r145 EEC O1, user decision 2026-12-11; `agents_core_runtime::profile_model::spawn_agent_fails_when_the_profile_model_is_not_registered`).
- [x] 2026-12-11 (incident, aso session 01a2620a): a non-reload shutdown of the main runtime (quit, resume, or the `Resume` teardown of a working-directory change) releases the runtime owner rows that this process holds for the session's agents after it aborts their runtimes, so recovery in the same process dispatches every unfinished agent again, nested consultations owned by a child's session included. If relocation has moved the control rows, release them at the session's new path (aso `01a1c6f8`, 2026-12-29). When replacing a session in the same process, wait for the old child dispatches to finish cleanup before recovery can reopen their transcripts or reuse their agent IDs. Process exit must not wait for resumable calls. Proof: `agents_core_runtime::relocation_recovery::relocation_ends_the_old_dispatch_before_recovery_replaces_it`. Rows stay for other runtimes and for unfinished agents that recovery settles from the dead owner row (cancelling, or no transcript path and no remote host). A recovery or attach acquisition that fails is logged to stderr with the agent ID and error code; it is not skipped silently. Proof: `agents_core_runtime::relocation_recovery::relocation_recovers_a_nested_consultation_owned_by_the_child_session`, `pi-coding-agent-storage` `shutdown_releases_the_closing_runtime_owners_that_recovery_can_acquire_again`.
- [x] Attach-by-path restores archives, rejects missing transcripts without creating a file, and reads display names from control DB metadata. Parentless attachments use on-request permission.
- [x] Agent display names are single-line: `spawn_agent` and `attach_session_agent` refuse an explicit `displayName` with control or line separator characters (the `rename_agent` rule) and create no agent; a saved session name used by attach shows those characters as spaces. The session keeps its identity and stored name (Supervisor-approved 2026-12-07; `agents_core_runtime::spawn_rejects_a_display_name_with_control_characters`, `agents_core_session_factories::attach_blanks_control_characters_in_a_saved_session_name`).
- [x] `attach_session_agent` refuses an `agentType` with control or line separator characters and creates no agent, so the `/agents` switcher cannot print terminal sequences from it; `spawn_agent` already accepts only configured profile keys (Supervisor-approved 2026-12-08; `agents_core_session_factories::attach_blanks_control_characters_in_a_saved_session_name`).
- [x] Session-ID attachment searches active metadata and default/configured session directories; exact IDs beat prefixes, and ambiguous prefixes are rejected.
- [x] Ignore indexed sessions whose transcript is missing. For path and ID attachment, prefer the nonempty current cwd from control metadata over the original transcript-header cwd.
- [x] Attached agents use the session's stored model and thinking level when present. If a recorded model is unavailable, fail with `Recorded session model is unavailable: <provider>/<model>`; without recorded model metadata, use the profile model and parent model fallback.
- [x] 2026-12-12 (Supervisor decision, `ba8f42482`): before prompting a recovered local child, reconnect only to [matching original foreground Pyrun durable launches](pyrun-evaluation.md#detached-evaluation). An open blocking question still waits for the parent's answer first. Record each recovered tool result before the next model request. Keep the child reachable during recovery. A mailbox wake must not start a competing turn; deliver queued steering after the foreground calls settle. Do not rerun Pyrun or execute other unanswered calls to reconstruct the batch. Manual attachments and remote workers retain their existing behavior.
- [x] 2026-12-12 (approved decision): Before a locally spawned child can run, persist its original assignment under that child's identity. This applies to both fresh and inherited context. Keep assignments separate for siblings and never use an assignment from another child or session. Keep the child's configured profile and the spawn limits for that profile.
- [x] On recovery, if the child's own initial user task is not saved, restore the original assignment as that task once. If the task is already saved, do not add it again. Inherited user messages do not count as the child's initial task.
- [x] 2026-12-24: if compaction removed the child's assignment from its loaded context, recovery finds it in the child's own transcript. It searches the parent's whole transcript only for a legacy child without its own assignment. Before, each resumed child that had compacted searched the whole parent transcript and blocked the parent's start (`agents_core_session_factories::assignment::a_compacted_child_resumes_without_a_scan_of_the_parent_transcript`).
- [x] If a legacy locally spawned child has neither a persisted assignment nor its own saved initial user task, fail only that child without a model request. Keep the existing behavior for open blocking questions, foreground Pyrun recovery, and remote workers. See the [assignment recovery trace](../porting/traceability/agents-core.md#2026-12-12--local-spawn-assignment-recovery).
- [x] 2026-12-23: a sub-agent session stores its effort together with its model after each response, so `attach_session_agent` continues it with both. Before, only the model was stored: a finished child that got a new task ran on at the user's default effort, and the provider wrote its whole prompt cache again (`agents_core_session_factories::assignment::an_attached_child_keeps_the_effort_it_was_spawned_with`).
- [x] 2026-12-22: `attach_session_agent` with a prompt saves the prompt as the child's assignment and marks the agent as running before it reports the dispatch. If the save fails, return an error and do not dispatch. Recovery after a restart delivers the saved prompt once, as for a local spawn. An attached agent without a saved assignment continues from its saved session.
- [x] Runtime recovery does not depend on parent agent journal entries. Production spawn and completion write no legacy parent agent journal entries.
- [x] Child construction and transcript errors fail explicitly. Resume reservation errors propagate after attachment admission; they do not become successful undispatched results. Shutdown and disposal run in source order; a child shutdown does not invalidate shared parent dispatches.
- [x] If the caller aborts while child construction is pending, forward the reason to the factory. If it returns a session after abort, dispose it, fail the child and do not dispatch the prompt.
- [x] `spawn_agent` accepts an optional server `host` and optional `cwd`. Without `host`, `cwd` starts the local child in that directory. A host equal to this machine's server host ID uses the local child path and permits `context: "inherit"`; another host uses a fresh main worker on that target with its own model and tools. A remote result records `transcript: {host, sessionId}` without a local path. On parent restart, reattach to the active worker without replaying the assignment. Its `agent_settled` event determines completion; stop the worker after terminal settlement. Only cancellation aborts the remote run; steering is not delivered to it.
- [x] A cross-host `spawn_agent` start request includes the parent host, session, and agent IDs. The target stores `parentSession` as `pi-host://<hostId>/<sessionId>/<agentId>`, marks the session as a sub-agent, and stores its display name. Default server and `-r` listings hide the child, while direct ID lookup, resume, attach, RPC, stop, and restoration still address it. A parent reference applies only when the server creates a new session.

### Remote child grants (`77cc3aa79`)

- [x] `grantHostAccess` is an optional boolean. Only `true` requests a new grant, and it requires a host other than the local host after trimming.
- [x] A remote start sends any grant the parent holds for the destination. If the parent opts in, send the newly issued grant for the child and wait for acknowledgment before attaching or prompting it.
- [x] New local descendants receive the parent's full held-grant map before session creation, even with fresh context. Creating a fresh child must not copy the parent's conversation branch.
- [x] Revoke the exact host/session pair before stopping a finished worker, on failed setup after the child ID is known, or when attach fails after the hub opens. An active detach, a successful reattach, and a failed hub open do not revoke the pair.


### Child explore consultations

- [x] 2026-12-12 (user decision): Keep the read-only tool limit specific to child consultations. At spawn and reopen, an ordinary `explore` child of a main session or a foreman uses the configured profile. The built-in `explore` profile does not set a tool allowlist.

- [x] 2026-12-28: An `explore` agent gets no skill list in its system prompt; its parent can still name a skill file to read. Reason: in this project 125 of 131 `explore` agents in 10 days opened no skill, and the prompt and tools were 45 % of all their input. Other agent types keep the list: `implement`, `verifier` and `foreman` use skills. Test: `agents_core_session_factories::only_explore_agents_start_without_the_skill_list`.

- [x] 2026-12-28: An `explore` agent has no `spawn_agent` and so no guideline to delegate; it does its search itself. Reason: in this project 52 of 72 `explore` agents (2026-12-19 to 12-21) gave their task to a second `explore` agent, 51 as their first action, also when the task forbade delegation. Test: `agents_core_session_factories::the_periodic_audit_and_explore_agents_cannot_delegate`.

- [x] A [foreman](foreman.md) spawns ordinary children instead of consultations. Only an active, non-consultation child other than a foreman or an `explore` agent may spawn a consultation. The call must specify `agentType: "explore"`; an explicit `parentId` must match the requesting child.
- [x] Each requester may have one starting or active consultation. Its `spawn_agent` call waits until the consultation dispatch settles; a later call is allowed after the consultation is terminal.
- [x] A consultation defaults to fresh context, applies the pinned read-only tool allowlist, rejects forced write/process/delegation calls without side effects, and does not expand prompt templates.
- [x] Persisted consultation markers survive restart. Completion coordination reaches the exact requester, while main `wait_agent` excludes consultation activity and terminal notices.

### Agent naming

- [x] The main extension registers `rename_agent` with the pinned schema and no-approval metadata. Child-session options exclude it, and child or agent-ID-required contexts reject direct calls.
- [x] Rename validates the raw name before lookup, rejects blank/control/line-separator names, reports an unknown agent before requiring persistence, trims valid names with JavaScript whitespace rules, and preserves the agent ID, active or terminal lifecycle, transcript, model and stored timestamp/completion age.
- [x] Success returns the pinned confirmation text and `{ agentId, displayName }` details. Agent listing and a later completion notification use the new name.
- [x] `pi.agents.select` validates its ID, then fails with `pi.agents.select is unavailable in interactive mode; only the user can switch the agent view` while the interactive TUI owns selection. Otherwise it updates the selected view through the store.

### Agent view selection

- [x] When the interactive TUI owns the agent view, `agents.select` fails with `pi.agents.select is unavailable in interactive mode; only the user can switch the agent view` and does not change the selected view. Without a user-owned interactive view, `agents.select` updates the store and returns the selected agent.
- [x] Text entered while a child agent is selected, and RPC `steer_agent` input, reach that child as a user message containing only the text with `inputSource: "interactive"`. Tool-originated `steer_agent` continues to use a coordination envelope.

### Coordination and lifecycle

- [x] Wait slices capture the latest foreground model-request deadline without cancelling active agents. Pending lifecycle notices retain mailbox order; wait reads only referenced terminal agents, maps aborted agents to failed notices, and excludes explore consultations. Active wait setup reads non-terminal agents once and excludes explore consultations.
- [x] Preserve a waiting-for-input notice's optional thread ID so the coordination filter leaves it pending for the lifecycle path.
- [x] Coordination wakes preserve their prompt. Wait tools return claimed mailbox references for durable session acceptance; they do not mark content delivered first. Bridge waits leave coordination wakes unconsumed for session delivery and consume other notification wakes.
- [x] A wait delivers mailbox prompts, then shared-channel posts, only while the result fits within the tool-output cap (10 KB, 2,000 lines). It always delivers at least one item, so a first item larger than the budget (the cap minus a 128-byte note reserve) can still be truncated as usual. Undelivered mailbox messages stay pending, the channel cursor moves only past delivered posts, the result ends with `[N more coordination messages are queued; call wait_agent again to read them.]`, and the next wait delivers them (`wait_claims_only_coordination_messages_that_fit_in_the_tool_output_cap`, `wait_delivers_a_shared_channel_backlog_in_batches_within_the_tool_output_cap`).
- [x] Parent routing uses runtime parent identity, not a legacy transcript-header lookup. An attached agent with no `parentId` contacts `main`; an empty parent ID remains empty. Mailbox result text preserves the target and exact frozen failure messages. Bridge messages.send does not run the tool-only session callback.
- [x] List an attached agent with no stored `parentId` as a descendant of `main` without adding a parent to its stored snapshot.
- [x] A session with child-agent listeners but no main listener rejects `main`/`supervisor` sends; offline main-session mail stays queued, and child-ID routing still reaches the child.
- [x] Historical traces exclude child `end_turn` entries before `max(session header timestamp, agent.createdAt)`; malformed persisted process-identity JSON renders as unbound ownership.
- [x] Messages to a completed direct child return the closed-agent error for direct and session-addressed sends, without adding a store or runtime mailbox message.
- [x] Detached terminal notifications use the frozen suppression predicate rather than an extra transport scan. Cancellation respects its settlement timeout and does not cancel the dispatch on timeout.
- [x] (2026-12-29) The end notice of a cancelled agent or job says `was cancelled`, not `failed` (`wait_agent_matches_aborted_agent_to_its_failed_notification`).
- [x] Closing an already-terminal agent reports its lifecycle, including an agent that was already aborted (`cancel_agent_reports_an_already_aborted_agent_without_a_new_cancellation`); closing an active agent that has no local runtime and is not a detached Bash/Pyrun runtime, such as an idle `waiting_for_input` agent or a `running` agent whose owner process died, acquires attached ownership and records it aborted; acquisition fails while another live process owns it (2026-12-16, agent_526; `cancel_agent_closes_running_child_whose_owner_died`).
- [x] 2026-12-24: a steered child becomes terminal only when its run ended. A steer that joins a run that is still alive, such as a run that retries a failed request, does not settle the child; that run settles it at its own end (`agent_session_runtime_mailbox::user_steering::steering_during_a_retry_delay_completes_the_child_only_when_its_run_ends`).
- [x] 2026-12-24: `attach_session_agent` refuses a session that a dispatched agent of this parent still runs, names that agent, and creates no agent (`agents_core_session_factories::assignment::attach_refuses_a_session_whose_run_is_still_alive`).
- [x] The agents runtime claims `agents:close-all` synchronously, cancels active transcript-backed agents and descendants, returns the remaining active agents, and removes the request listener at session shutdown.
- [x] An ordinary child's `end_turn` requires current-task public narration or successful parent delivery. It does not accept inherited or earlier-task reports; terminal summary extraction preserves the earlier report across a tool-free continuation. A [foreman](foreman.md#work-and-report) uses a different `end_turn` check and remains active after a normal turn ends.
- [x] Each store uses its factory agentDir for terminal artifact delivery and dead-detached reconciliation. Descendant settlement and detached cleanup remain ordered before terminalization.
- [x] Lifecycle mirror observer errors use the store's frozen diagnostic boundary. Background construction-failure notifications preserve exact UTF-16; terminal notification UI is resolved at completion and rejects through the existing uncaught boundary when stale.
- [x] Deliver fresh shared-channel posts before advancing past a newer relay tail that expires before drain; advance the recipient cursor through that captured tail.
- [x] Deliver `after_tool_result` steering from the idle drain when the turn ends without a tool result; `idle_drain_delivers_after_tool_result_steer_when_turn_ended_without_tool_result` passes 1/1.
- [x] 2026-12-10 (user-requested): `spawn_agent` accepts `networkAccess: "disabled"`. Absent keeps today's behavior. The tool schema accepts only `"disabled"`, so a model call with any other value, `null` included, fails shared argument validation (`networkAccess: must be equal to constant`), like every other schema-constrained parameter; a direct handler call treats `null` as absent and fails any other value with `spawn_agent networkAccess must be "disabled"` (QA r134 #3, 2026-12-10). There is no value that turns network access back on. The child's tools, Pyrun and their processes run without network access; the model provider connection is unchanged. The agent record carries `networkAccess: "disabled"` (absent means enabled). Proof: `agents_core_runtime::network_access::spawn_agent_rejects_invalid_network_access_and_remote_placement`, `spawn_agent_records_requested_and_inherited_network_access`.
- [x] Failed mailbox, steering, cancellation, viewer, spawn, attach and wait operations return `isError: true` with the failure text; informational results such as "already completed; nothing to cancel" stay successes (QA r145 EEC F3; `agents_core_runtime::tool_errors::spawn_agent_rejects_an_empty_prompt_as_an_error_result`, `agents_core_runtime::tool_errors::close_agent_reports_an_unknown_agent_as_an_error_result`, `agents_core_shared_viewer::part_1::tool_results_match_source_shapes`).
- [x] 2026-12-10 (user-requested): a network-disabled session passes the restriction to every child it spawns, even when the child omits the option. Proof: `spawn_agent_records_requested_and_inherited_network_access` (requester side) and `agents_core_session_factories::network_access::network_disabled_child_is_persisted_before_its_session_and_kept_on_reopen` (child session side).
- [x] 2026-12-10 (user-requested): the restriction is written to the control DB (`session_network_access`) before the child session is created, and a reopened or attached child stays restricted. Proof: `network_disabled_child_is_persisted_before_its_session_and_kept_on_reopen`.
- [x] 2026-12-10 (user-requested): a network-disabled spawn fails closed with `host=` (`spawn_agent networkAccess "disabled" is not supported with host=`), without the bwrap extension (`spawn_agent networkAccess "disabled" requires the bwrap extension`), and with a `claude-bridge` model (`spawn_agent networkAccess "disabled" is not supported with the claude-bridge model provider`). Proof: `spawn_agent_rejects_invalid_network_access_and_remote_placement`, `network_disabled_child_requires_the_bwrap_extension`, `spawn_agent_rejects_network_disabled_child_on_claude_bridge_model`.
- [x] 2026-12-10 (user-requested): a network-disabled session does not get `web_search`, `image_gen`, `browser-cli`, `ask_secret`, `outline`, `symbol` or `references`; any other tool call with `host=` fails with `Network access is disabled for this session; host= calls are not allowed`; detached Pyrun bridge requests are refused. Pi-relayed messaging stays available: `send_agent_message` (including `toHost`) and `channel_post` (user decision 2026-12-10). Proof: `network_disabled_child_is_persisted_before_its_session_and_kept_on_reopen`, `agent_session_runtime_mailbox_delivery::detached_pyrun_bridge_refuses_requests_once_network_is_disabled`.

## How it works

- [Frozen symbol/branch trace and proof ledger](../porting/traceability/agents-core.md), including the completed current-pin audit for `contracts.ts`, `dispatch-pipeline.ts`, `dispatch.ts`, `messaging.ts`, `runtime.ts`, `session-factories.ts`, and `wait.ts`.
- [Child explore consultations](../porting/traceability/child-explore-consultation.md).
- [`rename_agent` trace](../porting/traceability/agent-name-tool.md), [store persistence trace](../porting/traceability/multi-agent-store.md), [`end_design` trace](../porting/traceability/end-design-tool.md), and [parent-history search trace](../porting/traceability/search-current-session-history.md).
- [Wait slice](agent-wait-slice.md), [mailbox tools](agent-mailbox-tools.md), [runtime acceptance](../porting/traceability/runtime-mailbox-acceptance.md).

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/runtime.rs` — public request routing, runtime handles, formatting and artifact roots.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/agent_name_tool.rs` and `crates/pi-coding-agent-storage/src/core/multi_agent_store.rs` — main-thread rename registration, validation and persisted display-name update.
- `attach_session_lookup.rs`, `session_factories.rs`, `end_design_tool.rs`, `spawn_attach_runtime.rs` (with `spawn_attach_runtime/{spawn_validation,attach,recovery}.rs`) — session-ID discovery/model restoration, child construction, conditional design handoff, profile admission, attachments and recovery.
- `dispatch_runtime.rs`, `control_runtime.rs`, `lifecycle_runtime.rs` — dispatch lifetime, cancellation, steering and terminal publication.
- `remote_child_session.rs` — remote child start, attach, grant delivery, and cleanup through the [shared store](server-remote-grant-storage.md).
- `crates/pi-coding-agent-storage/src/core/multi_agent_store.rs` and `shared.rs` — transient one-start admission and the persisted consultation marker carried by `AgentNode.extra`.
- `wait_runtime.rs`, `mailbox_runtime.rs` (+ `mailbox_runtime/`), `registration.rs` (+ `registration/background_command.rs`), `viewer.rs` — wait/claim semantics, messaging, hooks, commands and listing.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/multi_agent_store.rs`: descendant order and parentless attached-agent traversal.
- `crates/pi-coding-agent/tests/agents_core_session_factories.rs` — production factory options, archive/metadata, profile/model and browser-read boundaries, spawned/attached parent-history registration, conditional `end_design` registration, next-request model/effort switch, repeat rejection, exact profile/model/API-key errors, and consultation tool/prompt restrictions.
- `crates/pi-coding-agent/tests/agents_core_runtime.rs` — indexed-transcript filtering and current-cwd selection for path and ID attachment.
- `crates/pi-coding-agent/tests/agents_core_runtime.rs` — persistent dispatch/recovery, coordination receipts, callback scope, mailbox messages, shutdown, missing-transcript rejection, default-tree ID lookup, saved model/thinking restoration, consultation admission, result drain, wait isolation, and frozen marker cross-reads.
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox_delivery.rs` — fresh shared-channel delivery and cursor advancement past a newer expired relay tail.
- `crates/pi-coding-agent/tests/agent_session_runtime_mailbox.rs` — idle delivery of after-tool-result steering when the turn ended without a tool result.
- `crates/pi-coding-agent/tests/agents_core_runtime.rs::registration_exposes_the_source_tools_and_commands` — exact spawn guidelines and schema, attach schema descriptions, native tool order and command registration.
- `crates/pi-coding-agent/tests/support/remote_child_grants.rs::remote_child_grants_follow_exact_delivery_and_revocation_lifecycle` — inert Unix peer checks held-grant forwarding, opt-in issuance, acknowledgment ordering, exact pair revocation and active reattach/failure boundaries.
- `crates/pi-coding-agent/tests/agents_core_session_factories.rs::child_factories_copy_held_grants_before_creating_sessions` — both fresh and inherited child startup see both parent's held grants and not an unrelated grant.
- `crates/pi-coding-agent/tests/agents_core_runtime.rs::waiting_for_input_notice_remains_pending_without_waking_coordination` — persisted thread ID and pending status, with an ordinary coordination-message positive control.
- `crates/pi-coding-agent/tests/agents_core_session_factories.rs::fresh_child_gets_its_own_session_with_only_the_assignment` — native child construction.
- `wait_runtime.rs::tracked_read_failure_tests` — persisted error wakes and ordered terminal selection.
- `agents_core_runtime.rs` — rename guards, validation order, exact result/details, state preservation, listing and completion text; includes `renaming_terminal_agent_preserves_completion_age_and_restores_name`.
- `agents_core_session_factories.rs` — child exclusion and tool order; consultation tests force disallowed tools through a faux provider.
- `wait_runtime.rs::notification_performance_tests` — large terminal-history scan, aborted-notice selection, and explore-consultation filters.
- `agents_core_runtime.rs::attached_parent_contact_uses_runtime_parent_identity_not_legacy_header` — attached-parent runtime routing.
- `docs/porting/traceability/child-explore-consultation.md` — current-pin consultation behavior and proof map.
- `VERIFIED` (2026-11-24): `tracked_terminal_wake_preserves_captured_agent_order` used expired 1970 terminal timestamps, which schema retention correctly removed when the test reopened the control DB. The fixture now uses current timestamps and its original order assertion passes 1/1 (`/tmp/pi-rust-repin2/storage5/tracked-terminal-wake-order.log`). See [multi-agent traceability](../porting/traceability/multi-agent-store.md#re-pin-258073c32-attached-parent-contact-and-wait-scans).

## Known gaps (current cycle)

The extracted dispatch, wait, and session-factory modules still have open whole-module audits in [coverage](../porting/coverage.md).

## Out of scope

Live provider/network validation, deployment and storage-internal redesign. Native extension `pi.exec` (`ExtensionApi::exec`) runs commands in-process without any sandbox choke point, so `networkAccess: "disabled"` does not cover it. Fault/pathological-input and scheduling exclusions follow repository policy; frozen source files remain read-only.
