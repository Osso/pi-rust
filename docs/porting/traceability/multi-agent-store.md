# `coding-agent/src/core/multi-agent-store.ts`

## Historical whole-module audit checkpoint (4f9e6f8a4, 2026-10-25)

The 1467-line pre-re-pin module's exports, public/private methods and realistic branches were mapped below and in the storage-3 correction sections. That checkpoint closed the old store row only; current-pin acceptance is recorded in the re-pin sections.

| Capability | Current proof |
|---|---|
| Subscription lifetime, live dispatch, local catch/log, one-shot abort | Six live-membership scenarios; nine throw subprocess cases; original abort callback matrix |
| Snapshot publication, selected/active views, descendants and lifecycle guards |28 common-pin store/repin behavior tests; current operation script covers missing-parent fallback and empty-parent preservation. See the re-pin proof below. |
| Metadata, slot ordering/conflicts, models/current activity and copied values | Operation script, source slot matrix, model/activity ownership fixtures,33 copy/path/exact-JSON scenarios |
| Mailbox construction, expiry, delivery/failure/consumption and lifecycle notices | Public/canonical byte matrix, controlled creation-age/peer-deletion cases, native lossless mailbox six-test group |
| Persistence binding, restore/reset, counters, original callbacks/errors | Source single-clock/partial-state matrix, TS-written/native-read records, native writes/TS readback, three restore/persistence regressions |

Current all-target workspace check passes at27f88577b (same store implementation as29853940a); warning-mode storage Clippy and protected fixture types pass. Exact outputs are in `/tmp/storage3-proof-ledger.md`. Runtime/adversarial/numeric exclusions and owned-return behavior follow the standing approvals; no new waiver.

## Storage-3 snapshot JSON ordering (2026-10-25)

Actual-source RED `/tmp/storage3-store-agent-wire-red.log` shows root account position and nested copyAccount order loss. Main approved order-only metadata in the existing AgentNode and mechanical constructor initialization. `key_order` holds original object-path key sequences (empty path is root), never duplicate JSON values. Raw control writes preserve these paths; copyAgent drops only rebuilt-object/subtree orders so raw writes and store copies remain distinct. Snapshot copying appends the frozen optional-field copy order, even when a value is currently absent, so later metadata publication retains those positions. Fixed-copy account/result/worker/transcript/event-stream DTOs emit frozen constructor order; permission/model/activity/error/slot/worktree preserve input order. Main-thread snapshots retain their distinct constructor/permission order. Value equality ignores order metadata; wire tests assert exact JSON strings. Replacement metadata clears only the replaced child's prior order. At29853940a the three copy tests pass33 source/native scenarios (20 path/reference outcomes and13 root/nested JSON wire cases); `/tmp/storage3-store-agent-wire-green.log`. Intersecting operation script, five repin-store, three persistence/reset and six lossless-mailbox regressions pass. Warning-mode storage Clippy passes75 inherited diagnostics with zero changed-line warnings; protected strict fixture types pass. The initial Biome check flagged import sorting only, corrected without semantic changes.

## Historical Storage-3 parent guard (2026-10-25; superseded)

That checkpoint matched the source before the current pin. It followed truthiness and treated both missing and empty parent IDs as `parent_not_found`. Do not use it as the current contract.

## Re-pin 258073c32: attached-parent contact and wait scans

VERIFIED: `multi-agent-mailbox-state.ts::contactParent` uses `current.parentId ?? "main"`; an absent or null parent targets `main`, and an empty string remains empty. `multi-agent-mailbox.ts::readParentRequestTargetSnapshot` validates the persisted target with the same nullish fallback. Rust now maps `None` to `main`, preserves `Some("")`, removes the obsolete `ParentNotFound` result, and accepts only the exact persisted target in `read_parent_request_target_snapshot`.

