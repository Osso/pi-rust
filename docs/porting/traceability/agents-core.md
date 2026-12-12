# Agents-core runtime — re-pin 258073c32 (historical audit from 4f9e6f8a4)

## 2026-12-12 — Local spawn assignment recovery

Approved contract: [Admission and recovery](../../specs/agents-core-runtime.md#admission-and-recovery). The following table maps the required behavior to the native runtime boundaries.

| Boundary | Required behavior | Behavioral proof |
| --- | --- | --- |
| `session_factories/assignment.rs::persist` before `commit_running_child` | Persist the original assignment for the exact child before it can run, for both fresh and inherited context. Keep the configured profile and existing consultation limits. | `sibling_recovery_restores_only_unstarted_assignments_once` checks fresh and inherited children reopened before their first prompt, then reopens the fresh child again without duplicating its task. |
| `session_factories/assignment.rs::pending` and `TranscriptChildSession::prompt` | On parent reopen, check the exact child's saved initial user task. Do not count inherited messages or use a sibling's assignment. Restore that child's original assignment once if its task is not saved. Do not add a second copy if the task is already saved. | `rpc_reopen_restores_only_the_missing_child_assignment` reopens the parent in a new RPC process. Both reader and searcher resume with their own task exactly once and retain their distinct tool sets: the reader's task is missing, and the searcher's task is already saved. |
| Legacy child with neither the assignment nor its saved initial user task | Fail only that child before any model request. Do not substitute a generic continuation prompt for the missing task. | In the same RPC test, the third sibling reports `failed` with a missing-assignment error in the parent's `get_agents` response, and its transcript stays unchanged. `inherited_legacy_parent_turns_are_not_the_childs_assignment` checks that copied parent turns do not count before or after parent compaction. |
| Existing recovery paths | Keep open blocking-question handling, manual attachments, foreground Pyrun recovery, and remote behavior unchanged. | Not covered by these assignment tests. |

## Re-pin 293fea626: remote placement (`eee8af1b5`, `0cc3331b7`, `1f08db623`)

`spawn_agent` schema and admission now accept a trimmed host ID and optional cwd; hostless cwd and remote inherited context fail before admission. Remote dispatch selects a fresh server-session factory, omits local model metadata, records the remote transcript, and includes host in the dispatch message. Recovery chooses the remote attached factory before the local path case. Agents-core main shutdown closes cached tool workers, including reload, but child shutdown does not. Proofs: four spawn admission/lifecycle tests, both deterministic frozen registration/module comparisons, [remote child](remote-child-session.md) and [remote host](remote-host.md), all passing after server and relay integration.

## Re-pin `fd7eed296` — local-host spawn

`remoteHostTarget` validates and trims the supplied host ID. If it matches the local server host ID, `spawn_agent` uses the local child factory. An explicit local host may also use `cwd` and `context: "inherit"`; another host still uses a remote worker and rejects inherited context. `runRemoteTool` uses the same target rule. Rust maps this to `remote_host_target`, `require_spawn_agent_params`, and `validate_spawn_input`.

Behavioral proof: `suite_core_1::agents_core_runtime::spawn_agent_uses_local_factory_for_local_host_with_cwd_and_inherit_context` confirms the local factory receives the requested cwd and inherited context and the result has no remote-host placement; `spawn_agent_validates_remote_host_cwd_and_context` retains the other-host rejection. `differential_agents_core_deterministic::registration_metadata_matches_the_pinned_typescript_registration` verifies the changed schema description. `server_remote::local_host_spawn_stays_a_subagent_across_daemon_restart` proves the local child stays out of main-session listings and retains its ID/transcript after a daemon restart; the full `server_remote` target passes 6/6.

## Delta `77cc3aa79` — optional child grants

| Frozen path | Rust mapping and proof |
|---|---|
| `contracts.ts`, `dispatch.ts`: optional boolean `grantHostAccess`; `true` requires a different host after trimming and local-host resolution. | `spawn_agent_schema`, `validate_grant_host_access`, and remote factory selection in `validate_spawn_input`. The registration differential checks the exact delta schema; `remote_child_grants_reject_unapproved_placement` checks the frozen errors before child admission. The [inert lifecycle proof](remote-child-session.md#grant-lifecycle-at-77cc3aa7991052cf2c65bff8a839d1aff8e12991) executes both dispatchers. |
| `session-factories.ts`: copy all held grants into each new local child's session before it starts, including with `context: "fresh"`. | `create_child_session_manager` copies grants after constructing the new or forked manager and before SDK session creation. `child_factories_copy_held_grants_before_creating_sessions` checks that both fresh and inherited children see both parent grants and no unrelated grant at SDK session creation. |

## Re-pin `50383689c` — remote sub-agent identity

A remote `spawn_agent` request sends `{hostId, sessionId, agentId}` in `start_session.parent`. The target encodes that parent as `pi-host://<hostId>/<sessionId>/<agentId>`, sets sub-agent metadata and its display name, and hides the child from default server and resume listings. `sessionSummaryForId` includes sub-agent rows so direct resume, attach, RPC, stop, and server restoration still work. A parent reference is rejected for a resumed session.

Rust maps this through `remote_child_session.rs`, `Args.subagent_of`, `create_session_manager`, `remote_parent_ref`, `SessionDirectoryOptions.include_subagents`, and `session_summary_for_id`. Proof: `server_remote` exercises both frozen/native request directions and direct resume/stop; `server_command` compares parent-validation errors; `repin_session_storage` verifies `parentSession` and metadata both ways; `server_worker` compares default and ID-targeted summaries with the frozen module. See [session storage](session-jsonl-storage.md) for the reciprocal persistence details.
Historical source: `packages/coding-agent/extensions/agents-core/src/runtime.ts`, 3,326 lines at `4f9e6f8a4`. Current-pin source modules and native implementation: `packages/coding-agent/extensions/agents-core/src/` at [the common pin](../source-lock.json), and `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/`. Contract: [agents-core runtime](../../specs/agents-core-runtime.md).

The 4f9e6f8a4 whole-module audit completed 2026-10-25 under the approved lighter-proof rule. The assigned `258073c32` extraction rows were audited against the current TypeScript modules and existing Rust behavior on 2026-11-24; the row-level symbol/branch and test map follows. Non-persistence closure uses whole-module source audit plus behavioral tests. The [control-DB reciprocal proof](session-control-db.md) and [runtime mailbox acceptance proof](runtime-mailbox-acceptance.md) remain separate authorities. This is not a workspace-wide acceptance claim.

## Re-pin delta e731bb033 — attachment lookup and cwd (2026-11-26)

| TypeScript row | Changed behavior | Rust mapping | Behavioral proof |
| --- | --- | --- | --- |
| `attach-session-lookup.ts` | Active control-DB metadata is a match only when its transcript path exists; stale index rows do not make deleted sessions attachable. | `attach_session_lookup::read_matching_session_metadata` | `agents_core_runtime::attach_session_agent_ignores_active_index_row_without_transcript` deletes an indexed transcript, then checks the exact not-found result and that no agent was created. |
| `attachment.ts` | Path-based attachment uses a nonempty current cwd from session metadata instead of the original JSONL header cwd. | `spawn_attach_runtime::load_attach_session_target` | `agents_core_runtime::attach_session_agent_path_and_id_use_current_session_cwd` checks both path and ID attachment against a private control DB and transcript. |

These changes read existing metadata; they do not change the control-DB or transcript format. The existing reciprocal session metadata proof remains in `attach_session_agent_uses_frozen_session_model_metadata_both_ways`.

At `0da55c1d3`, frozen ID lookup awaits directory and header reads. Rust runs the same ID lookup on the blocking pool. `blocking_session_scans::attach_by_id_scan_allows_runtime_progress` blocks opening an unindexed transcript with a Linux file lease. It checks that another task on the same runtime can release the reader before attachment returns the expected session ID and path.

Name lookup runs the same local and all-session listings, in the same order, on the blocking pool. `blocking_session_scans::attach_by_name_scan_allows_runtime_progress` holds a Linux lease on a separate, unindexed transcript in the target directory. Another task on the same runtime releases the lease, and the tool attaches the requested named session, not the leased file. This change does not alter which metadata rows or files the listings include.

## Re-pin delta e731bb033 — abort during child construction (2026-11-26)

`runtime.ts` passes the `spawn_agent` tool-call signal to the dispatch path. If the signal aborts while the factory is pending, the factory signal receives the same abort reason. If the factory then returns a session, Rust disposes it and commits a `runtime_spawn_failed` child with the frozen message; it does not start dispatch. A factory or disposal error uses the existing construction-failure path.

Rust mapping: `registration.rs` passes the direct tool signal into `SpawnAgentRuntimeInput.signal`; `spawn_attach_runtime.rs::construct_child_session` forwards it to the internal controller, checks the parent signal after construction, and disposes the late child. `commit_failed_spawn_construction` preserves failed-child persistence and result formatting.

Behavioral proof: `agents_core_runtime::spawn_agent_fails_if_parent_turn_aborts_during_child_construction` gates construction, aborts the parent while the factory waits, then checks the exact failure text, forwarded abort reason, failed lifecycle, undispatched result and zero child prompts.

## Common pin `0da55c1d3` — Pyrun spawn abort

`pyrun/src/eval-tool.ts:274–288` forwards the evaluation signal to the Pi request handler. `agents-core/src/runtime.ts:144–163` omits it when calling `spawnAgent` and still uses it for `agents.wait`. Rust `MultiAgentPiRequestHandler::dispatch` does the same. `agents_core_runtime::pyrun_bridge_spawn_dispatches_after_eval_abort_during_child_construction` aborts the evaluation signal while the factory is pending, then checks that the child dispatches and saves its completed report. The direct tool still fails an interrupted construction as tested above.

## Re-pin delta e731bb033 — bridge wait, selection ownership, and factory policy (2026-11-26)

| TypeScript row | Changed behavior | Rust mapping | Behavioral proof |
| --- | --- | --- | --- |
| `contracts.ts`, `runtime.ts`, `dispatch.ts` | Forward the spawn tool-call abort signal into child construction. Bridge `agents.wait` consumes non-coordination wakes but leaves coordination wakes for session delivery. `agents.select` validates the ID, then rejects when the interactive TUI owns selection. | `registration.rs`, `runtime.rs`, `spawn_attach_runtime.rs`; `main.rs` supplies an atomic interactive-view ownership predicate. | `spawn_agent_fails_if_parent_turn_aborts_during_child_construction`; `wait_tool_claims_coordination_but_bridge_wait_leaves_mail_for_session_delivery`; `bridge_wait_leaves_shared_channel_post_for_session_delivery`; `request_handler_rejects_agent_selection_for_user_owned_interactive_view`; `request_handler_selects_agent_in_noninteractive_mode`. |
| `session-factories.ts` | An attached session with an unavailable recorded model fails with the pinned provider/model error. Child project trust inherits current parent settings for the same cwd; another cwd uses stored trust or the no-resource default. | `session_factories.rs::resolve_child_agent_profile`, `create_child_settings_manager`, and `resolve_child_project_trusted`. | `child_factory_repin_rejects_unavailable_recorded_attached_model`; `child_factory_repin_uses_parent_project_trust_for_same_cwd`; `child_factory_repin_uses_stored_and_default_project_trust_for_other_cwds`. |
| `main.ts` | Replace the interactive selection callback with an ownership flag set once the TUI starts (frozen never clears it). | `main.rs::FirstPartyOrchestration` and the interactive-mode run boundary. | The request-handler ownership/error behavior is asserted in `request_handler_rejects_agent_selection_for_user_owned_interactive_view`; main's remaining independent pin deltas are still open. |

## Re-pin extracted-module audit (2026-11-24)

| Current TypeScript module | Rust mapping | Behavioral proof |
| --- | --- | --- |
| `contracts.ts` | `shared.rs`, `registration.rs`, `runtime.rs`, `session_factories.rs`, `wait_runtime.rs` | `registration_metadata_matches_the_pinned_typescript_registration`; factory/runtime/wait tests below. The deterministic oracle now imports helpers from their current split modules and no longer tests the removed `errorResult` helper. |
| `dispatch-pipeline.ts` | `dispatch_runtime.rs`, `lifecycle_runtime.rs` | `parent_child_drains_runtime_coordination_after_a_consultation_finishes`; terminal-outbox, cancellation, dispatch and waiting-notification tests below |
| `dispatch.ts` | `spawn_attach_runtime.rs`, `dispatch_runtime.rs` | `child_can_start_one_explore_consultation_and_retry_after_it_finishes`; completed/cancelling requester rejection; background/profile/spawn tests below |
| `messaging.ts` | `mailbox_runtime.rs`, `session_message_route.rs` | `send_agent_message_rejects_completed_direct_child_without_queueing`; `main_route_rejects_attached_child_session_and_keeps_direct_child_delivery`; reciprocal store/IPC proofs linked above |
| `runtime.ts` | `runtime.rs`, `registration.rs`, and split runtime modules | full registration differential; request-handler, recovery, attachment, listing, lifecycle-mirror and shutdown tests below |
| `session-factories.ts` | `session_factories.rs`, `spawn_attach_runtime.rs` | factory suite; `explore_consultation_rejects_forced_write_and_process_tools`; fresh/attached prompt-template tests |
| `wait.ts` | `wait_runtime.rs`, `dispatch_runtime.rs` | wait behavior suite; terminal-outbox projection, aborted notice, consultation isolation, thread-ID reciprocal/filter, performance and ordered-wake tests below |

The source extraction itself adds no separate Rust boundary. The changed TypeScript behavior is represented in the mapped Rust modules; persistence and IPC claims continue to use their reciprocal proofs, not this lighter module audit. The current-pin differential resolves `validateGoalObjective`, tool results and runtime registration from their extracted source modules rather than treating `runtime.ts` as the old aggregator.

## Re-pin e731bb033: user-owned interactive agent view

Frozen `agents.select` checks `isAgentViewUserOwned` before changing the store. When the interactive TUI owns the view, it throws `pi.agents.select is unavailable in interactive mode; only the user can switch the agent view`; otherwise it selects through `MultiAgentStore`. Rust replaces the view-selection callback with `MultiAgentExtensionOptions::is_agent_view_user_owned`. `main.rs` sets the shared flag after interactive-mode construction. The obsolete `UiRequest::SelectAgentView` route and `selectAgentViewFromBridge` wrapper are removed; internal TUI selection remains available. `agents_core_runtime::request_handler_rejects_agent_selection_for_user_owned_interactive_view` proves the exact error and unchanged current selection for child selection; `request_handler_selects_agent_in_noninteractive_mode` proves store selection outside interactive mode.

## Re-pin delta: `control.ts` and close-all IPC (258073c32)

`control.ts` extracts the existing cancellation/steering helpers and adds three observable cancellation branches: an inactive agent succeeds with the frozen “already <lifecycle>; nothing to cancel” text; an active `waiting_for_input` agent without a local runtime acquires attached ownership and is marked aborted; `/delete` can ask the runtime to close active transcript-backed agents. Rust maps these to `cancel_owned_agent_runtime`, `close_idle_agent_without_runtime`, `describe_cancellation`, `running_child_agents`, `close_all_agents`, and `register_close_all_agents_event`.

The close event is `agents:close-all`. The request fields are `ownerSessionId` and `reason`; its claimed response is the list of agents still running after cancellation. Rust uses `EventRequest` so the listener claims synchronously and returns the frozen snapshot list asynchronously. It removes the subscription on session shutdown.

Proof: `agents_core_runtime::cancel_agent_reports_finished_agent_without_mutating_it`; `agents_core_runtime::close_all_agents_event_claim_closes_idle_transcript_child` uses the current session's persisted child/owner state and the real registered event listener. `bundled_extensions_commands::session_archive_delete_closes_transcript_child_before_quit` and `session_archive_keeps_session_when_closed_children_still_run` compare the request payload and both response outcomes to the current-pin TypeScript oracle. The focused session-archive target passes 7/7 tests; the close-all event test passes 1/1.

## Reciprocal extension persistence (2026-10-26)

| Boundary | Behavioral proof |
| --- | --- |
| Frozen extension → native extension → frozen extension, and reverse | `agents_core_runtime::reciprocal_agents_core_ts_rust_ts_extension_persistence` and `reciprocal_agents_core_rust_ts_rust_extension_persistence`; frozen adapter: `oracle/agents-core-repin-oracle.ts`, `reciprocal` operation |

Each direction uses one private state directory and the same control DB/session paths throughout. The first implementation attaches an existing saved session through the extension API. The peer reopens the persisted store and sends a Unicode message through the extension mailbox API. The first implementation reopens and dispatches a scripted child to completion. After every mutation, the peer reopens the same state and compares **all agent snapshots, mailbox records, full list/view tool content and details**, without ID/time/path normalization. Both implementations also return the exact same terminal `waitNotifications` wake from the persisted completion. Assertions require a waiting attachment, a pending addressed message, two distinct persisted records and the completed child's concrete summary. The attached session file remains byte-identical.

The frozen side registers the actual bundled extension and invokes its tools; the native side uses the public agents-core request handler, mailbox, viewer and wait APIs. Session-manager bootstrap creates the saved-session fixture; no raw DB seed or JSON state transfer substitutes for extension operations. The child factory is scripted, without a provider or network. This proves extension-owned attachment, message and terminal lifecycle persistence, including the persisted terminal notification read boundary. It does **not** claim a reciprocal production-child session-file writer, wait-tool notification acceptance/claim consumption, live ownership transfer, or close of an unowned attachment. Those remain under the existing factory, mailbox acceptance and runtime tests.

Focused command: `cargo test -j3 -p pi-coding-agent --test suite_core_1 reciprocal_agents_core -- --nocapture`. No production discrepancy was found; no production code changed.

## Source map

Line ranges below refer only to the frozen runtime. Native split filenames are implementation organization, not additional frozen source modules.

### Contracts, schemas and helpers (1–455)

- Schemas, parameter/detail records, factory contracts, owned runtimes, handles and notification registrations map to `shared.rs`, `runtime.rs`, `session_factories.rs`, `spawn_attach_runtime.rs`, `control_runtime.rs`, `registration.rs` and `dispatch_runtime.rs`. Existing registration differential checks the full tool/command metadata and ordering, including set_agent_model and question relay registration. The 258073c32 registration deltas replace the three `spawn_agent` prompt guidelines with four child/main-session-scoped strings and add descriptions to `attach_session_agent` name/path/sessionId schema fields. `differential_agents_core_deterministic::registration_metadata_matches_the_pinned_typescript_registration` passes 1/1.
- `createMultiAgentRuntimeHandles`, `resolveSelectedSessionMutationTarget` and `artifactRootForStore` map to `runtime.rs`; live targets delegate to the bound child mutation surface. [Model-tool proof](agent-model-tool.md) covers inactive, detached and missing/live target selection. Artifact roots are held per store with weak ownership and registered by either production factory; terminal publication and wait reconciliation use that root, not the session directory.
- `result`, `emptyResult`, `errorResult`, `emptyAgent` and the three empty-message constructors map to `tool_results.rs`, `shared.rs`, `runtime_utils.rs`, `control_runtime.rs` and `mailbox_runtime.rs`. errorResult deliberately omits isError; explicit route errors retain their separate flag. Epoch timestamps and empty IDs match frozen literals.
- `validateGoalObjective`, production-factory detection and prompt diagnostics map to `session_factories.rs`: JS trim, 10,000 UTF-16 units, empty/oversize messages, production-only public validation. Rust uses the factory's production marker rather than a JS Symbol. Human text and argument JSON retain JsString/JsValue.
- `DEFAULT_BROWSER_AGENT_CONFIG_ROOT` is the import-time HOME snapshot. Native `default_browser_agent_config_root` is initialized before CLI dispatch; the existing HOME/NSS subprocess proof checks both the visible failure and immutable snapshot. It is not re-probed for each factory.

### Background jobs (414–580)

`notifyBackgroundDispatch`, `startBackgroundDispatch`, `backgroundCommand` and `jobsCommand` map to `registration.rs` and `runtime::jobs_command`.

The audit covers child-runtime rejection; missing factory; production validation; missing persistence; prepare→construct→failed/running commit; transcript forwarding; disposal on rejected commit; publication before dispatch; ownership release; editor clearing; initial and terminal UI notifications; no-jobs and ordered job listing. Notification UI is acquired when the dispatch settles, not when it starts. Construction failure messages preserve unpaired UTF-16 exactly. Publication/commit/async-notification errors do not disappear.

Proof: `background_command_reports_unavailable_and_validation_errors`, `jobs_command_lists_background_agents`, `background_construction_failure_preserves_frozen_utf16_notification`, and the subprocess-backed `public_background_completion_uses_live_ui_and_reports_async_getter_failure`.

### Child and attached factories (582–869)

`findAttachSessionsById` and `readStoredSessionModel` map to `attach_session_lookup.rs`; `loadAttachSessionTarget`/`spawnAttachedSessionAgent` map to `spawn_attach_runtime.rs`. `resolveChildExtensionFactories`, browser read tools, transcript metadata, active-tool lookup, unresolved-turn ancestry, inherited-leaf selection, manager construction, both exported production factories, profile/model/tool resolution and configured-profile validation map to `session_factories.rs` and `spawn_attach_runtime.rs`.

- Fresh and inherited manager creation preserves parent identity, session directory, subagent name and fork event. Both reject a blank active tool call ID. Since `ef09a4e72`, `session_factories/inheritance.rs::create_child_session_manager` does not read the parent branch for fresh context. Inherited context requires a persisted parent. Without a tool call ID it uses the current leaf; with one it reads the parent branch, rejects an ID outside that branch, and excludes the unresolved turn.
- `agents_core_session_factories::part_1::fresh_spawn_does_not_copy_the_parent_branch` checks that a fresh child starts with only its assignment and that factory creation adds less than 8 MiB to peak RSS in an isolated Linux test process with eight large parent entries.
- Both factories forward the parent model registry, selected model/effort, child identity/store/runtime role and extension factories. Goal factories are removed; static/dynamic factories retain order. Restricted profiles append ask_questions/contact_parent/send_agent_message/end_turn, plus read for browser. Supervisor/child-disabled tools and change_working_directory are excluded.
- Browser factories install the actual restricted read definition with the supplied root or import-time default. Existing factory proof executes reads both inside and outside a root distinct from cwd, for fresh and attached sessions.
- Attached factories restore archives before existence/identity validation, validate cwd/session ID, set the metadata DB, bind extensions and expose the unchanged transcript. SDK owns settings creation: no old attached policy override remains. Child managers persist for recovery before the bound wrapper is returned.
- Re-pin 258073c32: path attachment checks the restored transcript path before `SessionManager::open`, returning `Could not attach session: no transcript at <path>.` without creating a file or agent. Session-ID lookup includes active control-DB metadata and the default session tree as well as the current custom directory; exact IDs take precedence over unique prefixes, and ambiguous prefixes fail. A saved model/provider, pool ID and thinking level take precedence over profile and parent models. `agents_core_runtime::attach_session_agent_rejects_a_missing_transcript_without_creating_it`, `attach_session_agent_finds_ids_in_the_default_session_tree`, and `attach_session_agent_uses_frozen_session_model_metadata_both_ways` exercise these branches. The metadata test proves frozen TypeScript reads Rust-written model/thinking fields, then writes new model/thinking fields that the Rust attachment reads.
- Spawn metadata inherits the configured or parent model, defaults effort to medium independently of parent effort and clamps to model capabilities. Attachment metadata retains configured effort without that spawn clamp. Explicit unknown profiles fail before persistence admission with sorted configured-key guidance. Raw profile access does not deserialize unrelated fields.

Proof: all 19 `agents_core_session_factories` tests; accessed-model/context/getter cases in `agents_core_drift`; real faux-provider child in `agents_core_end_to_end`. Bound session delegation/disposal and previous-message identity remain in [child-session](child-session.md) and [child-response](child-response.md).

### Pi bridge and summaries (871–1074)

`createMultiAgentPiRequestHandler`, current/select helpers, wait-argument validation, child/supervisor predicates, main snapshot and last-message helpers map to `runtime.rs`.

The audit covers disposal; mirror binding; child orchestration guards; spawn/wait/attach/list/current/select/messages.last/messages.send; null/absent list parameters; selection normalization, interactive user-owned-view rejection, and non-interactive main/child store selection; no-message null; string/block/custom content; newline joining; absent/empty text; exact 2,000-unit clipping. The native slice retains a split surrogate. Bridge waits release mailbox claims because bridge results are not accepted session input; bridge send does not run the model-tool-only callback.

Proof: request-handler runtime tests cover the exact interactive rejection without store mutation and non-interactive store selection, plus wait receipt/bridge-release, tool-only callback scope, empty-parent listing, and existing lossless runtime behavior. The e731 bridge removal has no remaining `UiRequest::SelectAgentView` path.

### Spawn, attachment and recovery (1076–1680)

`spawnAgent`, ownership release, attachment resolution/admission/dispatch/reservation, recovery ordering/live-owner/dead-owner paths and reserved-child construction map to `spawn_attach_runtime.rs` and `dispatch_runtime.rs`.

- Spawn preserves validation/profile/persistence ordering, configured context, permission and model metadata; passes the original prompt and active tool ID; commits failed construction or running transcript identity; disposes rejected children; publishes before dispatch and releases ownership afterward. No parent journal or transcript requirement is added to a custom factory.
- Attachment accepts exactly one trimmed path/id/name selector; restores archive paths; reads control-DB name/subagentName; deduplicates local/all listings by path; uses exact ID before prefix and exact name; rejects ambiguous/missing matches. It preserves session identity and parent account/model/permission, with on-request permission when parentless. Optional resume reserves ownership first; thrown reservation errors propagate, while an ordinary non-acquisition returns an attached, undispatched record.
- Recovery filters direct children only for a child runtime, orders deepest first and preserves ties, skips current dispatches/waiting agents, resumes transcript-bearing non-cancelling agents with the exact crash prompt, and otherwise checks live/superseded ownership before dead-child settlement. Missing journal entries do not block recovery.
- Waiting attachments construct before confirming runtime; restore-generation changes or rejected confirmation abort/dispose rather than prompt. Construction failure finalizes with runtime_spawn_failed; publication failures propagate.

Proof: runtime spawn/attach/recovery tests; five-vector public profile fixture; archived path/metadata fixtures; `attach_resume_propagates_runtime_reservation_failure` uses a real SQLite trigger after attachment admission and checks the error, retained waiting record and absent dispatch/factory call. It adds no storage algorithm or new oracle scenario.

### Dispatch and terminal publication (1682–1873)

`runAgentSession`, descendant settlement, finalization, cancellation acknowledgement, coordinator publication and exported terminal-outbox delivery map to `dispatch_runtime.rs` and `lifecycle_runtime.rs`.

Construction/admission, generation guards, lease-loss abort, store abort handler, live handle/transcript publication, previous-message capture, prompt, detached cancellation and descendant wait precede completion. Cancellation acknowledgement precedes completed/failed settlement. Steering-pending completion drains coordination and rejects missing/ineffective drains. Error handling settles descendants without the cancelled signal before terminalization. Lease/store registrations and live handles are removed before awaited disposal. Coordinator/transcript/terminal-outbox failures propagate through Result; asynchronous rejected dispatches reach the shared uncaught authority after cleanup.

Proof: real spawn and terminal-notification tests, transcript-failure-before-prompt test, current-turn/error/UTF-16 child-response cases, cancellation/descendant ordering and terminal-artifact-root tests. [Descendant settlement](descendant-settlement.md), [detached cancellation](detached-runtime-cancellation.md) and [terminal outbox](terminal-outbox-delivery.md) retain their own full boundary proofs.

### Listing and mailbox (1875–2136; 2635–2676; 2910–3119)

`listAgents` and formatting map to `viewer.rs`; active descendants vs all active agents, empty parent filter, singular/plural header, JSON-quoted display names and store order are retained.

Send/contact-parent/current-sender helpers, failed transport handling, mirror binding/disposal, pending lifecycle scans, store references, recipient routing and empty direct/parent messages map to `mailbox_runtime.rs`. The audit covers identity-unavailable, local parent/child, explicit session mismatch, main/supervisor, remote relay, missing transport, durable failed status, local-only model-tool callback and exact target-bearing error/success text. Transport rows refer to canonical store content, never copied bodies. Lifecycle mirroring uses frozen detached/suppressTerminalNotification gating, not an extra transport scan. Parent routing uses runtime parent identity, not old transcript headers. At pin 258073c32, an attached agent with no `parentId` targets `main`; an explicit empty parent remains empty, and persisted target validation matches. Observer failures return to the store's existing diagnostic boundary.

Proof: runtime canonical mailbox delivery/parent-contact/callback/route-error/empty-session/parent-header/detached-mirror tests, `attached_parent_contact_uses_runtime_parent_identity_not_legacy_header`, drift observer regression and existing deterministic registration/list cases. [Route](session-message-route.md), [mailbox-tool](mailbox-tools.md), [control DB](session-control-db.md) and [multi-agent store](multi-agent-store.md#re-pin-258073c32-attached-parent-contact-and-wait-scans) retain frozen persistence proof.

The 258073c32 messaging delta rejects a completed direct child before it can mutate either mailbox. The direct and explicit-session routes return the exact closed-agent error and leave both queues unchanged. `agents_core_runtime::send_agent_message_rejects_completed_direct_child_without_queueing` passes 1/1. Storage-side main-child addressing is assigned to the storage2 lane.

`agents_core_runtime::main_route_rejects_attached_child_session_and_keeps_direct_child_delivery` passes 1/1. It proves queued offline main delivery, rejection of `main`/`supervisor` after a child-only listener appears, unchanged queues on rejection, and continued child-ID delivery. This closes the current-pin `messaging.ts` module audit together with the completed-child no-mutation test; the shared persistence and IPC formats remain covered by their reciprocal traces.

### Wait notifications and coordination (2138–2524)

Wait wake variants, watcher, exported wait/consume functions, coordination recipient/claim/channel helpers, terminal notification listing/consumption and in-flight predicate map to `wait_runtime.rs` and `shared.rs`.

The watcher captures active-agent order and the latest model-request deadline. At pin 258073c32, pending notices are read from mailbox rows in mailbox order; wait keeps the first non-waiting notice per agent, reads only referenced agent rows, maps aborted agents to failed notices and excludes explore consultations. Wait setup reads non-terminal agents once and excludes explore consultations. Terminal reads precede steering/coordination/timeout wakes. Empty tracked sets, pre-abort, 3-second reconciliation/polling, terminal-first deadline ticks, error wakes, cancellation and subscription cleanup are retained. Reconciliation and terminal projections share the configured artifact root and timestamp. A timed-out slice leaves agents running.

Consumption preserves supplied wake prompts, durable mailbox claim receipts, release-on-preparation-error, channel pagination/cursor advancement and remote-origin filtering. Bridge wait releases claims; accepted tool input owns durable delivery. Commits `5714786ec` and `da7a60917` require terminal-outbox projection before the initial pending-notice lookup and before an Agent wake is consumed; Rust calls `deliver_terminal_outbox_for_store` at both boundaries. The `a47cd475b` `threadId` delta now flows from canonical mailbox rows through `RuntimeMailboxMessage`, and the lifecycle filter uses the store reference ID, kind, thread ID and body. The consultation filter from `df4a747ef` remains active. None/cancelled/error/unavailable/steering output remains unchanged.

Proof: `wait_agent_projects_terminal_outbox_committed_before_wait_starts`, `wait_agent_projects_terminal_outbox_committed_while_waiting`, and `consume_agent_wake_projects_terminal_outbox_before_consumption` cover both projection boundaries; `wait_agent_matches_aborted_agent_to_its_failed_notification` covers aborted notices; `wait_agent_excludes_explore_consultations_before_and_after_completion` covers consultation isolation. `repin_control_mailbox::lifecycle_thread_id_roundtrips_both_ways_and_stays_pending_on_coordination_take` proves the thread ID wire value in both directions and excludes lifecycle notices from coordination delivery. Frozen cases are in `multi-agent-extension.test.ts`, `wait-agent-notifications.test.ts`, and `runtime-mailbox.test.ts`. Post-merge tests pass: wait behavior 6/6 (`/tmp/pi-rust-repin2/ext-a2/merged_wait_agent_green.log`), thread-ID reciprocal/filter 1/1, notification performance 2/2, and ordered terminal wake 1/1 (`/tmp/pi-rust-repin2/ext-a2/merged_ordered_wake_green.log`). VERIFIED: the earlier ordered-wake failure was caused by epoch `updatedAt` fixture data; control-DB retention removed those terminal rows before read, and the current-timestamp fixture passes. The tracked-agent error-wake test passes. See [multi-agent store](multi-agent-store.md#re-pin-258073c32-attached-parent-contact-and-wait-scans). The whole extracted `wait.ts` audit remains open.

### Cancellation, steering and desktop notifications (2526–2633; 2678–2908)

Exported cancellation/steering/wakeup functions and private close/steer helpers map to `control_runtime.rs`; waiting notification creation/replacement/transition/closure maps to `dispatch_runtime.rs`.

Cancellation walks active descendants in reverse and suppresses detached descendant terminal messages, then handles the target. Owned runtimes request cancellation, publish, safely abort and await the shared dispatch only up to the configurable timeout; timeout does not drop the actual running dispatch, and a rejected dispatch remains an error. Non-owned runtimes use the persisted detached cancellation authority.

Steering checks existence/activity, coordinator/persistence/ownership/process/actor/session/transcript authority, then publishes the coordinator message and notifies waiters. Interactive steering uses next_model_call and stores `fromUser: true`; tool steering uses runtime sender identity and leaves the marker absent. The runtime mailbox carries the marker through canonical JSON, formats the body without a coordination envelope, and delivers it with `inputSource: "interactive"`. `agent_session_runtime_mailbox::selected_agent_steering_reaches_child_as_interactive_user_message`, the steering persistence oracle, and the formatter differential cover this path. Desktop notifications are limited to pending input-needed system threads; old handles/subscriptions are closed on replacement, transition or non-waiting dispatch completion. Notifier/close errors use the shared frozen-style console reporter.

Proof: configured 17ms timeout/rejection regression, owned cancellation and detached tree tests, steering unknown/identity tests, existing [model-tool](agent-model-tool.md) and desktop-notification callback tests. Native notifier callbacks use the Rust-native extension contract.

### Registration and shutdown (3121–3326)

Store resolution, stop-dispatch cleanup, exported register/default functions and lifecycle hooks map to `runtime.rs` and `registration.rs`. Main model_request_start records the clock; agent_end/session_start clears it. Main session_start binds the mirror then recovers. The child `spawn_agent` tool binds that mirror only outside child runtimes, so a child call cannot redirect lifecycle notices into the child context. Shutdown always disposes the mirror, but reload/child shutdown does not stop shared parent dispatches. Main quit invalidates generations, aborts owned/unowned handles, closes waiting notifications and clears handles/dispatches. Tool and command registration order, exact metadata, mailbox/question/model adapters and shared store are retained; registration failures propagate immediately.

Proof: full existing registration differential; real frozen/native child/reload/main shutdown test; model-request wait-slice test; late-registration rejection test. `rejected_child_spawn_tool_call_does_not_mirror_lifecycle_notifications_into_the_child_mailbox` invokes the child `spawn_agent` tool, then publishes a recent terminal notice and verifies that no runtime mailbox message targets the child requester. This covers a rejected spawn invocation; it does not claim a successful nested consultation. Re-pin 258073c32 keeps `src/index.ts` as the export facade, then calls `registerRenameAgentTool` after the runtime default. Rust `multi_agent_extension` registers core, viewer, mailbox, then rename; `registration_exposes_the_source_tools_and_commands` asserts the full tool set and that `rename_agent` is last. The `mod.rs` public modules and `runtime` exports provide the native API surface.

## Removed source-absent surface

`parent_agent_journal.rs`, its module export, dispatch journal wrappers/constants/terminal predicate, journal writer/compaction refresh/recovery scans and four obsolete journal tests are deleted. The frozen runtime neither writes agent_start/agent_complete records nor gates spawn/recovery on them. Existing JSONL readers of historical records outside this runtime remain unchanged. The failed-mailbox constructor remains a shared implementation helper for the three current frozen empty-message literals, not an old frozen module contract.

The historical split-source tables and claims of missing browser wiring, journal admission, surrogate dropping and timer-crash behavior have been replaced by this common-pin map.

## DISCREPANCIES and standing gaps

- **DISCREPANCY — completion after stale UI:** frozen notifyBackgroundDispatch has no catch on its continuation; invalidating the runner before completion logs the lifecycle observer failure and then rejects through the process uncaught boundary. Native preserves both diagnostics; it does not silently suppress the completion error. The subprocess test asserts the observer's exact `MultiAgentStore lifecycle notification listener failed: Error: ...` line and final uncaught line. V8 stack frames remain omitted under the standing approval.
- **DISCREPANCY — cancellation reason/timeout result:** the owned source path does not forward its reason to requestCancellation and never consumes settledBeforeTimeout. Native keeps the same behavior: return the latest snapshot after settlement or timeout; do not invent terminalization or a timeout error. Detached cancellation still forwards its reason.
- **gap:** pathological/wrong-typed/exotic JSON, OS/runtime fault shapes, numeric extremes, Node/V8/libuv scheduling/identity oddities and Windows-only branches follow AGENTS.md; no new API/carrier/fallback or adversarial hunt was added. Generated unique IDs avoid the old dispatch-map promise-identity distinction on realistic paths.
- **gap:** JavaScript shared-reference mutation and promise/microtask timing are outside the approved owned-value/native-extension contract; existing lossless UTF-16 and JSON carriers remain intact. Native callbacks do not emulate JS realm objects.

## Final proof ledger

Code baseline `5f1fa82a8`; successor changes `2daca5441` (remove old journal), `6a8c5ade5` (observer diagnostic) and `795776802` (attachment reservation propagation). Parent `1e9e576a7` merged as `e97b6f691`. Final documentation does not invalidate these commands' code scope.

| Command / exact scope | Result / artifact |
| --- | --- |
| `cargo test -j3 -p pi-coding-agent --test suite_core_1 background_construction_failure_preserves_frozen_utf16_notification -- --nocapture` | PASS, 1; `/tmp/agents-core-3-background-green.log`; pending handoff UTF-16 fix now GREEN |
| `cargo test -j3 -p pi-coding-agent --test suite_core_1 agents_core -- --nocapture` | PASS, 52 after both corrections; `/tmp/agents-core-3-runtime-final.log`; includes existing deterministic/registration proof; supersedes the 55-case run before four obsolete tests were deleted and one new regression was added |
| `cargo test -j3 -p pi-coding-agent --test agents_core_session_factories --test agents_core_end_to_end --test agents_core_drift -- --nocapture` | PASS, 19+1+5; one subprocess-only helper ignored by ordinary discovery but invoked by its parent; `/tmp/agents-core-3-factories-drift-green.log` |
| `cargo test -j3 -p pi-coding-agent --test agents_core_end_to_end -- --nocapture` | PASS, 1 after the parent AgentSession merge; `/tmp/agents-core-3-merged-e2e.log` |
| `cargo test -j3 -p pi-coding-agent --test suite_core_5 terminal_outbox_delivery -- --nocapture` | PASS, 6; `/tmp/agents-core-3-artifact-green.log`; an earlier invocation used the retired standalone target and ran no tests |
| `cargo test -j3 -p pi-coding-agent-extensions --lib tracked_read_failure_tests -- --nocapture` | PASS, 2; `/tmp/agents-core-3-wait-watchers.log` |
| Protected strict no-emit compiler, all three existing agents-core oracle fixtures, shared source-tsconfig builder, pinned compiler, source TypeScript type mapping, approved ES2024 target/lib | PASS; `/tmp/agents-core-3-oracle-typecheck-green.log`; duplicate deterministic fixture type member removed after strict RED; no source bytes or runtime oracle scenarios changed |
| `cargo check -j3 --workspace --all-targets` | PASS before each code commit and after merge; `/tmp/agents-core-3-{cleanup,mirror,attach,merged}-check.log` |
| `cargo clippy -j3 -p pi-coding-agent-extensions --all-targets`; scoped coding-agent clippy for suite_core_1/factory/drift/e2e targets | Warning-mode PASS; existing warnings remain, zero diagnostics overlap successor changed lines; `/tmp/agents-core-3-{extensions,tests}-clippy.log`, `/tmp/agents-core-3-clippy-owned-lines.log` |

`cargo fmt --check`, `git diff --check` and `python3 scripts/source-inventory.py` pass at closure; locked inventory stays 686 rows / 186,679 lines. Manual Rust/TS changed-line readability audit found no introduced issue; no numerical complexity claim. No agents/models were spawned, no PLAN.md committed, no live provider/network/push/deploy used. Independent/workspace-wide acceptance stays with main per the lane task.

## Re-pin 293fea626 (RPC/misc lane)
516a16e07: `messages.last` returns signed public narration but not private thinking, with existing newline joining and 2000 UTF-16 unit clipping. `repin5_messages_last_includes_signed_narration_not_private_thinking` runs native and frozen bridge handlers.

Delta audit 2026-11-29: the lifecycle mirror retires its subscription when the bound ctx is stale instead of reporting listener errors (7510bf058). Proof: `stale_lifecycle_mirror_retires_without_listener_errors`.
- Bug-hunt fix (w38): cancel details omit `reason` when none was supplied (frozen `undefined`). Test `cancel_agent_reports_finished_agent_without_mutating_it`.
