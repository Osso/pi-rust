# Agent session runtime

Port the whole frozen `core/agent-session-runtime.ts` at the common pin. [Source branches, migration and proof](../porting/traceability/agent-session-runtime.md).

## What it must do

- [x] The factory DTO carries `Option<SessionStartEvent>`, not flattened reason/previous fields. Initial creation preserves absent or explicit events unchanged; replacement operations supply their frozen event. Main, examples and the convenience factory forward it to SDK binding. Do not synthesize an initial event at the runtime factory boundary.
- [x] A prepared tool-result cwd relocation prevents a later session replacement from starting until activation releases the lifecycle transition.
- [x] When an extension cancels a before-fork of a user message, return that message's selected text and keep the current session.
- [x] Fork a persisted session with the live runtime cwd, even when its transcript header records the previous cwd.
- [x] Reopen persisted sessions with the outgoing manager's explicit control DB for resume, in-process restart, non-root persisted fork and import. On resume, persist an explicit cwd override instead of stale indexed cwd before validation. An in-place import without an override uses indexed cwd instead of a stale header. The replacement factory receives the DB and resolved cwd. [Approved delta](../porting/deltas/reopen-session-cwd.json).
- [x] For an in-memory fork or clone, emit shutdown before changing the shared session manager; the shutdown callback must observe the outgoing branch for both `Before` and `At` positions. `in_memory_fork_tears_down_before_mutating_the_shared_session_manager` covers both paths.
- [x] Keep the transcript at its current path between cwd-relocation preparation and post-batch activation; move it and its control data only during activation.
- [x] Preserve queued steering and follow-up messages across cwd relocation, keeping each message in its original queue. `relocation_preserves_queued_steering_and_follow_up_messages` checks queue contents; `relocated_follow_up_is_sent_once_after_the_relocated_turn` checks actual delivery exactly once.
- [x] Missing import paths retain `SessionImportFileNotFoundError` name, message and `filePath` through the existing callback carrier. Interactive recovery checks the retained error type, not its message prefix; a later ordinary factory failure with similar text remains fatal.
- [x] Import basename collisions preserve the existing session file and write the imported session to the next free `-N` filename.
- [x] If the imported session's cwd is invalid and no override is supplied, remove the failed destination copy before returning the error; preserve the source and allow a retry with a valid cwd override. `failed_import_with_missing_cwd_removes_copy_and_allows_retry` passes 1/1 (2026-11-26).
- [x] Serialize all lifecycle transitions in frozen FIFO order, release after failure, and release prepared relocation before continuing the replacement session.
- [x] Invoke before-invalidate, before-process-restart and rebind hooks at their frozen boundaries; interactive mode uses that authority instead of partial session adoption.
- [x] Match reload, working-directory recovery, archived resume/trust propagation, restart cleanup and creation/teardown side effects.
- [x] On reload, keep current active tools and restore only default names absent from the prior registry; `initialActiveToolNames` `undefined` differs from a supplied empty list.
- [x] If another live runtime owns the target session, fail before teardown with `SessionOpenElsewhereError`; interactive resume rethrows it for error display instead of treating it as a missing-CWD or fatal runtime error.
- [x] Reject runtime reload while a response streams or compaction runs. Keep the operation active and return the frozen error for the matching state.
- [x] Restart resolves trailing pending calls before its notice: first matching detached job wins, restart_self succeeds, other unfinished calls receive an interruption error. Resume handoff clears CLI provider/model/thinking overrides; empty session handoffs and empty notices are rejected/skipped like frozen. [Source/proof](../porting/traceability/self-restart.md).
- [x] Restored-session continuation returns true for a trailing `self_restart` notice with `details.interruptedRun === true`, even when the previous input is custom. False or absent markers use the normal message rules. [Traceability](../porting/traceability/agent-session-continuation.md).
- [x] A length-stopped assistant response is terminal, even when it contains tool calls; those calls did not run.
- [x] Capture streaming state before restart teardown, pass it to the process-restarter options, and store it in the details of an in-process `self_restart` notice.
- [x] The default process restart carries this flag through `SelfRestartRequest`, the exec environment, and the persisted notice so the next process can continue. [Process proof](../porting/traceability/self-restart.md#re-pin-258073c32-interrupted-run-marker).
- [x] Teardown emits shutdown, invokes beforeInvalidate, removes an abandoned empty session, then disposes that captured session. Do not pre-abort or add queue_update events; failures stop subsequent steps. Real frozen/native queue-event RED drives this correction; the source/native queue-event proofs pass.
- [x] On quit, provide `closeTranscript` to shutdown handlers. It disables inbound coordination, waits the active turn-start and mailbox-delivery gates, then stops transcript persistence. Other shutdown reasons do not receive this callback; runtime and deletion-order tests pass.
- [x] Retain the startup idle-session archive task and await it during disposal, even when teardown fails. `dispose_waits_for_startup_archive_after_teardown_fails` proves the failure path.
- [x] 4b recovery: beforeRun on idle continue, prompt and registered commands; replacements forward to the new session, releasing the original prompt permit. afterTurn runs before unchanged restriction/prepared-relocation/duplicate/previous stop checks. Runtime repairs process cwd, emits the frozen custom notice and relocates before run or prepares after turn. Callback throws retain raw values/native properties through AgentSessionError. Node cached previous-path notices follow the approved [native cwd gap](process-cwd.md). Genuine continue RED→GREEN, source/native prompt/command/streaming/error cases, real-turn activation and isolated physical-cwd visible-notice proof are recorded in the [4b matrix](../porting/traceability/agent-session-runtime.md#4b-recovery-checkpoint-2026-10-23). Whole-module acceptance is recorded in traceability.
- [x] Bounded4d: detach all registered tools before restart; persist active model/thinking before beforeProcessRestart; transfer metadata DB before new-session factory; restore archived switches after outgoing-manager DB validation; forward supplied project-trust UI through runtime/main/interactive. The historical persisted-restart lost-DB discrepancy is superseded by the approved `ebf931b92` fix. Source/native matrices and completed callback work are recorded in [traceability](../porting/traceability/agent-session-runtime.md#bounded4d-checkpoint).
- [x] If an absolute cwd relocation starts after the physical process cwd is deleted, resolve the target without a cwd syscall, repair process cwd before invalidating the old session, and preserve the frozen result. `runtime_restart::relocation_repairs_deleted_physical_cwd_before_invalidation_like_frozen` compares the pinned runtime oracle with an isolated native subprocess and passes.
- [x] beforeProcessRestart/setup/withSession reject at their frozen await boundaries, preserving original error/value and setup writes while skipping later steps. Setup receives the live `SharedSessionManager`, so writes before and after an await remain visible even on rejection. Do not clone/publish manager snapshots or hold its lock across awaits. Shared extension adapters must not recover outside runtime. Interactive switch/fork preserve withSession, fork defaults Before and applies frozen editor/pending-summary success state.
- [x] Preserve existing standalone/noSupervisor rejection boundaries, common-pin fork behavior and native CallbackError projections during re-port.
- [x] Service creation preserves an SDK-supplied false value for boolean extension flags; a bare/string-valued flag keeps the frozen true behavior.
- [x] When `ModelRegistry.getError()` returns a message during service creation, append one non-fatal `warning` diagnostic with the `models.json error: ` prefix; the CLI reports it once through runtime diagnostics.

## How it works

- [Runtime traceability](../porting/traceability/agent-session-runtime.md)

## Implementation inventory

- `crates/pi-coding-agent-core/src/core/agent_session_runtime.rs` — current session and lifecycle authority.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs` — native UI lifecycle consumer.
- `crates/pi-coding-agent/src/modes/{extension_actions,print_mode,rpc/rpc_mode}.rs` — non-interactive runtime consumers.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_session_runtime.rs` — real runtime lifecycle and replacement behavior, including queued-message relocation and exactly-once delivery, failed-import retry, and in-memory fork/clone teardown ordering.
- `core::agent_session::reload_active_tool_tests::reload_active_tool_names_add_only_new_defaults_allowed_by_initial_configuration` — ordered default-name restoration and `None` versus `Some([])`.
- `ui_tests::resume_open_elsewhere_error_is_returned_before_current_session_teardown`, the focused interactive `resume_` tests, and `suite_session_1::repin_storage_control_eligibility` — typed open-elsewhere refusal before teardown; both focused filters pass 4/4 (2026-11-26).
- `crates/pi-coding-agent/tests/support/runtime_restart.rs` — isolated physical-cwd deletion and relocation behavior, persisted restart results against the pin and approved delta.
- `crates/pi-coding-agent/tests/support/runtime_reopen_cwd.rs` and `oracle/reopen-session-cwd-oracle.mts` — native persisted replacements, the historical failures, and bidirectional metadata proof against the pin and the approved delta.
- `oracle/agent-session-runtime-gate-oracle.mts` — actual frozen prepare/new/activate gate differential.
- `oracle/agent-session-runtime-rebind-oracle.mts` — held rebind and worker/owner FIFO characterization.
- `ui_tests::reload_body_matches_frozen_loading_settings_status_and_raw_failure` and `oracle/interactive-reload-body-oracle.mts` — bounded interactive runtime reload body success/raw-failure proof; pending branches remain explicit in traceability.

## Known gaps (current cycle)

- [x] Whole locked718-line module accepted at the user-observable bar; current whole-module audit combines actual-source, process/persistence and native API proofs.
- [x] Explicit UI-thread hook dispatch and removal of partial `adopt_session`; worker activation and interleaved worker/owner rebind ordering proven.
- [x] UI-specific reset/restart rendering and resource binding branches are closed in the interactive-mode row: [whole-module closure](../porting/traceability/interactive-mode.md#whole-module-closure-2026-10-25).

## Out of scope

JavaScript shared-reference identity follows the project approval except where frozen built-in consumers depend on mutation. Existing approved platform gaps remain unchanged.

## Prompt steering completion

A prompt completes tracked runtime-mailbox steering only after its actual agent run settles, including failure. A prompt that only queues input, is handled by an input extension, or fails preflight must not complete an active steered worker. The final result reflects the completed turn, not an earlier assistant reply.