VERIFIED: `f2a70894c` derives pending lifecycle notifications from mailbox rows in mailbox order, reads only referenced agents, reads non-terminal agents for wait setup, and checks live mailbox IDs with one query. The current wait path keeps the first non-waiting notice per agent, filters `exploreConsultation`, and treats an aborted agent's failed notice as terminal. Rust uses `IndexMap`, `read_multi_agent_agents`, `read_active_multi_agent_agents`, and the bulk `IndexSet` mailbox lookup. The notice list itself does not deduplicate; wait selection does.

Proof: `differential_multi_agent_store::store_operation_scripts_match_the_pinned_typescript_module` passes 1/1; `multi_agent_store::contact_parent_defaults_missing_parent_to_main_and_keeps_direct_parent` passes 1/1; `repin_multi_agent_store::attached_parent_contact_and_explore_marker_roundtrip_both_ways` passes 1/1 for source-written/native-written attached and empty-parent rows; `agents_core_runtime::attached_parent_contact_uses_runtime_parent_identity_not_legacy_header` passes 1/1. Wait performance tests pass 2/2 with 7,000 terminal history rows, 141 pending terminal notices, an aborted notice, and an explore consultation; the active explore consultation does not keep wait open. Targeted Clippy passes for `pi-coding-agent-storage`, `pi-coding-agent-extensions`, and `pi-coding-agent` with `-D warnings`.

VERIFIED (2026-11-24): `tracked_terminal_wake_preserves_captured_agent_order` seeded terminal agent JSON and SQL rows with 1970 `updatedAt` timestamps. Reopening the control DB runs schema retention cleanup, which deletes expired terminal rows before the ordered lookup. The fixture now uses one current ISO timestamp for both fields; the unchanged 32-agent captured-order assertion passes 1/1 (`/tmp/pi-rust-repin2/storage5/tracked-wake-final.log`). This was a fixture defect; no production behavior changed.

## Re-pin 258073c32: split modules, owned writes and agent rename

VERIFIED: `16f3340cf`, `7c164d0f0` and `931beffb1` extract selection, snapshots and type declarations from the store; these commits change no TS tests. Their current Rust maps and proofs are in [selection](multi-agent-agent-selection.md), [snapshots](multi-agent-snapshots.md) and [types](multi-agent-types.md). `2b22a0ab6` removes an unused `corrected` restore result; Rust still clears active worker handles during restore. `97f5888e2` factors owned metadata persistence; Rust `persist_agent_metadata` retains ownership checks and update order.

VERIFIED: `bd245c7ea` adds persisted `renameAgent`; Rust maps it to `MultiAgentStore::rename_agent` and `update_multi_agent_agent_display_name`. The store validates the raw name before lookup, trims it, preserves identity/lifecycle/transcript/model/timestamps, notifies update listeners only, and requires persistence. `agents_core_runtime::rename_agent_persistence_roundtrips_bidirectionally_with_frozen_typescript`, `rename_agent_tool_trims_name_and_preserves_child_identity`, and `renaming_terminal_agent_preserves_completion_age_and_restores_name` cover reciprocal rows, active/terminal state, completion age, reload and tool output. Parent decision: ext-a owns this implementation; storage5 found no mismatch and did not change it.

VERIFIED: `f2a70894c` derives pending lifecycle notices from mailbox rows in order and batches live-ID/agent reads. Its changed TS test for 7,000 terminal rows and 140 pending notices maps to `notification_performance_tests::pending_notifications_skip_large_terminal_history`; active explore consultations are also excluded. Tests: `multi_agent_store` 31/31, current-pin operation differential 1/1, wait performance 2/2 and the captured-order test 1/1. `df4a747ef` adds `exploreConsultation`; `AgentNode.extra` preserves the root marker and the wait tests cover terminal/active exclusion. Parent confirms ext-a owns and has landed the full consultation admission/recovery/restart e2e. `3dfb6a1ec` parent-contact routing has reciprocal proof in `repin_multi_agent_store::attached_parent_contact_and_explore_marker_roundtrip_both_ways`.

VERIFIED: Whole-module snapshot audit found that native `AgentNode` decoding dropped unknown nested properties from TS `copyAgent` shallow-spread fields. RED `/tmp/pi-rust-repin2/storage5/snapshot-unknown-nested-fields-red.log` reproduces the loss against the frozen source. `AgentNode.copy_extras` now preserves unknown keys on `error`, `currentActivity`, `lastActivity`, `model`, `permission`, `slot` and `worktree`; serialization merges them before restoring captured key order, and metadata replacement clears extras for the replaced field. Explicit TS reconstructions (`account`, `result`, `worker`, `transcript`, `eventStream` and file references) remain normalized. Proof: `repin_storage_copy_validation` 4/4, `repin_multi_agent_store::shallow_copy_nested_extras_roundtrip_through_frozen_control_db` 1/1 (source writes/native reads and native writes/TS reads with exact DB bytes), and `repin_storage_store_wire` 4/4.

## Storage-3 snapshot and reference copy validation (2026-10-25)

Actual-source RED `/tmp/storage3-store-copy-red.log` shows native publication accepted relative nested snapshot/reference paths, changed state and skipped frozen copy errors. Snapshot ingress/restore now validates result/event/transcript/worker/worktree paths in frozen copyAgent evaluation order. Owned snapshots remain immutable through returned copies, so getters need no new callback/error carrier. Message copies now return Result, validate `file_reference_copy` paths and retain only canonical path/label fields. Existing reference construction shares this typed validator. Publication preserves frozen pre-mutation/pre-clock failure ordering; lifecycle copy failures propagate before listener dispatch. Wrong-typed/exotic JSON reference shapes retain the standing input-gap classification; their decoder reason text can differ.

## Storage-3 live listener membership (2026-10-25)

`repin_storage_listener_membership` compares actual frozen update, transition and lifecycle-notification dispatch after a callback removes a later subscriber or appends a new one. RED `/tmp/storage3-store-membership-red.log` invoked the removed update listener; frozen invoked only the first. Native dispatch now walks monotonic registration IDs in a BTreeMap, retrieving one live listener at a time without a lock across callbacks. This preserves frozen Set removal/append behavior rather than copying the listener set. The six dispatch scenarios pass atcf9a3361c (`/tmp/storage3-repin_storage_listener_membership-green-final.log`); the intersecting callback/state+wire10-test group, nine listener-throw subprocess cases, and three restore/persistence regressions also pass. Warning-mode Clippy passes; one redundant borrow in the mechanical abort diagnostic adapter was fixed atc0f49ae3c, leaving zero changed-line warnings. Strict protected fixture types and Biome pass. Whole-store acceptance remains open.

## Storage-3 callback, clock and state boundaries (2026-10-25)

Actual frozen/native RED `/tmp/storage3-store-state-valid-red.log` reproduced empty DB bindings incorrectly creating persistence, slot projections using binary instead of locale order, slot conflicts selecting HashMap order instead of first insertion, and restore skipping its clock for an existing empty mailbox. Restore now samples once after restoring agents, including empty existing state, and uses that timestamp for every mailbox record. The callback runs without the state mutex held. All six focused source/native callback/state tests pass at13182f321 (`/tmp/storage3-store-callback-green-2.log`); the initial GREEN attempt failed compilation due to a duplicate callback conversion, removed in favor of the existing shared conversion.

`now` returns `Result<JsString,CallbackError>`; store errors retain the existing callback source rather than projecting away original Error/non-Error values. Abort callbacks return Result; a handler is removed before its throw and subsequent abort returns false. API RED `/tmp/storage3-store-callback-api-red.log`; actual frozen abort/outbound baseline `/tmp/storage3-store-callback-source-valid.log` covers null, string, object and coded TypeError at timestamp/put boundaries. The initial source-only probe omitted the frozen tsconfig and failed module resolution; it is not behavior evidence.

Steering publication now has the frozen age/clock guard before state publication and propagates callback failures. Metadata update timestamps keep JsString through canonical JSON and the existing Node SQLite TEXT binding. Mechanical fallout: Result/Ok adapters at clock/abort/steering callers, generic lossless timestamp parameters in the five existing control metadata helpers, and the source runtime.ts2576–2581 abort-safe catch/log adapter. No new persistent carrier, dependency, compatibility path or outside-lane algorithm.

## Storage-3 mailbox JSON ordering (2026-10-25)

Actual source-produced `recordOutboundSessionMessage` exposed two real REDs: public copyMessage JSON and canonical SQLite data used native id-first order instead of their distinct frozen orders (`/tmp/storage3-store-wire-red.log`). Expanded actual-source contact/send-main/send-child/notification/steering matrix also exposes notification canonical ordering (`/tmp/storage3-store-other-wire-valid-red.log`); direct canonical rows already matched before the fix. The native public serializer now uses frozen copyMessage order; private put sites encode direct/outbound/lifecycle constructor order through the existing transient JsObject serialization boundary. No permanent raw/typed duplicate, new carrier/API, dependency or fallback. New tests compare complete returned JSON strings and stored data bytes, not source structure. Current source/native4-test byte matrix passes12 constructor/return boundaries (`/tmp/storage3-store-wire-green.log`, c4c340b0e); protected strict fixture typecheck passes. This fixes a bounded store wire boundary, not whole-module acceptance.

## Lifecycle and transition listener catch boundary — storage-3 (2026-10-25)

The same frozen catch/log/continue boundary at lines1174–1211 also applies to lifecycle-notification and transition listeners. Both native callbacks now return `Result<(),CallbackError>` and log original throws at their own exact source prefixes before continuing. The expanded existing child-process fixture passes all3 listener kinds × string/null/object throws (1 parent/9 child cases at9900fc88b, `/tmp/storage3-store-listeners-green.log`): actual frozen baseline `/tmp/storage3-store-listeners-source.log`; native API RED `/tmp/storage3-store-listeners-api-red.log` rejected Result callbacks. Waiting, registration, desktop notification and mailbox mirror callers gain only `Ok(())`/early `Ok(())` adapters, preserving their prior local error handling; no outside-lane algorithm changes.

## Update-listener catch boundary (2026-10-25)

`AgentUpdateListener` and `subscribe_agent_updates` now return `Result<(), CallbackError>`. The store catches each rejection, logs `MultiAgentStore agent update listener failed:` with the shared original-throw console formatter, and continues remaining listeners and publication, matching frozen lines1202–1211. `repin_store_listener_failure` compares actual frozen/native state, subsequent-listener revisions and captured stderr for string, null and object throws. API RED `/tmp/storage2-listener-red.log`, frozen baseline `/tmp/storage2-listener-frozen.log`, GREEN `/tmp/storage2-listener-green.log` (1 parent test, 3 child processes). Core deferred-terminal retry propagates its original finalizer error into this catch (the temporary bool drain sink is removed; [proof](terminal-outbox-delivery.md)). Agents-core wait, interactive channel and four test consumers return `Ok(())` mechanically; no callback panic wrapper or unwind catch remains on this boundary. V8 stack frames remain excluded under the standing gap.

## Q18 native AgentNode slice

`lossless_agent_node` records native agentType/permission policy, distinct unknown UTF-16 keys and nested values through DTO serialization and store publication. Committed unexecuted while the coding library is blocked. AgentNode now manually serializes/deserializes through `JsObject`/`JsValue`; unknown fields no longer use serde flatten, and agentType/permission policy/SpawnAgent type are `JsString`. Store JSON has no serde scalar JSON path. Native arbitrary JSON removes the invalid `Eq` promise from AgentNode and containing result types; `PartialEq` remains. Agents-core spawn/attach DTOs, snapshot constructors, inherited policy and lifecycle coordinator callers now pass native type/policy/extra fields directly. Settings profile lookup takes `&JsString`, queries the native configured key, and returns raw profile JSON; [settings traceability](settings-manager.md) tracks the source-backed permissive getter correction and its pending GREEN. Policy-to-enum selection is classification only; persisted policy remains native. Interactive caller updates belong to that active lane. The shared extension integration fixture now constructs native credential/session/action values without changing its existing scalar fixture-input helpers. `agent_current_activity_tagged_fields_round_trip_raw_units` reproduced an in-crate RED (`lossless-agent-node-incrate.log`): serde's internally tagged buffering corrupted raw escapes. `AgentCurrentActivity` now decodes directly from the native object, sharing field extraction with AgentNode/mailbox. Both phases and nested Node/store activity are covered; focused GREEN pending. Runtime proof and remaining fixture propagation are pending.

Separate RED-intent gate: `tracked_read_failure_tests::tracked_agent_read_failure_wakes_with_error_instead_of_disappearing` exercises real DB-open failure from wait notified/terminal-check paths. Production `.ok()?` removal remains queued until executable in-crate RED; this is not acceptance evidence.

Integrated model-lane clippy follow-up: native `MailboxMessageCommandResult::Ok.message` is boxed to avoid a304-byte enum for otherwise ≤32-byte variants. Existing serialization dereferences the box, preserving source-visible result shape. Removed five redundant timestamp borrows in control relocation; no behavior or warning suppression added. Exact integrated clippy recheck belongs to the independent verifier.

## Frozen 4f9e6f8a4 repin — bounded proof

Partial integration only; [integration status and open boundaries](../../specs/control-store-repin.md#integration-status--2026-10-21) are authoritative.

The former [canonical JSON UTF16 counterexample](session-control-db.md#canonical-json-counterexample--bounded-regression-now-green) now passes against the actual frozen producer/reader at `65e23c966`; the old public-body RED is no longer a current blocker. This bounded result does not establish all store restoration/serialization or all payload egress. No whole-module acceptance/coverage advancement is claimed.

Terminal summary/error JS trimming now has actual-source RED→GREEN proof in `repin_control_whitespace`, sharing the JS whitespace helper rather than native Unicode trim.

`repin_store_persistence.rs` compares a real TS store restore/subscription probe against Rust: restore clears transition/lifecycle listener sets but retains update subscribers (RED callback counts1/1/1→GREEN0/0/1). Filesystem-blocked DB allocation/listing propagates errors without local-counter fallback; recovery starts at agent_1 and evicts absent rows. Old terminal snapshots cannot mint fresh notifications, compared with actual TS store. `store-reset-green.log`: differential operation script1 + persistence3 pass after final store changes. No broad acceptance command.

`repin_multi_agent_store.rs` RED5→GREEN5 proves original snapshot returned on consume/removal, controlled relative creation age at 24h−1ms / exactly24h, peer-deleted DB rows evicted without failed-message resurrection, nested tool `detail` preserved and persisted top-level `extra.suppressTerminalNotification` enforced on terminal snapshot publication. `repin_control_agents.rs` additionally proves exact-owner model/activity updates visible to the same TS reader, wrong-owner rejection and typed `detail` roundtrip. The updated actual-source `differential_multi_agent_store` operation script passes including optional effective model publication with current activity.

Source-throwing mailbox listing/consume/projection/publication and counter allocation now return `Result`; persistence errors no longer cause local counter fallback or `.ok()` mutation suppression. Mechanical callers propagate through existing error/logging boundaries. No effective-model producer timing parity is claimed: producer callsites pass absent optional model until their later module-group port.

Remaining: full cross-state reverse-init/mutation and exact schema migration acceptance. Restore/listener/error and reciprocal fixtures above provide bounded evidence, not whole-store acceptance. DB finalization/dead recovery, steering take/consume and retained cleanup have bounded dedicated evidence in [control DB traceability](session-control-db.md). Historical proof below is not renewed whole-module proof. Coverage row unchanged.

Runtime durability remains blocked at the [delivery boundary](../../specs/control-store-repin.md#integration-status--2026-10-21); these fixtures authorize no deployment or live-state use.

Historical source: `packages/coding-agent/src/core/multi-agent-store.ts` (1467 lines) at `4f9e6f8a4`. At `258073c32`, selectors, snapshots and types are split into separate source modules; current mappings are linked below.
Rust: `crates/pi-coding-agent-storage/src/core/multi_agent_store.rs`.

## Exported symbols

| TypeScript | Rust | Proof |
|---|---|---|
| `AgentLifecycleState` | `AgentLifecycle` | store tests, differential script |
| `TerminalAgentLifecycleState` | `TerminalAgentLifecycle` | `publish_terminal_outbox_snapshot` branches |
| `SteeringCheckpoint` | `SteeringCheckpoint` | steering tests |
| `MailboxMessageKind` / `Status` | `MailboxMessageKindValue` / `MailboxMessageStatusValue` | mailbox tests |
| `AgentActivity`, `AgentCurrentActivity`, `AgentCurrentActivityOwner` | `AgentActivity`, `AgentCurrentActivity`, `AgentCurrentActivityOwner` | `publish_agent_current_activity` tests |
| `AgentFileReference`, `AgentResult`, `AgentError` | same names | store + control-db tests |
| `AgentWorkerAdapter`, `AgentTranscriptMetadata`, `AgentEventStreamMetadata` | `AgentWorkerAdapter`, `AgentTranscriptMetadata`, `AgentEventStreamMetadata` | transcript tests |
| `AgentNode` / `AgentSnapshot` | `AgentSnapshot` | every store test |
| `SpawnAgentInput` | `SpawnAgent` | `lifecycle_coordinator::prepare_child` |
| `SpawnChildAgentInput`, `AttachSessionAgentInput` | composition via `SpawnAgent` + `AgentOrigin` | `create_attachment` / child tests |
| `AgentMailboxMessage` | `AgentMailboxMessage` | differential store script |
| `SendSteeringInput`, `ContactParentInput`, `SendMailboxMessageInput` | same names | differential store script |
| `ParentContactResult`, `MailboxMessageCommandResult`, `AgentMetadataCommandResult`, `AgentTranscriptCommandResult`, `AgentViewSelectionResult`, `ActiveAgentTargetSelectionResult` | matching Rust result enums with explicit `Serialize` for TS `{ ok, error, ... }` shapes | differential store script asserts parsed JSON equality per step |
| `AgentCommandResult`, `SpawnChildAgentResult` | TS-only exported type unions; the former is used by the stale-revision type helper and the latter has no in-repo value consumer at this pin | Type-only mapping; Rust APIs use their existing result/error types |
| `MultiAgentStoreOptions` | `MultiAgentStoreOptions` | `now` injection used by differential |
| `AgentLifecycleNotificationListener`, `AgentTransitionListener`, `AgentUpdateListener` | closure types on `subscribe_*` | `multi_agent_store::notifies_subscribers_for_transcript_metadata_updates`, `abort_handlers_fire_once_and_unregister_on_drop` |
| `AgentSlotProjection`, `AgentRowProjection`, `MultiAgentProjectionSnapshot` | same names | projection tests + differential |
| `MultiAgentStore` (class) | `MultiAgentStore` | see method table below |
| `isActiveLifecycle` | `is_active_lifecycle` | `active_counts_follow_core_lifecycle_state` |
| `formatInactiveAgentSelectionMessage` | `format_inactive_agent_selection_message` | `inactive_agents_are_viewable_but_not_active_targets` |

## Method mapping

`new`/`constructor` → `MultiAgentStore::new`; `fromSessionManager` → `from_session_manager`;
`restoreFromSessionManager` → `restore_from_session_manager`; `getPersistenceTarget`,
`setPersistenceSessionManager`, `invalidateInFlightDispatches`, `getRestoreGeneration` map 1:1.

Every other public method maps to the snake_case Rust method of the same name:

`allocateAgentIdForLifecycleCoordinator`, `prepareSteeringMessageForLifecycleCoordinator`,
`publishLifecycleCoordinatorSnapshot`, `publishTerminalOutboxSnapshot`,
`publishLifecycleCoordinatorSteering`, `publishLifecycleCoordinatorSteeringDelivery`,
`publishAgentCurrentActivity`, `publishAgentModel`, `selectAgentView(WithStatus)`, `selectActiveAgentTarget(WithStatus)`,
`selectAgentSlot(WithStatus)`, `selectActiveAgentSlotTarget(WithStatus)`, `getSelectedAgentId`,
`clearSelectedAgentView`, `getAgent`, `listAgents`, `listDescendants`, `listMailboxMessages`,
`listPendingMailboxMessagesForAgent`, `listPendingLifecycleNotifications`, `markMailboxMessageDelivered`,
`markMailboxMessageFailed`, `consumeCompletionNotificationsForAgent`, `consumeFailureNotificationsForAgent`,
`listPendingLifecycleNotificationsForAgent`, `getProjectionSnapshot`, `listActiveAgents`,
`getActiveAgentCount`, `pinAgentSlot`, `updateAgentTranscript`, `clearAgentSlot`, `contactParent`, `renameAgent`,
`sendMainThreadMailboxMessage`, `sendMailboxMessage`, `recordOutboundSessionMessage`,
`registerAgentAbortHandler`, `abortAgentHandle`, `subscribeLifecycleNotifications`,
`subscribeAgentTransitions`, `subscribeAgentUpdates`.

## Branches

| Branch | Rust | Proof |
|---|---|---|
| Active lifecycle = `running`, `steering_pending`, `waiting_for_input`, `cancelling` | `is_active_lifecycle` | `active_counts_follow_core_lifecycle_state` |
| Slot selection: pinned slot first, else active agent order | `find_agent_for_slot_selection` | `slot_fallback_uses_active_agent_order`, `pinned_slots_preserve_metadata_and_conflict_with_occupants` |
| Revision fences on metadata mutations | `pin_agent_slot`, `clear_agent_slot`, `send_mailbox_message` | `rejects_stale_lifecycle_mutations_and_returns_current_snapshot` |
| Direct messages only between parent/child or main thread children | `can_send_direct_message`, `is_main_thread_child` | `direct_mailbox_messages_require_a_parent_child_relationship` |
| Terminal snapshots record one notification per lifecycle | `retry_or_record_terminal_notification` | `completion_and_failure_notifications_can_be_consumed` |
| Waiting-for-input notifications recorded once | `record_waiting_for_input_notification` | `waiting_for_input_notifications_are_recorded_once` |
| Steering pending → accepted → delivered | `publish_lifecycle_coordinator_steering*` | `steering_messages_move_through_pending_accepted_and_delivered` |
| Restore clears in-flight state and worker handles | `restore_from_session_manager` | `restore_clears_store_when_session_has_no_persisted_state`, `crash_restore_clears_worker_handles_for_active_agents`, `restore_preserves_waiting_notifications_and_mailbox_messages` |
| Persisted counters shared across store instances | `allocate_counter` + `write_multi_agent_counters` | `persisted_counters_are_shared_across_store_instances` |
| Persisted metadata updates survive reopen | `persist_agent_metadata` | `persisted_metadata_updates_survive_reopen` |
| Abort handlers fire once and unregister on drop | `abort_agent_handle` + `AbortSubscription` drop | `abort_handlers_fire_once_and_unregister_on_drop` |
| Restore drops lifecycle/transition listeners but retains update subscribers | `restore_from_session_manager` | `restore_clears_source_listener_sets_but_keeps_update_subscribers` |

## Differential coverage

`crates/pi-coding-agent/tests/differential_multi_agent_store.rs` drives the complete current operation script against
`oracle/multi-agent-store-oracle.ts` with a fixed clock: publishing running/completed snapshots,
listing/descendant queries, view and active-target selection, pinned-slot conflict, slot clear,
transcript update, parent contact, mailbox send/pending/deliver, outbound session record,
projection snapshot, agent-id allocation, completion notification consumption, and final state
reads. Outputs are compared as parsed JSON.

## Pinned 258073c32 main-parent direct-mail route

The new `multi-agent-mailbox-state.ts::sendMailboxMessage` branch accepts an absent `main` recipient only when the sender is a main-thread child. It does not create a synthetic `main` agent row or bypass the existing parent/child authorization when a real recipient row exists. Rust uses the existing `is_main_thread_child` predicate for the same missing-target case; nested children still receive `target_not_found`.

The runtime mapping is explicit: `session_factories.rs::create_child_agent_session_options` stores the current parent session ID as `multi_agent_parent_session_id`; `AgentSession` exposes that ID to the extension context; `mailbox_runtime.rs::resolve_runtime_recipient` maps a `main` mailbox message to `{ agent_id: None, session_id: parent_session_id }`. The main listener uses that same session-keyed address.

The pinned `mailbox-child-to-main-parent.test.ts` passes 2/2 (`/tmp/pi-rust-repin2/storage2/frozen-mailbox-child-main.log`). VERIFIED: `repin_multi_agent_store::main_child_mailbox_persistence_and_parent_ipc_match_frozen_both_ways` passes within the 6/6 storage module group (`test-main-parent-mailbox-final4.log`). It runs the pinned `messaging.ts` and `MultiAgentStore`, compares persisted message bytes and `storeRef` links, and cross-reads runtime IPC in Rust and TypeScript. The native test reproduces `target_not_found` before the store fix. VERIFIED: strict TypeScript checking of the oracle, touched-crate all-target Clippy, and Cargo check pass (`tsc-main-parent-oracle-final.log`, `clippy-main-parent-final.log`, `check-main-parent-final.log`). Formatting, source inventory (846 rows, zero mismatches; `source-inventory-main-parent-final4.log`), and `git diff --check` pass.

## Re-pin 258073c32 persisted rename

VERIFIED: `MultiAgentStore.renameAgent` validates the raw display name before agent lookup, rejects blank/control/line-separator names, returns `not_found` before checking persistence, requires a persisted store, samples the update clock, trims with JavaScript whitespace rules, writes the display name, updates the in-memory snapshot and notifies update listeners. Rust adds only `MultiAgentStore::rename_agent` for this method and calls the existing display-name control-DB writer; it preserves the persisted timestamp and other agent fields.

VERIFIED: `agents_core_runtime::rename_agent_persistence_roundtrips_bidirectionally_with_frozen_typescript` uses the pinned TypeScript store to write a name that Rust reads from the same control-DB row, then uses Rust to write a second name that a fresh pinned TypeScript store reads. Validation, lookup/persistence ordering, clock failure, listener notification and unchanged agent fields are covered by the focused `rename_agent_*` tests. This closes only the rename method; the current `multi-agent-store.ts` re-pin row remains open for its other branches.

## Discrepancies / gaps

- The historical claim that mailbox JSON key order was unobservable was not an approved deviation. Current persistence/wire parity requires the distinct frozen constructor and copyMessage orders; the storage-3 byte-level RED above supersedes that claim. Parsed-value differentials alone do not prove this boundary.
- `private` helpers have no exported symbol; they are exercised indirectly through the public
  methods listed above.

## Re-pin 293fea626 (24ea0bc42, 8490b7f82)
`AgentUpdateListener` takes `Option<&AgentSnapshot>`; lifecycle coordinator steering/snapshot and terminal outbox publication emit the current snapshot even when the previous one is absent. Lifecycle transition and waiting notices retain the existing previous-agent check. `repin5_agent_update_reports_first_appearance`, `rpc_agent_store_updates_emit_the_current_snapshot`, `restore_clears_source_listener_sets_but_keeps_update_subscribers`.
