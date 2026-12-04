# `coding-agent/src/core/session-control-db.ts`

Pinned source: `packages/coding-agent/src/core/session-control-db.ts` at `e731bb033` (234 lines). Rust parent: `crates/pi-coding-agent-storage/src/core/session_control_db/mod.rs`.

## Borrowed serialization and validation of persisted records

Eight writes in `agents.rs`, `mailbox.rs`, `mod.rs`, and `requests.rs` pass an existing object to `stringify_object_lossless`. This removes a record clone and keeps the same JSON writer and SQLite schema. `lossless_runtime_mailbox` checks the stored supervisor payload bytes and the mailbox data prefix before the generated timestamp, including key order and escaped lone UTF-16 units.

Mailbox and agent payload validation borrow the parsed records and preserve the order of the applicable checks: non-object, empty object, legacy fields, then typed validation. Required string checks borrow the exact UTF-16 fields; a returned message still owns its body and IDs. `readMultiAgentState` (`read_multi_agent_state` in Rust) returns the original parsed rows without re-parsing them.

Mailbox and agent result validation checks `fileRefs` without building an owned list. `second_file_ref_validates_path_before_label_without_creating_db` checks the index, error precedence, and absence of a database after rejection against the pin. Reading references still distinguishes a missing field from an empty array.

The detach-mark and active-parent paths parse JSON and validate the persisted object once per retrieved row; the active-parent path validates before checking lifecycle and converts only nonterminal parents to typed snapshots.

For steering delivery, detach marking, and acquired ownership, write the already-typed `AgentSnapshot` to SQLite with its existing Serde serializer directly, without parsing and stringifying the result again.

## Re-pin bf0730a4e exact session queries

| Source module / operation | Rust mapping | Proof |
|---|---|---|
| `session-control-db.ts`: `listActiveSessionMetadataById` re-export | `mod.rs::list_active_session_metadata_by_id` | Compiles via public API in native and reciprocal tests. |
| `session-metadata.ts`: `listActiveSessionMetadataById` | `sessions.rs::list_active_session_metadata_by_id` | `repin_control_exports::exact_session_queries_match_current_source_both_ways` (bf0730a4e): source-written and Rust-written DBs agree on duplicate paths, child rows, exclusion of archives, prefixes and name collisions, and missing IDs. |
| `runtime-mailbox-listeners.ts`: `listRuntimeMailboxListeners(controlDbPath, mainSessionId?)` | `mailbox.rs::list_runtime_mailbox_listeners` (unscoped) and `list_runtime_mailbox_listeners_for_main_session` (scoped) | Same reciprocal test checks both DB writer origins, competing main PID rows, unrelated PID, child-only and missing targets. Existing list proof covers the unscoped API. |

No schema or persisted field changes. Both queries reuse the existing row decoders; exact metadata uses the existing ID index and directory ordering. Scoped listener selection uses the main listener's PID and excludes child listeners. RED: missing exports; GREEN: `suite_core_4` filter `exact_` 6/6 at the new pin, including the reciprocal test.

## Re-pin e731bb033 facade exports

VERIFIED: the pin adds re-exports only; the parent file still contains no database implementation or runtime branches. Each added symbol maps to an existing Rust API or typed error classification.

| TypeScript export | Rust mapping | Current behavioral proof |
|---|---|---|
| `registerTemporaryRuntimeMailboxWaiter` | `register_temporary_runtime_mailbox_waiter` | `repin_storage_control_eligibility::temporary_runtime_mailbox_waiters_match_frozen_agent_scope_and_cleanup_identity`; suite 4/4 |
| `SessionOpenElsewhereError` | `ControlDbError::session_open_elsewhere`; `ControlDbErrorKind::SessionOpenElsewhere` | `live_runtime_owner_replacement_refusal_matches_frozen_and_preserves_state`; same suite |
| `answerEscalatedQuestion`, `listQuestionRequests`, `reviseQuestionAnswer` | `answer_escalated_question`, `list_question_requests`, `revise_question_answer` in `requests.rs` | `repin_control_question_requests`; suite 3/3, including reciprocal answer/list/revision behavior |
| `QuestionAnswerSource` | `requests::QuestionAnswerSource` | `question_answer_source_and_revision_fields_round_trip` |
| `UserQuestion` | `user_questions::UserQuestion` | `repin_control_user_questions`; suite 5/5, including schema and reciprocal reads/writes |
| `listUserQuestions`, `postUserQuestion`, `readUserQuestion`, `recordUserQuestionAnswer` | `list_user_questions`, `post_user_question`, `read_user_question`, `record_user_question_answer` | same user-question suite |

`SessionOpenElsewhereError` is represented by the typed Rust `ControlDbErrorKind` rather than a same-named class. The interactive-mode consumer catch/rethrow belongs to the core-modes lane; this row closes only the storage facade/export mapping.

## Current-pin parent barrel audit (`258073c32`)

The 220-line parent file contains only re-export declarations; it has no database initialization or runtime branches. It names 173 unique values and types. The baseline name-level comparison found 167 direct identifier mappings and 6 unresolved exports. This lane maps `hasPendingRuntimeMailboxMessage` and the five formerly unresolved child exports below. The baseline symbol list is `/tmp/pi-rust-repin2/storage/session-control-db-barrel-audit-final.log`. Name comparison is not behavioral proof for child modules; their rows carry the behavior evidence.

| Previously unresolved TypeScript export | Child source row | Current Rust mapping / proof |
|---|---|---|
| `isSessionRootIndexed`, `markSessionRootIndexed` | `session-metadata.ts` | `sessions.rs`; `repin_control_exports::session_root_index_markers_cross_read_between_frozen_and_native` |
| `removeDeletedSessionsControlData` | `session-relocation.ts` | `sessions.rs::remove_deleted_sessions_control_data`, called by `session_delete.rs`; atomic seven-table and reciprocal deletion tests in the session-relocation section below |
| `SupervisorQuestionAnswer`, `SupervisorReplyRoute` | `types.ts` | `requests.rs`; `repin_control_requests::supervisor_question_routes_and_cancellation_match_frozen_storage_both_ways` and the reply-route section below |

These names were unresolved at baseline; all five now have Rust mappings and row-specific behavior evidence. The Rust parent is `crates/pi-coding-agent-storage/src/core/session_control_db/mod.rs`; it re-exports the mapped storage APIs and runs writable-database schema initialization through `with_control_db`.

## Multi-agent agent updates (`multi-agent-agent-updates.ts`)

The parent barrel exports six write functions; the child module also exports the ownership predicate, current-activity guard, shared updater, compare-and-update helpers, retry constant and type-only records. Rust maps the wrappers to `agents.rs`; its private ownership, guard, metadata patch and compare-and-update functions implement the child-only helpers. The source grep found no consumer of those child-only exports outside this module. `MultiAgentAgentMetadata` maps to a lossless `JsObject` patch, `MultiAgentAgentMetadataRow` to the two selected SQL fields, and `MultiAgentMetadataWrite` to the private `MetadataUpdate` bundle. The retry limit is three in both runtimes.

| Source operation | Rust mapping | Current proof |
|---|---|---|
| Activity, current activity/model, model-only, slot, transcript | `update_multi_agent_agent_activity`, `update_multi_agent_agent_current_activity`, `update_multi_agent_agent_model`, `update_multi_agent_agent_slot`, `update_multi_agent_agent_transcript` | `repin_storage_control_agent_metadata::clearing_last_activity_removes_the_previous_value` compares source/Rust results and stored JSON; `combined_activity_and_model_updates_keep_frozen_field_order` covers the owned activity+model patch. |
| Display name | `update_multi_agent_agent_display_name` | `display_name_update_preserves_the_existing_timestamp_and_matches_frozen_source` compares the source and Rust return/data, checks the DB timestamp stays unchanged, and has frozen TypeScript read the Rust-written row. |
| Missing row, persisted-payload validation, optional runtime ownership, current-activity lifecycle guard, CAS on prior data/timestamp, three retries then error | `update_multi_agent_agent_metadata`, `read_metadata_agent`, `persist_metadata_update`, `MULTI_AGENT_METADATA_UPDATE_MAX_ATTEMPTS` | Whole-module source/Rust branch audit; normal activity, owned update and display-name branches have source/native proof. Retry exhaustion is mapped but not separately forced by a test; malformed persisted payload/error causes remain under the standing invalid-persisted-data gap policy. |

The display-name fix changes the shared helper's timestamp input to `Option<&JsString>`. Existing wrappers pass `Some(updated_at)`; the display-name wrapper passes `None`, leaves the JSON `updatedAt` property untouched, and writes the row's previous timestamp. Valid source-writer rows keep the JSON timestamp and SQLite `updated_at` column in sync. RED: `/tmp/pi-rust-repin2/storage/test-display-name-red.log` fails at the absent Rust export; the first behavioral attempt used a bootstrap that replaced the fixture timestamp and is not parity evidence. Corrected reciprocal GREEN: `/tmp/pi-rust-repin2/storage/test-display-name-reciprocal.log`; module tests 3/3 at `/tmp/pi-rust-repin2/storage/test-agent-metadata-module-final2.log`.

## Multi-agent attachment (`multi-agent-attachment.ts`)

The source module exports `CreateMultiAgentAttachmentInput`, `CreateMultiAgentAttachmentResult`, `createMultiAgentAttachment`, `readAttachmentParentSnapshot`, `readMultiAgentRuntimeOwnership`, `ATTACHED_RUNTIME_OWNERSHIP_MAX_ATTEMPTS`, `AcquireAttachedRuntimeOwnershipInput`, `AcquireAttachedRuntimeOwnershipResult`, `SupervisorSessionAuthoritySnapshot`, `AcquireAttachedRuntimeOwnershipPlan`, `AcquireAttachedRuntimeOwnershipPreflight`, `AttachedRuntimeAgentRead`, `acquireAttachedRuntimeOwnership`, `prepareAttachedRuntimeOwnershipAcquisition`, `readAttachedRuntimeAgent`, `commitAttachedRuntimeOwnershipAcquisition`, `persistAttachedRuntimeOwnershipAcquisition`, `readRegisteredSupervisorSessionAuthority`, `readPersistedSupervisorSessionAuthority`, `supervisorSessionAuthorityIsCurrent`, and `multiAgentRuntimeOwnershipFromRow`. The parent barrel re-exports only `createMultiAgentAttachment`, `acquireAttachedRuntimeOwnership`, and `readMultiAgentRuntimeOwnership`. Rust exposes matching input/result records and keeps the TypeScript-only plan/snapshot helpers private; both retry limits are three. A main supervisor needs a matching listener with an asserted session path; an agent supervisor also needs an active lifecycle and matching transcript session ID. The acquisition commit rechecks the listener and supervisor-agent snapshots.

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Validate the persisted attachment, command ID, attached origin, `waiting_for_input` lifecycle and revision 1; return `agent_exists` before parent checks | `create_multi_agent_attachment`, `multi_agent_agent_exists` | `repin_storage_control_attachment_branches::attachment_validation_and_parent_results_match_frozen_source` compares exact source errors/results and stored-row presence for command-ID, origin, lifecycle, revision and duplicate-ID cases. |
| Allow `parentId` main/empty; reject missing or inactive parents; require narrowed permission and matching policy; insert only while the parent snapshot remains current | `read_attachment_parent_snapshot`, `read_active_parent_snapshot`, `insert_multi_agent_agent_if_parent_current`, `MULTI_AGENT_CREATION_MAX_ATTEMPTS` | The same actual-source test covers missing/inactive parents and both permission-rejection conditions. `repin_storage_control_agent_wire::control_attachment_preserves_input_json_without_store_copy_normalization` compares serialized rows for six optional fields and empty `parentId`. Parent-snapshot retry exhaustion is audited but not race-forced. |
| Require live, registered supervisor authority; return `agent_not_found`/`invalid_agent`; keep matching live ownership idempotent; reject a different live owner as `ownership_held`; otherwise update the agent revision and ownership under snapshot/CAS checks | `acquire_attached_runtime_ownership`, `read_registered_supervisor_session_authority`, `read_persisted_supervisor_session_authority`, `supervisor_session_authority_is_current`, `read_attached_runtime_agent`, `decide_ownership_acquisition`, `commit_acquired_runtime_ownership` | `repin_storage_control_attachment_branches::attached_runtime_does_not_replace_a_different_live_owner` compares authority rejection, missing-agent, first acquisition, same-owner replay, different-live-owner rejection, and unchanged agent/ownership state against TypeScript. `repin_storage_control_acquisition::attached_runtime_acquisition_rejects_terminal_agents_without_changing_them` compares seven lifecycle values. `lifecycle_coordinator::acquires_attached_runtime_ownership_and_advances_revision` covers the native coordinator path. |
| Read runtime ownership, preserving owner/process identity or returning no row | `read_multi_agent_runtime_ownership`, `multi_agent_runtime_ownership_from_row` | The attached-runtime source/Rust tests compare ownership output after acquisition and rejection. |

VERIFIED: `multi-agent-child-creation.ts:104-117` lets parent read/validation errors escape, while `agents.rs:2181` maps every error from `read_active_parent_snapshot` to `parent_not_found`; record malformed persisted-parent and SQLite read-fault cases under the existing invalid-persisted-data/runtime-fault exclusions. The valid missing/inactive-parent cases return `parent_not_found` in both runtimes and are tested. Superseded-process-identity and three-attempt race exhaustion are mapped by whole-module audit but are not forced in tests.

Focused tests pass: `repin_storage_control_attachment_branches` 2/2 (`/tmp/pi-rust-repin2/storage/test-multi-agent-attachment-branches-final3.log`), `repin_storage_control_agent_wire` 2/2 (`/tmp/pi-rust-repin2/storage/test-multi-agent-attachment-wire.log`), `repin_storage_control_acquisition` 1/1 (`/tmp/pi-rust-repin2/storage/test-multi-agent-attachment-acquisition.log`), and the lifecycle coordinator test 1/1 (`/tmp/pi-rust-repin2/storage/test-multi-agent-attachment-coordinator.log`). Targeted Clippy passes for `suite_session_1` and `suite_core_3` with `-D warnings` (`/tmp/pi-rust-repin2/storage/clippy-multi-agent-attachment-session1-final2.log`, `/tmp/pi-rust-repin2/storage/clippy-multi-agent-attachment-core3-final.log`).

## Multi-agent bootstrap (`multi-agent-bootstrap.ts`)

The child module exports `bootstrapMultiAgentAgent` and `upsertUnownedMultiAgentAgent`. VERIFIED: `session-control-db.ts` re-exports only `bootstrapMultiAgentAgent` from this file, and source search found no outside caller of `upsertUnownedMultiAgentAgent`. Rust implements both paths inside `bootstrap_multi_agent_agent`: object validation, persisted-agent validation, JSON serialization, runtime-ownership check, insert/update for unowned rows, and the repeated ownership check on both SQL branches. The source/Rust error for a process-owned row is identical.

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Persist a valid agent object as JSON; insert or update the unowned row | `bootstrap_multi_agent_agent`, `validate_persisted_agent_payload` | `repin_storage_control_bootstrap::bootstrap_persists_exact_agent_json_and_cross_reads_both_directions` compares persisted JSON bytes for both insert and update; TypeScript reads Rust-written data, and Rust reads TypeScript-written data, including an unknown nested field. |
| Reject an existing process-owned row with `Generic agent upsert cannot mutate process-owned lifecycle row <session>#<agent>` and preserve both agent and ownership state | `read_multi_agent_runtime_ownership_row` check before upsert, plus the guarded insert/update and changed-row check | `repin_storage_control_bootstrap::bootstrap_owned_row_error_matches_source_and_preserves_agent_and_owner` creates the same owned row in both runtimes, compares the exact error, and confirms persisted agent JSON and ownership remain unchanged. Existing source contention coverage is in `session-control-db.test.ts`; the Rust/source differential does not claim lock-timing proof. |

Null/array/non-object and malformed persisted-payload inputs are mapped but not directly exercised; they remain under the existing wrong-typed/exotic JSON gap. VERIFIED: source `bootstrapMultiAgentAgent` uses `new Date().toISOString()` for SQLite `updated_at`, while Rust `bootstrap_multi_agent_agent` calls `now_iso_string()`; the proof compares stored `data` bytes and cross-reads, not equal wall-clock timestamps (`multi-agent-bootstrap.ts:12`, `agents.rs:2903`). The operation-script differential also covers valid bootstrap calls with timestamp normalization: `/tmp/pi-rust-repin2/storage/test-control-db-operation-scripts-postcommit.log`.

Focused bootstrap tests pass 2/2 at `/tmp/pi-rust-repin2/storage/test-multi-agent-bootstrap-final2.log`; targeted Clippy passes for `suite_session_1` with `-D warnings` at `/tmp/pi-rust-repin2/storage/clippy-multi-agent-bootstrap-session1-final2.log`.

## Multi-agent child creation (`multi-agent-child-creation.ts`)

VERIFIED: `session-control-db.ts:64-68` re-exports `createFailedMultiAgentChild` and `createMultiAgentChildWithRuntimeOwnership`; `lifecycle-coordinator.ts:345-363` calls both. The type exports `CreateFailedMultiAgentChildInput`, `CreateFailedMultiAgentChildResult`, `CreateMultiAgentChildWithRuntimeOwnershipInput`, `CreateMultiAgentChildWithRuntimeOwnershipResult`, and `MultiAgentRuntimeOwnership` map to the corresponding Rust records, enums, and shared `CreateChildError`. `AcquireMultiAgentRuntimeOwnershipInput` is represented by fields in the running-child Rust input. `MULTI_AGENT_CREATION_MAX_ATTEMPTS` is `3` in TypeScript and private Rust code. `ActiveParentSnapshot` maps to the private Rust record. The exported `WithDb` functions contain the retry loops; commit helpers map to `insert_failed_child` and `insert_child_with_ownership`; other exported helpers map to `read_active_parent_snapshot`, `multi_agent_agent_exists`, `insert_multi_agent_agent_if_parent_current`, `persist_acquired_runtime_ownership`, and `ownership_from_identity_parts`. The parent barrel re-exports only the two public creation functions. Source audit found no outside caller for the `WithDb` or commit helpers; `multi-agent-attachment.ts` imports the snapshot, existence, conditional-insert, ownership-persistence, ownership-conversion, and retry helpers.

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Validate failed-child state; require lifecycle `failed` and revision `1`; return `parent_not_found` for empty, missing, or terminal parent; return `agent_exists` for a duplicate | `create_failed_multi_agent_child`, `read_active_parent_snapshot`, `multi_agent_agent_exists` | `repin_storage_control_child_creation::failed_child_creation_matches_source_and_persists_terminal_outbox` compares exact success/error results and confirms no row, owner, or outbox side effects for rejected inputs. |
| Insert a failed child under `main`; persist the exact agent JSON and pending terminal-outbox row atomically | `insert_failed_child`, `insert_multi_agent_agent_if_parent_current` | The test compares agent JSON bytes and every outbox column, including `delivered_at`; TypeScript reads Rust-written rows and Rust reads TypeScript-written rows. |
| Validate running-child ID, lifecycle `running`, and revision `1`; require a current nonterminal parent; reject duplicate IDs | `create_multi_agent_child_with_runtime_ownership`, `read_active_parent_snapshot`, `multi_agent_agent_exists` | The same test compares exact identity/lifecycle/revision errors and `parent_not_found`/`agent_exists` results, with unchanged persisted state on refusal. |
| Insert a running child and persist runtime ownership, including serialized process identity and owner fields | `insert_child_with_ownership`, `persist_acquired_runtime_ownership`, `ownership_from_identity_parts` | The test compares agent JSON and raw owner-row bytes, checks there is no terminal outbox row, and verifies cross-runtime API reads and raw owner-row reads. |
| Retry when the parent snapshot changes; after three failed inserts, return the exact repeated-change error | Both public creation functions and `MULTI_AGENT_CREATION_MAX_ATTEMPTS` | UNVERIFIED: the three-attempt limit and final error match by source/Rust audit, but concurrent parent-change retries and exhaustion are not forced by a test. |

VERIFIED: the focused actual-source/Rust tests pass 2/2 at `/tmp/pi-rust-repin2/storage/test-multi-agent-child-creation-final6.log`; targeted `suite_session_1` Clippy passes with `-D warnings` at `/tmp/pi-rust-repin2/storage/clippy-multi-agent-child-creation-session1-final4.log`. Manual review of the new Rust tests found no readability issue; `rust-code-analysis-cli` and `readability-audit` are unavailable. Malformed persisted-parent data remains under the standing invalid-persisted-data/runtime-fault exclusions.

## Multi-agent lifecycle (`multi-agent-lifecycle.ts`)

VERIFIED: `session-control-db.ts` re-exports only `commitMultiAgentLifecycleMutation` and `commitMultiAgentTerminalMutation`; `lifecycle-coordinator.ts` calls both. `canPersistLifecycleTransition` is imported by `multi-agent-steering.ts` and `multi-agent-steering-delivery.ts`. VERIFIED: the exported values and types map as follows.

| Source exports / types | Rust mapping |
|---|---|
| `CommitMultiAgentLifecycleMutationInput`, `CommitMultiAgentLifecycleMutationResult`; `commitMultiAgentLifecycleMutation` | Same-named input/result records; `commit_multi_agent_lifecycle_mutation` |
| `MULTI_AGENT_LIFECYCLE_MUTATION_MAX_ATTEMPTS` | Private `MULTI_AGENT_LIFECYCLE_MUTATION_MAX_ATTEMPTS` constant; both limits are `3` |
| `MultiAgentLifecycleMutationPlan`, `MultiAgentLifecycleMutationPreflight`, `MultiAgentLifecycleAgentUpdate`; `prepareMultiAgentLifecycleMutation`, `prepareMultiAgentLifecycleAgentUpdate` | Private `LifecycleMutationPlan`, `LifecycleMutationRead`, and `read_lifecycle_mutation_plan` |
| `persistMultiAgentLifecycleMutation`, `persistDetachedCancellationCommand` | `persist_lifecycle_mutation`; cancellation-row insertion is inline |
| `DetachedCancellationCommand`, `buildDetachedCancellationMessage` | Private `(messageId, message)` pair; `build_detached_cancellation_message` |
| `canPersistLifecycleTransition` | `can_persist_lifecycle_transition_str` |
| `CommitMultiAgentTerminalMutationInput`, `CommitMultiAgentTerminalMutationResult`; `commitMultiAgentTerminalMutation` | Same-named input/result records; `commit_multi_agent_terminal_mutation` |
| `MULTI_AGENT_TERMINAL_MUTATION_MAX_ATTEMPTS` | Private `MULTI_AGENT_TERMINAL_MUTATION_MAX_ATTEMPTS` constant; both limits are `3` |
| `MultiAgentTerminalMutationPlan`, `MultiAgentTerminalMutationPreflight`; `prepareMultiAgentTerminalMutation` | Private `TerminalMutationPlan`, `TerminalMutationRead`, and `read_terminal_mutation_plan` |
| `persistMultiAgentTerminalMutation`; `terminalMutationReplayResult`; `canPersistTerminalTransition` | `persist_terminal_mutation`; `terminal_mutation_replay_result`; `can_persist_terminal_transition` |

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Lifecycle transition rules, same-state return, revision/time update, and missing-agent/owner/invalid-transition results | `commit_multi_agent_lifecycle_mutation`, `read_lifecycle_mutation_plan`, `can_persist_lifecycle_transition_str`, `persist_lifecycle_mutation` | `repin_storage_control_lifecycle::lifecycle_transition_matrix_matches_source_for_all_states` compares all 8 × 8 current/requested pairs, including unknown lifecycle values, exact results and stored JSON bytes. It cross-reads every typed lifecycle in both directions; the unknown lifecycle case is checked through raw rows. The rejection test covers missing agents and wrong owners with unchanged rows. |
| Detached cancellation envelope, deterministic `detached-cancel:<agent>:<revision>` ID, optional reason, and atomic mailbox write | `build_detached_cancellation_message`, `persist_lifecycle_mutation`, `persistMultiAgentLifecycleMutation` | `detached_cancellation_wire_and_repeated_suppression_match_source` compares the exact mailbox row bytes for reason-present and reason-omitted cases; TypeScript reads Rust-written rows and Rust reads TypeScript-written rows. The same test proves same-state retries add no second command, persist new suppression once, then leave the row unchanged. |
| Expired cancellation command rolls back the lifecycle update and mailbox write together | `with_immediate_transaction`, `persist_lifecycle_mutation` | `repin_storage_control_cancellation::expired_detached_cancellation_rolls_back_lifecycle_and_command_together` compares TypeScript/Rust errors, agent rows, and mailbox rows for stale and current timestamps. |
| Terminal eligibility and replay across `completed`, `failed`, and `aborted`; missing agent, owner mismatch, and active descendant refusal | `read_terminal_mutation_plan`, `can_persist_terminal_transition`, `has_active_persisted_descendant` | `terminal_transition_matrix_matches_source_and_persists_every_outbox_column` checks all 8 × 3 current/target pairs; it cross-reads typed agent values and every successful outbox row in both directions. `terminal_missing_owner_and_descendant_refusals_preserve_state` checks exact errors, unchanged rows, and a multi-level active descendant. |
| Terminal details merge, `currentActivity` removal, exact outbox row, and replay comparison | `persist_terminal_mutation`, `terminal_mutation_replay_result`, `update_terminal_agent_if_current` | `terminal_details_and_replay_match_source` compares exact agent JSON and every outbox column in both read directions; it checks known nested result details, successful replay, changed-detail `mutation_mismatch`, omitted-detail replay, and unchanged rows. |

UNVERIFIED: compare-and-update retries after a concurrent row change and the three-attempt exhaustion result are mapped by code audit but are not forced by a test. Malformed persisted-agent JSON and SQLite fault shapes remain under the standing invalid-persisted-data/runtime-fault exclusions.

VERIFIED: the focused lifecycle tests pass 6/6 at `/tmp/pi-rust-repin2/storage/test-multi-agent-lifecycle-final2.log`; the existing cancellation rollback test passes 1/1 at `/tmp/pi-rust-repin2/storage/test-multi-agent-lifecycle-cancellation-existing.log`. Targeted `suite_session_1` Clippy passes with `-D warnings` at `/tmp/pi-rust-repin2/storage/clippy-multi-agent-lifecycle-session1-final2.log`. Manual readability review found no issue; `rust-code-analysis-cli` and `readability-audit` are unavailable.

## Multi-agent state (`multi-agent-state.ts`)

`MultiAgentCounters`, `MultiAgentPersistedState`, and `MultiAgentAgentKey` map to the Rust records in `agents.rs`. `MultiAgentCounterName` and `MULTI_AGENT_COUNTER_ALLOCATION_SQL` map to the Rust enum and per-counter SQL selection. `allocateMultiAgentCounterWithDb` is used by `multi-agent-steering.ts`; the Rust `allocate_multi_agent_counter_with_db` path supports that caller. The child-only SQL constants and `readPersistedMultiAgentRows` have no external TS consumers and map to private Rust SQL/row-reading logic.

| Source exports / behavior | Rust mapping | Current proof |
|---|---|---|
| Counter write/allocation, single-agent read, requested-ID reads, and persisted state | `write_multi_agent_counters`, `allocate_multi_agent_counter`, `allocate_multi_agent_counter_with_db`, `read_multi_agent_agent(s)`, `read_multi_agent_state` | Existing counter, requested-order, row-order, mailbox-retention, and persisted-state tests in `session_control_db.rs` and the control-DB differential. |
| Active-agent read: session filter, nonterminal lifecycle predicate, `rowid` order, payload parse/validation | `read_active_multi_agent_agents` | `repin_storage_control_multi_agent_state::active_agent_read_matches_source_filter_and_row_order` compares actual source and Rust results, including all three terminal states, a second session, order, and an unknown field. |
| Released terminal-agent cleanup: early return for empty keys; active-child parent protection; terminal status and no-undelivered-outbox predicate; delete from the shared terminal tables; count only rows actually removed | `delete_released_terminal_multi_agent_agents`, `MultiAgentAgentKey`, `ACTIVE_PARENT_KEYS_SQL`, `RELEASABLE_TERMINAL_AGENT_SQL`, `TERMINAL_AGENT_ROW_TABLES` | `released_terminal_agents_delete_only_eligible_keys_and_all_owned_rows` compares actual-source/Rust counts and remaining IDs. It covers duplicate and absent keys, active parents, pending outbox retention, nonterminal retention, and deletion of agent/runtime-owner/delivered-outbox rows. `empty_released_agent_keys_do_not_open_or_create_control_databases` proves the empty-key fast path. |

The tests use a future fixture timestamp (`CLEANUP_SAFE_TIME`) so opening the temporary control DB does not run age-based retention against terminal rows before the operation under test. The module passes 3/3 at `/tmp/pi-rust-repin2/storage/test-multi-agent-state-final3.log`; targeted Clippy passes for storage all-targets and `suite_session_1` at `/tmp/pi-rust-repin2/storage/clippy-multi-agent-state-storage.log` and `/tmp/pi-rust-repin2/storage/clippy-multi-agent-state-tests.log`.

## Multi-agent steering delivery (`multi-agent-steering-delivery.ts`)

VERIFIED: `session-control-db.ts` re-exports `commitMultiAgentSteeringDelivery` and `commitMultiAgentDetachMark`; `lifecycle-coordinator.ts` calls both. `runtime-mailbox-delivery.ts` calls the steering prepare/persist helpers and supplies the optional mailbox candidate. VERIFIED: the 15 source exports map as follows.

| Source exports / types | Rust mapping |
|---|---|
| `CommitMultiAgentSteeringDeliveryInput`, `CommitMultiAgentSteeringDeliveryResult`; `commitMultiAgentSteeringDelivery` | Same-named input/result records; `commit_multi_agent_steering_delivery` |
| `MULTI_AGENT_STEERING_DELIVERY_MAX_ATTEMPTS` | Private same-named constant; value `3` |
| `MultiAgentSteeringDeliveryPlan`, `MultiAgentSteeringDeliveryPreflight`; `prepareMultiAgentSteeringDelivery` | Private `SteeringDeliveryPlan`, nested `Result<Result<SteeringDeliveryPlan, SteeringCommandError>, ControlDbError>`, and `read_steering_delivery_plan` |
| `persistMultiAgentSteeringDelivery` | `persist_steering_delivery`, including the optional mailbox authority check and canonical-row claim |
| `CommitMultiAgentDetachMarkInput`, `CommitMultiAgentDetachMarkResult`; `commitMultiAgentDetachMark` | Same-named input/result records; `commit_multi_agent_detach_mark` |
| `MULTI_AGENT_DETACH_MARK_MAX_ATTEMPTS` | Private same-named constant; value `3` |
| `MultiAgentDetachMarkPreflight`; `prepareMultiAgentDetachMark` | No named Rust preflight type/function; the read, ownership, lifecycle, idempotence, and update-plan branches are in `commit_multi_agent_detach_mark` |
| `compareAndPersistMultiAgentDetachMark` | Owner- and row-data-fenced `UPDATE` inside `commit_multi_agent_detach_mark` |

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Detach-mark result order: missing agent, owner mismatch, non-recoverable lifecycle; return unchanged when already detached; otherwise set `detached`, advance revision/time, and compare-and-update | `commit_multi_agent_detach_mark` | `detach_mark_matches_source_and_is_idempotent` compares source/Rust results and agent JSON bytes, both cross-read directions, and unchanged rows on all refusals. The retry test also forces a single failed update followed by success, then three failed updates and `mutation_mismatch`. |
| Steering preflight: missing agent, owner mismatch, invalid lifecycle transition, absent/expired message, wrong kind, or wrong recipient | `read_steering_delivery_plan`, `can_persist_lifecycle_transition` | `steering_refusal_branches_match_source_and_preserve_rows` compares exact result tags and unchanged source/Rust agent and message rows for missing agent, wrong owner, invalid transition, absent message, wrong kind, and wrong target. |
| Direct delivery: update lifecycle/revision/time, return the original pending message projection, and delete the stored message atomically | `commit_multi_agent_steering_delivery`, `persist_steering_delivery` | `direct_steering_delivery_matches_source_and_deletes_the_message` compares results, exact agent JSON bytes, message deletion, and TypeScript/Rust cross-reads in both directions. |
| Runtime mailbox delivery through the optional mailbox argument: verify current listener/owner authority, advance the agent, and persist the claimed canonical message | `persist_steering_delivery`, `candidate_authority_is_current`, `compare_and_write_serialized_canonical_mailbox_payload` | `owned_runtime_steering_delivery_matches_source_and_claims_the_message` registers process-local listeners in each runtime, compares returned messages and agent state, checks raw canonical JSON bytes after replacing only runtime-generated timestamps and claimant identity, and cross-reads both records in both directions. |
| The message compare-and-swap can fail after the agent update; roll back both writes and return the exact error | `persist_steering_delivery`, `with_immediate_transaction` | `steering_message_compare_failure_rolls_back_source_and_rust_state` injects the same trigger in both databases and compares the error plus unchanged agent and message rows. |
| Compare-and-update false results retry; exhaustion returns `mutation_mismatch` | Both commit functions and their retry constants | `steering_and_detach_cas_retries_match_the_source_attempt_limit` forces one ignored update before success and three ignored updates before exhaustion; the persisted attempt count and result match for both runtimes and both functions. |

UNVERIFIED: external concurrent owner/message-authority changes are not forced. The expired-message cutoff is mapped to the shared retention rule, but the control-DB opener may remove an expired row before this function's query, so no test isolates the cutoff. Malformed persisted payloads and general SQLite fault shapes remain under the standing exclusions.

VERIFIED: `repin_storage_control_steering_delivery` passes 6/6 at `/tmp/pi-rust-repin2/storage/test-multi-agent-steering-delivery-final2.log`; targeted `suite_session_1` Clippy passes with `-D warnings` at `/tmp/pi-rust-repin2/storage/clippy-multi-agent-steering-delivery-final3.log`. Manual readability review found no issue; `rust-code-analysis-cli` and `readability-audit` are unavailable.

## Multi-agent steering mutation (`multi-agent-steering.ts`)

VERIFIED: The parent `session-control-db.ts` barrel re-exports `commitMultiAgentSteeringMutation`; the plan, preflight, and payload helpers remain child-module exports. The 17 source exports map as follows.

| Source exports / types | Rust mapping |
|---|---|
| `CommitMultiAgentSteeringMutationInput`, `CommitMultiAgentSteeringMutationResult`; `commitMultiAgentSteeringMutation` | Same-named public Rust records in `agents.rs` (`file_refs: Option<JsValue>`); `commit_multi_agent_steering_mutation` |
| `MULTI_AGENT_STEERING_MUTATION_MAX_ATTEMPTS` | Private `MULTI_AGENT_STEERING_MUTATION_MAX_ATTEMPTS`, value `3` |
| `MultiAgentSteeringMutationPlan`, `MultiAgentSteeringMutationPreflight`; `prepareMultiAgentSteeringMutation` | Private `SteeringMutationPlan`, `SteeringMutationPreflight`, and `prepare_multi_agent_steering_mutation` |
| `readSteeringMutationAgent`, `steeringMutationHasAuthority`, `runtimeListenerMatchesProcessIdentity` | Private `read_steering_mutation_agent`, `steering_mutation_has_authority`, and `runtime_listener_matches_process_identity` |
| `persistMultiAgentSteeringMutation`, `compareAndPersistSteeringAgent` | Private `persist_multi_agent_steering_mutation` and `compare_and_persist_steering_agent` |
| `STEERING_MESSAGE_ID_PLACEHOLDER`, `PreparedSteeringMailboxMessage`; `buildSteeringMailboxMessage`, `prepareSteeringMailboxMessage`, `persistPreparedSteeringMailboxMessage` | Private same-named placeholder and prepared-message record; `build_steering_mailbox_message`, `prepare_steering_mailbox_message`, and `persist_prepared_steering_mailbox_message` |

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Preflight returns `agent_not_found` before lifecycle validation, `invalid_transition` for disallowed steering, and `mutation_mismatch` for missing listeners or failed authority | `prepare_multi_agent_steering_mutation`, `steering_mutation_has_authority` | `steering_mutation_refusals_match_source_and_preserve_state` compares actual-source and Rust results and confirms unchanged agent, message, and counter rows for missing agent, invalid lifecycle, forged sender, wrong owner, untrusted sender path, wrong sender PID/runtime ID, wrong recipient agent/session/PID, missing listeners, and wrong parent ID. |
| Authorized steering advances lifecycle/revision/time and persists the generated pending `steer` message with optional `fileRefs`, checkpoint, thread, and literal-true `fromUser` fields | `prepare_multi_agent_steering_mutation`, `compare_and_persist_steering_agent`, `prepare_steering_mailbox_message`, `persist_prepared_steering_mailbox_message` | `steering_mutation_persists_source_equivalent_optional_message_fields` compares source/Rust results, exact stored agent and message JSON bytes, the updated timestamp, and next message counter. The retry-success result comparison also exercises omitted optional fields. |
| Stored state is readable across implementations | `read_multi_agent_agent`, `get_multi_agent_mailbox_message_status` | The tests call frozen TypeScript to read the Rust-written agent and message status, and call Rust to read the TypeScript-written message status; raw agent/message rows also match across both databases. |
| Compare-and-update false results retry up to three attempts; exhaustion returns `mutation_mismatch` without advancing the message counter or writing a message | `commit_multi_agent_steering_mutation`, `persist_multi_agent_steering_mutation` | `steering_mutation_retries_one_compare_failure_and_stops_after_three` forces one ignored agent update before success and three before exhaustion, comparing source/Rust results, persisted attempts, rows, and cross-reads. |

UNVERIFIED: The nested-owner branch (`owner.agentId !== null`) and real concurrent changes to ownership/listener rows between preflight and compare-and-update are not forced. SQLite insert-failure rollback and malformed persisted rows remain fault-shape gaps; the deterministic CAS test only forces a zero-row agent update.

VERIFIED: `repin_storage_control_steering` passes 3/3 at `/tmp/pi-rust-repin2/storage/test-multi-agent-steering-final4.log`; targeted `suite_session_1` Clippy passes with `-D warnings` at `/tmp/pi-rust-repin2/storage/clippy-multi-agent-steering-session1-final2.log`. Manual readability review found no issue; `rust-code-analysis-cli` and `readability-audit` are unavailable.

## Multi-agent mailbox (`multi-agent-mailbox.ts`)

`multi-agent-mailbox.ts` exports `consumeRuntimeMailboxMessageByStoreRef`, `MULTI_AGENT_MAILBOX_UPSERT_MAX_ATTEMPTS`, `ParentRequestTargetSnapshot`, `MultiAgentMailboxRowSnapshot`, `MultiAgentMailboxUpsertPlan`, `upsertMultiAgentMailboxMessage`, `prepareMultiAgentMailboxUpsert`, `commitMultiAgentMailboxUpsert`, `readMultiAgentMailboxRowSnapshot`, `mergeCanonicalMailboxUpdate`, `getMultiAgentMailboxMessageStatus`, `listLiveMultiAgentMailboxMessageIds`, `markMultiAgentMailboxMessageDelivered`, `markMultiAgentMailboxMessageFailed`, `updateMultiAgentMailboxMessageStatus`, `readParentRequestTargetSnapshot`, and `readParentRequestTargetRow`. The parent barrel re-exports the six operations used by sibling modules; the snapshots and plans are type-only, and child helper exports map to private paths in `agents.rs`. The retry limit is three in both runtimes. The source store calls `listLiveMultiAgentMailboxMessageIds` only for `.has(id)` membership checks. Rust returns an `IndexSet<JsString>` from the same SQL row order, preserving set membership and insertion order without a new dependency.

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Consume by canonical store ref; no-op for missing/foreign-host rows; delete transactionally for a local row | `consume_runtime_mailbox_message_by_store_ref` | `repin_control_mailbox` and mailbox-acceptance tests cover claim/consume behavior. |
| Validate and upsert: reject invalid payloads, skip expired input, default missing birth time, preserve canonical routing/claim fields, validate parent-request target, then compare-and-write with three retries | `upsert_multi_agent_mailbox_message` and private preparation/merge/commit/snapshot helpers | `repin_control_agents::upsert_keeps_original_birth_and_peer_claim_after_newer_snapshot` writes in TypeScript, updates in Rust, and reads the result in TypeScript; raw-JSON tests cover lossless payload and canonical status mutation. Current pin uses `(sender.parentId ?? "main") === toAgentId`: attached agents with no parent target `main`; an empty parent stays empty. Bidirectional source/native proof is `repin_multi_agent_store::attached_parent_contact_and_explore_marker_roundtrip_both_ways`. |
| Read status under the strict creation-age cutoff; mark failure only from pending; mark delivery through canonical consume | `get_multi_agent_mailbox_message_status`, `mark_multi_agent_mailbox_message_failed`, `mark_multi_agent_mailbox_message_delivered`, `update_multi_agent_mailbox_message_status` | `repin_control_agents`, `repin_control_raw_json`, `repin_storage_mailbox_acceptance`, and `repin_control_mailbox` cover these persisted paths. |
| List live message IDs for one session, using strict `createdAt > now - MAILBOX_MESSAGE_RETENTION_MS` | `list_live_multi_agent_mailbox_message_ids` with `MAILBOX_CREATED_AT_MS_SQL` and `mailbox_cutoff_ms` | `repin_storage_control_multi_agent_mailbox::live_multi_agent_mailbox_ids_match_source_retention_and_session_filter` compares the actual source Set to Rust IDs and covers live/expired fixtures, a failed-but-live row, and session isolation. Open-time control-DB retention can remove the expired fixture before the query, so this proves the public result, not the SQL cutoff in isolation. `control-db-oracle.mts` uses `callSet` to serialize the source Set for the differential; this is test-only. |

Current-pin attached-parent contact passes source-to-Rust and Rust-to-source reads, including an empty parent target (`/tmp/pi-rust-repin2/storage3/repin-attached-parent-roundtrip-green.log`). Historical focused runs pass: `repin_storage_control_multi_agent_mailbox` 1/1 (`/tmp/pi-rust-repin2/storage/test-multi-agent-mailbox-green2.log`), `repin_control_agents` 4/4 (`/tmp/pi-rust-repin2/storage/test-mailbox-agent-ops.log`), `repin_control_raw_json` 9/9 (`/tmp/pi-rust-repin2/storage/test-mailbox-raw-json-callback.log`), `repin_storage_mailbox_acceptance` 4/4 (`/tmp/pi-rust-repin2/storage/test-mailbox-acceptance.log`), and `repin_control_mailbox` 13/13 (`/tmp/pi-rust-repin2/storage/test-mailbox-control.log`). Storage all-targets, `suite_session_1`, and `suite_core_4` test-target Clippy pass with `-D warnings` (`/tmp/pi-rust-repin2/storage/clippy-multi-agent-mailbox-storage.log`, `/tmp/pi-rust-repin2/storage/clippy-multi-agent-mailbox-tests.log`, and `/tmp/pi-rust-repin2/storage/clippy-mailbox-core4-tests.log`).

Direct mailbox upsert uses the final canonical `createdAt` for the expiry checks after preparation and inside the transaction. Each check reads the clock again. An existing row keeps its original `createdAt`. The internal upsert plan keeps the final birth string instead of parsing the serialized row at both checks. `fresh_direct_upsert_cannot_revive_expired_persisted_row` compares the raw SQLite data and update time after a newer input tries to replace an expired row.

## Runtime mailbox enqueue

Source commits `253c264f8` and `5b08c4721` are in this row. The former changes `recoverDeadRuntimeMailboxClaims` from an internal transcript scan to a caller-supplied `RuntimeMailboxAcceptanceCheck`; it calls the check only for owned dead claims and deletes accepted rows or compare-and-writes unaccepted rows back to `pending`. The latter extracts the enqueue/recovery helpers into this 483-line child. Rust maps them to `mailbox.rs`; `register_runtime_mailbox_listener` starts recovery only when the owning caller supplies the acceptance callback.

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Process-instance identity, routing retry limit, freshness validation, and normal enqueue notification | `get_runtime_process_instance_id`, `enqueue_runtime_mailbox_message`, `route_runtime_mailbox_message`, `assert_mailbox_message_fresh`, `notify_runtime_mailbox_recipient` | `approved_mailbox_deltas::empty_host_retry_matches_the_re_pinned_source_and_rejects_other_hosts`; public routing/result and local notification paths are also covered by runtime mailbox tests. |
| Stored enqueue: validate, default omitted/null birth once, route, preserve canonical identity on retries, reject collisions, and insert atomically | `prepare_stored_runtime_mailbox_message`, `enqueue_stored_runtime_mailbox_message`, `enqueue_stored_runtime_mailbox_message_in_transaction`, and private persistence/identity helpers | `repin_control_mailbox::undated_enqueue_retry_after_ts_birth_is_idempotent`, `lossless_runtime_mailbox::enqueue_retry_restore_retains_raw_payload_and_rejects_replacement_collision`, and `repin_control_reciprocal::fresh_rust_mailbox_survives_ts_init_claim_fail_and_explicit_delete`. |
| Recover only dead claims owned by the current listener; use the supplied acceptance result to delete accepted rows or restore unaccepted rows to pending, after rechecking authority | `recover_dead_runtime_mailbox_claims` and `recover_runtime_mailbox_claim` | `repin_control_mailbox::dead_owned_ts_claim_with_durable_complete_record_is_deleted_not_requeued`, `loaded_receipt_survives_later_transcript_corruption_during_recovery`, and `rejected_recovery_callback_requeues_dead_claim_in_both_runtimes`. The false-callback test compares source and Rust recovery counts and cross-reads pending rows with claim fields removed. |
| Process identity ownership snapshots, CAS payload writes/deletes, listener row reads, and message identity validation | Private helpers in `mailbox.rs`; ID formatting and serialized types in `mod.rs` | The mailbox recovery/claim/CAS fixtures above plus exact persisted-row source/native reads. |

VERIFIED (scoped comparison): For an existing canonical row, routing acts on the owned record after identity validation, preserves key order and escaped human fields, and leaves the row unchanged on retry; stored enqueue and migration use the same routing helper.

On a stored enqueue retry, reuse the previously decoded SQLite row for routing and serialized identity comparison, ignoring delivery state and ignoring `createdAt` only if it was defaulted; a mismatch does not rewrite the row.

`session-control-db.test.ts` changes the recovery callers to supply `() => false`; `253c264f8` adds no new assertions. The new false-callback test passes 1/1 (`/tmp/pi-rust-repin2/storage3/pending-requeue-green.log`). The current `repin_control_mailbox` group passes 14/14; the reciprocal Rust-write/TypeScript-read test passes 1/1, current mailbox delta tests pass 2/2, and the lossless retry test passes 1/1. Targeted coding-agent Clippy passes with `-D warnings` (`/tmp/pi-rust-repin2/storage3/clippy-enqueue-tests.log`). The separate registration-module row owns the callback-supply gate.

## Runtime mailbox delivery

The 206-line current child module was extracted from the old parent in `6ccf3ad3a`. Its claim, take, read, and delivery helpers retain the old database paths. The current pin adds `hasPendingRuntimeMailboxMessage`, which returns whether an eligible pending row exists without claiming it. It also moves the delivery-limit check before candidate processing; this makes a zero limit return no rows, matching the native guard.

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Read pending rows for one recipient; require local-host/runtime ownership; apply caller eligibility predicate without claiming rows | `has_pending_runtime_mailbox_message` and `read_eligible_runtime_mailbox_delivery_candidates` | `repin_control_mailbox::pending_runtime_mailbox_check_matches_frozen_without_claiming` compares actual source and Rust for ordinary, `when_waiting`, and eligible steer rows, then checks every row remains pending and unclaimed. |
| Take eligible rows, claim regular messages or commit owned steering delivery, and stop after the requested number of successful deliveries | `take_runtime_mailbox_messages_for_delivery`, `deliver_runtime_mailbox_candidates`, `deliver_runtime_mailbox_steering_candidate` | `zero_delivery_limit_leaves_source_and_native_rows_pending`, `repin_storage_control_steering_delivery`, and existing delivery-limit/eligibility tests. |
| Claim pending messages; read payload validity; delete only a locally claimed row with matching optional payload | `claim_runtime_mailbox_messages`, `read_runtime_mailbox_message_for_delivery`, `deliver_runtime_mailbox_message` | `take_claims_and_payload_cas_delivery_deletes_visible_peer_row` and `cas_payload_changed_by_source_actor_rejects_old_delivery_snapshot` compare source/native persisted state and cross-read both directions. |

The new eligibility test passes 1/1 (`/tmp/pi-rust-repin2/storage3/pending-mailbox-check-green.log`); the current source zero-limit case and reciprocal claim/delete tests remain the persistence proof. The separate AgentSession caller that uses the pending query to detach running tools is outside this storage row and is tracked by the session-runtime lane.

## Runtime mailbox listeners

Source commits `eb78b0939` and `0f28fd4a1` extract the listener read/list/retire functions from `session-control-db.ts` and move `readLiveRuntimeMailboxSessionAgentIds` into this module. The extracted SQL and behavior match the prior source; these commits do not change tests. Rust maps the public functions to `mailbox.rs`, with the row conversion inline.

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Read one listener and expose a session path only when its assertion timestamp matches the row update time | `read_runtime_mailbox_listener`, `trusted_runtime_mailbox_session_path` | `repin_control_exports::runtime_mailbox_listener_reads_lists_and_retirement_match_frozen_both_ways` cross-reads source-written and Rust-written listeners. |
| List listener rows with nullable main agent IDs and trusted session paths | `list_runtime_mailbox_listeners` | The same reciprocal test compares source and Rust list projections and insertion of one session row. Both queries have no explicit ordering contract. |
| Retire only the matching session/agent/PID; update session health only for a successfully retired main listener owned by that PID | `retire_runtime_mailbox_listener`, `retire_session_health_for_listener` | The reciprocal test checks wrong-PID no-op, Rust retirement of a source row, source retirement of a Rust row, row removal, and the main health transition to dead. |
| Return live agent IDs only for listeners with a current runtime identity and live owner process; map the empty key to `null` | `read_live_runtime_mailbox_session_agent_ids`, `runtime_mailbox_claimant_is_live` | `repin_control_exports::live_agent_ids_track_owned_peer_process_lifetime` checks source registration, Rust lookup, and process exit. `legacy_live_identity_without_incarnation_is_not_superseded_by_current_nonce` checks Rust registration and source lookup, including a `null` main listener. |

The focused reciprocal test passes 1/1 (`/tmp/pi-rust-repin2/storage3/mailbox-listeners-focused-tests.log`); touched storage/coding-agent Clippy passes with `-D warnings`.

## Runtime mailbox registration

Source commit `ab81ea03b` moves the registration and session-health helper block from `session-control-db.ts` into the 388-line child module. The commit does not change the implementation or add tests. Rust already maps registration in `mailbox.rs` and the public health functions in `health.rs`; transaction plans and row helpers are private.

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Register listener identity and optional path, compare listener/health snapshots before an immediate-transaction write, and retry up to three times | `register_runtime_mailbox_listener`, `prepare_runtime_mailbox_registration`, `commit_runtime_mailbox_registration`, `runtime_mailbox_registration_snapshots_equal` | `repin_storage_control_listener_path::listener_path_assertion_distinguishes_absent_empty_and_real_paths` compares source and Rust for omitted, empty, and asserted paths. `repin_control_exports::runtime_mailbox_listener_reads_lists_and_retirement_match_frozen_both_ways` cross-reads registrations and health state in both directions. Real snapshot-race retry and exhaustion are not isolated. |
| Gate main-session replacement by the persisted runtime/process identity and process probe; preserve the original probe error and prior persisted state | `assert_runtime_replacement_allowed`, `read_verified_session_cwd`, `runtime_process` identity checks | `repin_storage_control_eligibility::runtime_replacement_probe_rejection_preserves_listener_state_and_original_error` compares probe errors and rollback; `live_runtime_owner_replacement_refusal_matches_frozen_and_preserves_state` compares the exact refusal, one probe call, and unchanged listener/health rows. Both pass. Actual concurrent replacement remains unisolated. |
| Retire superseded main listeners, upsert session health, preserve the generation for same-owner heartbeats, and increment it for a replacement | `register_runtime_mailbox_listener_in_transaction`, `retire_superseded_main_runtime_mailbox_listeners`, `upsert_session_health_for_listener` | `session_control_db::session_health_and_listener_registration_track_generations` covers initial registration, same-owner heartbeat, and retirement; `same_pid_new_runtime_advances_session_health_generation_in_both_runtimes` compares the same-PID identity replacement in both runtimes. Both pass. |
| Recover dead mailbox claims only after a successful registration owned by this process and only when the caller supplied an acceptance callback | Post-commit gate in `register_runtime_mailbox_listener` calling `recover_dead_runtime_mailbox_claims` | `repin_control_mailbox` source/Rust tests cover accepted-claim deletion and rejected-callback requeue, including owner recovery. |
| Map stored session-health statuses, default unknown values to `never`, and read/write public health records | `session_health_from_row`, `read_session_health`, `write_session_health` | Existing session-health and control-DB tests; this extraction adds no health behavior. |

The `ab81ea03b` extraction added no behavior. VERIFIED: the e731 re-pin adds `registerTemporaryRuntimeMailboxWaiter` and `SessionOpenElsewhereError`; `266dd520c` changes temporary routes to require an agent ID. Rust exposes `register_temporary_runtime_mailbox_waiter` and `ControlDbErrorKind::SessionOpenElsewhere`. `suite_session_1::repin_storage_control_eligibility` passes 4/4: it checks source/native live-owner refusal, typed source error identity, unique agent-scoped routes for one session, duplicate rejection, normal route-specific cleanup, stale cleanup after runtime replacement, and absence of session-health rows. Logs: `/tmp/pi-rust-repin3/core-tools/temporary-mailbox-waiter-test.log`, `runtime-mailbox-clippy.log`, and `runtime-mailbox-check.log`. Callers remain with cli-ext (`supervisor/inspect-session`) and core-modes (`interactive-mode`). Snapshot-race retry/exhaustion and several process-identity variants remain unisolated.

## Re-pin 293fea626: main metadata index (`465144318`)

`initialize_schema` creates the partial `session_metadata_main_idx` on `archived_at` with predicate `is_subagent = 0` after adding missing metadata columns. `list_active_main_session_metadata` reuses the existing main-only newest-first query with no cwd/prefix filter; the public parent module exports it and `list_sessions` calls it. The `active_main_session_query_and_partial_index_match_both_initializers` test inspects the persisted partial index before peer initialization and cross-reads native/frozen written main, child and archived records in both initialization orders. Both this test and the existing byte-exact `schema_text_and_pragmas_match_the_typescript_module` pass.

## Session metadata storage

Approved delta `06688e713`: `listActiveMainSessionIds` maps to `sessions.rs::list_active_main_session_ids` and the parent barrel re-export. Both the ID-only active-main query and the archived branch of `list_resume_session_metadata` specify the existing `session_metadata_main_idx`; the active resume query and schema are unchanged. The ID query does not resolve visibility or deduplicate; the archived resume query keeps the existing predicates and descending modified/updated/path ordering. `archive_list_delta_index_queries_cross_read_both_writers` compares results on shared source/native-written rows, including duplicate, empty, resident, archived and sub-agent IDs and scope filters. [Delta trace](../deltas/archive-list.json). The adjacent `writeSessionModel` change is excluded from that archive delta.

Approved `b06cd0ccc`: `writeSessionModel` / `write_session_model` adds the NULL-aware `IS NOT` guard on both model columns. An unchanged pair does not update any row or `updated_at`; the manager's ordinary metadata snapshot is unchanged. `summary_model_delta_skips_unchanged_sqlite_updates_in_both_directions` observes writes with an SQLite trigger and a fixed prior timestamp; the actual TS and Rust writers change each column independently and cross-read the persisted row. RED: native performed a third write instead of two. GREEN: the guard passes. [Delta proof](../deltas/session-summary-model.json).

**VERIFIED:** `1548654da` extracts the metadata helpers. `5e44c5d3d` adds `isSessionRootIndexed` and `markSessionRootIndexed`, and changes `listResumeSessionMetadata` to return an empty array when no rows match. `91f3a0265` adds `name_revision` to metadata upserts so an omitted incoming name does not overwrite an external name.

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Read/write/list session metadata, preserve indexed fields, and expose goal/model/thinking/sandbox operations | `sessions.rs` read/write/list and metadata helper functions | `differential_control_db::operation_scripts_match_the_pinned_typescript_module`, `repin_control_sessions::metadata_survives_both_initialization_orders_and_peer_reopen`, and the session metadata tests cover the existing mappings and source/native row reads. |
| Compare-and-write session names by revision; an omitted metadata name must preserve the stored name and revision | `write_session_metadata` with `name_revision`; `write_session_name` | `repin_control_sessions::session_name_revisions_preserve_external_writes_and_reject_stale_updates` and `repin_control_schema::name_revision_is_added_to_existing_v15_databases_in_both_runtimes` pass. |
| Read and set a root's indexed marker | `is_session_root_indexed`, `mark_session_root_indexed` in `sessions.rs` | **VERIFIED:** `repin_control_exports::session_root_index_markers_cross_read_between_frozen_and_native` passes 1/1; TypeScript-written markers are read by Rust, and Rust-written markers are read by TypeScript. |
| Return `[]` when resume metadata has no matches | `list_resume_session_metadata -> Result<Vec<SessionMetadata>, _>` | `repin_control_exports::resume_and_empty_candidate_queries_match_real_source_for_both_init_orders` passes 1/1 in both initialization orders (`/tmp/pi-rust-repin2/storage5/empty-resume-postcommit.log`). |
| Backfill an unindexed non-archived session root once before listing | `session_manager::backfill_session_index`, called by `SessionManager::list` and `list_all` | `repin_session_storage` passes 33/33, including both separate-DB backfill cases (`/tmp/pi-rust-repin2/storage5/session-storage-backfill-postcommit.log`). |

**VERIFIED:** The current source returns `[]` for an empty resume query and calls `backfillSessionIndex` before non-archived listing. Changed source tests in `session-manager/file-operations.test.ts` cover one-time backfill, metadata paths absent from the transcript directory, and an unindexed main session with an indexed subagent; `session-selector-path-delete.test.ts` now waits for the real initial load. **RED (pre-port):** `/tmp/pi-rust-repin2/storage5/empty-resume-red.log` records native `null` versus source `[]`; `/tmp/pi-rust-repin2/storage5/native-root-backfill-red.log` records the earlier native listing omission. **VERIFIED (2026-11-24):** `suite_core_4::repin_control_exports::resume_and_empty_candidate_queries_match_real_source_for_both_init_orders` passes 1/1, and `repin_session_storage` passes 33/33 with separate source/native DBs, missing transcript paths, subagent exclusion, root-scope backfill, and no rescan after marking. Logs: `/tmp/pi-rust-repin2/storage5/empty-resume-postcommit.log` and `/tmp/pi-rust-repin2/storage5/session-storage-backfill-postcommit.log`.

## Session-health database operations

**VERIFIED:** `13047c320` extracts `readSessionHealth`, `listSessionHealth`, and `writeSessionHealth` from the parent without adding or changing tests. The source row contains only database operations. Pure record helpers in `core/session-health.ts` and listener-registration health transitions remain separate.

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Read one persisted health row; return no record for a missing session | `read_session_health` in `health.rs` | **VERIFIED:** `repin_control_reciprocal::session_health_rows_cross_read_and_upsert_in_both_directions` passes 1/1. It checks missing-row parity, source-written rows read by Rust, and Rust-written rows read by TypeScript. |
| List all health rows by `updated_at DESC` | `list_session_health` in `health.rs` | **VERIFIED:** the same reciprocal test compares both lists and asserts order across distinct timestamps. |
| Upsert a complete session-health record | `write_session_health` in `health.rs` | **VERIFIED:** the same reciprocal test checks source and Rust updates to existing rows, then reads each update from the other runtime. It covers `never`, `ok`, `dead`, and `timeout`. |

**INFERRED:** SQL specifies only `updated_at DESC`, so it does not define a secondary order for equal timestamps; the test uses distinct timestamps. **VERIFIED:** the adjacent [runtime mailbox registration](#runtime-mailbox-registration) row covers health-generation changes caused by listener registration. The focused test passes 1/1 (`/tmp/pi-rust-repin2/storage3/session-health-focused.log`); touched storage/coding-agent Clippy passes with `-D warnings` (`/tmp/pi-rust-repin2/storage3/clippy-session-health.log`).

## Session archive metadata

**VERIFIED:** `4fa285cca` moves archive metadata updates and candidate selection from the parent into `session-archive.ts`; it changes no Rust mapping. **VERIFIED:** the source archive tests were not added by this extraction. Later test edits replace repeated metadata defaults with `writeTestSessionMetadata` and the inline lock worker with a shared harness; the archive/selector assertions remain. **VERIFIED:** the internal `compareArchivedSessionRows` export is not re-exported from the parent barrel; Rust performs its comparison inline in `archive_sessions_older_than`.

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Archive one metadata row by setting `archived_at` and `updated_at` to one timestamp; unarchive by clearing `archived_at` and updating `updated_at` | `archive_session`, `unarchive_session` in `sessions.rs` | **VERIFIED:** `repin_storage_control_history::archive_and_unarchive_metadata_cross_read_between_frozen_and_native` passes 1/1. Source-written rows are archived by Rust and read by TypeScript; Rust-written rows are archived by TypeScript and read by Rust. Both unarchive directions are checked. |
| Select unarchived, non-subagent rows with `modified_at < cutoff`; return them by modified time, then the source string comparator's UTF-16 path order; do not change archive metadata | `archive_sessions_older_than`; inline comparator | **VERIFIED:** `repin_storage_control_history::archive_candidates_use_utf16_tie_order_without_archiving_rows` passes 1/1. It proves exact-cutoff, archived, and subagent exclusion, a concrete supplementary-plane path order, reciprocal reads of source/native rows, and no archive mutation. |

**UNVERIFIED:** no direct test invokes `compareArchivedSessionRows` by name, and no source test covers an update for a missing path; the comparator's observable order is covered by the candidate test. **VERIFIED:** transcript archive bytes and publication paths belong to [`session-archive-storage.ts`](session-archive-storage.md), not this metadata row. The two focused tests pass 2/2 (`/tmp/pi-rust-repin2/storage3/session-archive-focused.log`); touched storage/coding-agent Clippy passes with `-D warnings` (`/tmp/pi-rust-repin2/storage3/clippy-session-archive.log`).

## Runtime coordination

**VERIFIED:** `0de85ba8c` moves `assertMainSessionRuntimeAvailable` and `resolveOwnMainRuntimeCoordinationRecipient` from the parent into this child module. **VERIFIED:** the source recipient-resolution test block is byte-identical at both ends of the re-pin range. **VERIFIED:** `67cdeaa4f` adds an explicit undefined-row error after checking `rows.length === 1` for `noUncheckedIndexedAccess`. **INFERRED:** this branch is unreachable for the ordinary array returned by SQLite. **VERIFIED:** Rust maps both exports in `mailbox.rs`.

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Check that a main-session runtime can use its persisted listener without replacing a live owner | `assert_main_session_runtime_available`, `assert_runtime_replacement_allowed` | **VERIFIED:** `repin_control_exports::runtime_coordination_exports_use_the_exact_asserted_main_listener` calls the frozen and Rust exports with no owner and with each runtime's current owner. `live_runtime_owner_replacement_refusal_matches_frozen_and_preserves_state` covers the refusal path and asserts `ControlDbErrorKind::SessionOpenElsewhere`. |
| Resolve exactly one current-process main listener with a freshly asserted path; reject child, foreign-identity, missing, or unasserted rows | `resolve_own_main_runtime_coordination_recipient` | **VERIFIED:** pinned `session-control-db.test.ts` cases cover main-over-child selection, foreign process identity, unasserted path, and no listener; these cases are unchanged from `4f9e6f8a4`. The Rust test seeds TypeScript and native rows in one DB, checks that each resolver selects its own main row, excludes child rows, returns no result for unasserted rows, and compares reciprocal listener listings. |

**VERIFIED:** `repin_control_exports::runtime_coordination_exports_use_the_exact_asserted_main_listener` passes 1/1 (`/tmp/pi-rust-repin2/storage3/runtime-coordination-focused.log`); touched storage/coding-agent Clippy passes with `-D warnings` (`/tmp/pi-rust-repin2/storage3/clippy-runtime-coordination.log`). VERIFIED (2026-11-26): `repin_storage_control_eligibility` passes 4/4, including typed `SessionOpenElsewhere` refusal and temporary waiter cleanup (`/tmp/pi-rust-repin3/core-modes/storage-control-eligibility-ab9231997.log`). AgentSession pending-steer detachment remains outside this row.

## Runtime mailbox status and types

**VERIFIED:** When projecting a canonical mailbox payload, an unknown `kind` becomes `message`, and an unknown `status` becomes `failed`. The projection omits an absent `targetCheckpoint` and rejects a present invalid value.

`9b2d3e951` extracts the status/list/read/update module without a behavior change. `a47cd475b` adds optional `threadId`; `78cef9927` adds optional literal-true `fromUser` for user-originated steering. Rust projects and serializes both fields. The waiting-for-input notice must remain pending when coordination delivery filters ordinary mail.

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Read by row ID; update only a locally claimed payload; release to pending, fail with the original error, or delete local delivery | `read_runtime_mailbox_message`, `update_claimed_canonical_mailbox_message`, `release_runtime_mailbox_message_claim`, `fail_runtime_mailbox_message`, `mark_runtime_mailbox_message_delivered` | Existing `repin_control_mailbox` status/CAS tests and `repin_control_reciprocal::fresh_rust_mailbox_survives_ts_init_claim_fail_and_explicit_delete`. |
| Project canonical rows with optional `threadId` and `fromUser`; use `threadId` to keep waiting-for-input notices out of coordination mail | `RuntimeMailboxMessage.thread_id`, `RuntimeMailboxMessage.from_user`, `runtime_mailbox_message_from_canonical_row`, `is_runtime_coordination_mailbox_message` | `repin_control_mailbox::lifecycle_thread_id_roundtrips_both_ways_and_stays_pending_on_coordination_take` proves the thread projection and pending behavior; `repin_storage_control_steering::steering_mutation_persists_source_equivalent_optional_message_fields` proves reciprocal `fromUser` persistence. |
| List addressed rows for one session path, in insertion order and across statuses | `list_runtime_mailbox_messages_for_session` | `repin_control_mailbox::session_scoped_mailbox_listing_matches_frozen_both_ways` passes with pending, claimed, and failed rows, unrelated-session exclusion, and reciprocal TypeScript/Rust reads. |
| Reject a present non-string `threadId` with the frozen field/context error; reject `fromUser` unless it is literal `true` | Explicit optional-field validation in `runtime_mailbox_message_from_canonical_row` and `validate_mailbox_payload` | Existing thread-ID proof plus `repin_storage_control_steering::persisted_from_user_marker_rejects_non_true_values_like_frozen_source` compare exact errors. |

The source's `runtime-mailbox.test.ts` also asserts that a waiting-for-input notice is not taken as coordination mail. Rust tests pass 19/19 in `suite_session_1 repin_control_mailbox::` (`/tmp/pi-rust-repin2/storage3/repin-control-mailbox-after-classifier-fix.log`); touched-crate Clippy passes with `-D warnings` (`/tmp/pi-rust-repin2/storage3/clippy-shared-channel-final.log`). `wait-agent-notifications.test.ts` covers the separate aborted-agent wait path; that behavior remains owned by the wait/lifecycle rows.

## Shared channel

VERIFIED: Source commit `e904ca783` moves shared-channel operations into the child module. `a47cd475b` fixes coordination classification by projecting `body`, `kind`, `threadId`, and `storeRef.messageId` instead of casting the runtime message to a stored payload; its `runtime-mailbox.test.ts` regression keeps a waiting notice pending while taking ordinary mail. `4899a5eb2` adds a 24-hour `created_at` cutoff to list and pending reads and the `shared-channel-retention.test.ts` regression for an expired row waiting on the cleanup sweep. The same `a47cd475b` commit also changes `wait-agent-notifications.test.ts`; that aborted-agent wait behavior belongs to the separate wait/lifecycle row.

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Post trimmed, non-empty messages and map persisted origin/sender fields | `post_shared_channel_message`, `SharedChannelMessage` | `channel_body_uses_javascript_whitespace_not_rust_unicode_trim` compares source and Rust for JS-specific whitespace; `foreign_origin_same_session_is_pending_and_preserved_across_peers` compares origin-bearing source and native rows. |
| List by ID bounds, retention cutoff, order, and limit | `list_shared_channel_messages_after`, `current_shared_channel_cutoff` | `source_channel_pagination_matches_rust_limit_and_through_id` compares source and Rust first/second pages over 21 rows and an explicit upper ID bound. `source_channel_reads_ignore_expired_rows_before_retention_sweep` hides a TypeScript-written expired row before cleanup, confirms it remains persisted, then reads a fresh native row. `retained_connection_sweeps_channel_on_source_minute_timer` proves the retained-connection sweep later deletes the physical row. |
| Check pending coordination mail in mailbox-first order, then fresh channel rows after the per-recipient cursor; ignore same-session local rows but include remote origins | `has_pending_runtime_coordination_message`, `has_deliverable_runtime_mailbox_message` | The expired/fresh test checks pending false/true around the cutoff; `foreign_origin_same_session_is_pending_and_preserved_across_peers` checks remote-origin eligibility. `repin_control_mailbox::pending_runtime_mailbox_check_matches_frozen_without_claiming` covers mailbox eligibility without claiming. |
| Read/write cursors, initialize at tail, and read channel tail | `read_shared_channel_cursor`, `initialize_shared_channel_cursor_at_tail`, `advance_shared_channel_cursor`, private cursor/tail row helpers | `session_control_db::shared_channel_posts_and_cursors` and `repin_control_reciprocal::fresh_rust_channel_and_relay_cursor_names_coexist_after_ts_init` cover cursor monotonicity, tail initialization, and shared DB persistence. |
| Exclude lifecycle notices; runtime-message projection uses `storeRef.messageId` and `threadId` | `is_runtime_coordination_mailbox_message`, `mailbox.rs::is_lifecycle_notification_payload` | `repin_control_mailbox::store_ref_message_id_filters_terminal_lifecycle_notices` compares frozen/Rust classification for source-written and Rust-written terminal-ID rows; `lifecycle_thread_id_roundtrips_both_ways_and_stays_pending_on_coordination_take` covers waiting-thread projection and ordinary-mail delivery. |
| Read canonical mailbox rows and map null agent IDs to the cursor key | `mailbox.rs::read_canonical_mailbox_rows_for_recipient`, `runtime_mailbox_agent_id_key`; row conversion in `channel.rs` | `repin_control_mailbox` and the mailbox delivery/registration proofs cover recipient, host, agent, status, retention, and ordering behavior. |

The focused `repin_control_channel` target passes 6/6 (`/tmp/pi-rust-repin2/storage3/repin-control-channel-postcommit-final3.log`); `repin_control_mailbox` passes 19/19 (`/tmp/pi-rust-repin2/storage3/repin-control-mailbox-after-classifier-fix.log`). `cargo check` passes for both touched crates (`cargo-check-shared-channel-final.log`); touched-crate Clippy passes with `-D warnings` after the added pagination test (`clippy-shared-channel-final2.log`).

## Session-name revision write delta (91f3a0265)

`session_metadata.name_revision` defaults to 0 and is added to existing v15 tables. A metadata snapshot with `name` omitted preserves both the stored name and its revision; a snapshot with a name changes the stored value and increments the revision. `writeSessionName(name, expectedRevision?)` writes unconditionally when the revision is omitted, compares against `name IS NULL` for explicit `null`, and compares the numeric revision otherwise. It returns `{name, hasStoredValue, written, revision}`; a stale write returns current stored state without updating the row. A missing metadata row retains the frozen error.

Proof: `repin_control_sessions::session_name_revisions_preserve_external_writes_and_reject_stale_updates` compares frozen TypeScript and Rust results for snapshot preservation, stale and accepted writes, and clear. `repin_control_schema::name_revision_is_added_to_existing_v15_databases_in_both_runtimes` checks existing-v15 migration/default behavior. The new `repin_control_sessions::revision_checked_session_names_cross_read_one_persisted_row_both_ways` test also has TypeScript write/Rust read and Rust write/TypeScript read on one database. The session test module passes 7/7 at `/tmp/pi-rust-repin2/storage3/repin-control-sessions-postcommit.log`; the older migration and operation-script proofs remain at their recorded paths.

## Session relocation and deleted-session cleanup

VERIFIED: `020655358` moved the existing relocation helpers from `session-control-db.ts` into `session-relocation.ts` without changing their behavior or tests. `91f3a0265` added revision-checked session-name writes; its changed tests add three live-session regressions for a distinct external name, an external clear, and a same-title external write, with headless/extension harness changes. `04c240459` added `removeDeletedSessionsControlData` and changed session deletion to clear all control data for removed transcripts; its new regression checks a deleted session's running child and preserves an unrelated session.

| Source export / flow | Rust mapping | Proof |
|---|---|---|
| `writeSessionName`, `readSessionNameState`, `SessionNameState`, `SessionNameWriteResult` | `sessions.rs` name-state APIs and records | `session_name_revisions_preserve_external_writes_and_reject_stale_updates`; `revision_checked_session_names_cross_read_one_persisted_row_both_ways` |
| `listSubagentSessionPaths`, `listDescendantSessionPaths` | `list_subagent_session_paths`, `list_descendant_session_paths` | `descendants_and_atomic_archive_relocation_match_peer`; source fixtures cover plain/`.zst` aliases and descendants |
| `removeSessionMetadata`, `removeSessionsMetadata` | `remove_session_metadata`, `remove_sessions_metadata` | native removal/source read in `sandbox_profile_identity_relocation_and_metadata_delete_match_peer`; shared deletion helper is checked by `session_control_db::deleted_session_cleanup_removes_every_control_table_atomically` |
| `relocateSessionControlData`, `relocateAndArchiveSession`, `relocateAndUnarchiveSession`, and path-row helpers | `relocate_session_control_data`, `relocate_and_archive_session`, `relocate_and_unarchive_session`, private path/counter/owner/listener helpers in `sessions.rs` | `source_relocation_archive_unarchive_and_delete_are_visible_to_native_readers` checks TypeScript relocation/archive/unarchive/removal against Rust readers; `descendants_and_atomic_archive_relocation_match_peer` checks native archive/unarchive against frozen TypeScript readers |
| `removeDeletedSessionsControlData` | `remove_deleted_sessions_control_data`; `delete_session_tree` invokes it after file removal | The seven-table test checks cleanup, transaction rollback and unrelated-path preservation. `session_delete::deleted_session_cleanup_removes_running_agents_across_runtimes` checks frozen deletion of Rust-created rows and native deletion of TypeScript-created rows. |

The two new `repin_control_sessions` tests and seven-test module pass; the seven-table cleanup test passes 1/1. The new session-delete cross-runtime regression passes within the session-delete target. The full target has a separate current-runtime failure in `trash_without_shebang_matches_node_execution`; details are recorded in [session-delete traceability](session-delete.md). The three `session-autoname-external-name.test.ts` live extension cases are source integration tests; this row proves their revision-checked persistence primitive, not a Rust live extension-runner equivalent.

## Session sandbox-profile extraction (`session-sandbox-profile.ts`)

VERIFIED: source commit `5b22362cd` moves the existing `readSessionSandboxProfile` query and `SessionSandboxProfileRow` type out of the parent barrel; it changes no query behavior and changes no tests in the pinned range. Rust maps the read to `read_session_sandbox_profile` in `sessions.rs`; the two selected columns use a private tuple rather than a public Rust row type.

| Frozen behavior | Rust mapping / proof |
|---|---|
| Missing row returns no profile; a valid stored profile is returned only for matching metadata and stored session identity | `read_session_sandbox_profile`; `repin_control_sessions::frozen_sandbox_profile_writes_are_readable_by_rust` proves a TypeScript-written row is read by Rust, while `repin_control_reciprocal::sandbox_profile_identity_relocation_and_metadata_delete_match_peer` covers native write/read by TypeScript, relocation, and cleanup |
| Reject a stored session-ID mismatch, an invalid persisted profile, and an orphaned profile row | `sandbox_profile_read_rejects_mismatched_invalid_and_orphaned_rows`; `session_metadata_identity_is_enforced_for_sandbox_profiles` covers write-side mismatch and missing metadata |

The new focused tests pass 1/1 each at `/tmp/pi-rust-repin2/storage3/{frozen-sandbox-profile-read,sandbox-profile-row-errors}-postcommit.log`. The unchanged source `session-sandbox-profile.test.ts` also covers replace/clear, runner/selector status display, and runtime restore/fork/new-session behavior; those are adjacent source integration tests, not changes in the extracted read module.

## Architect request queue extraction (`architect.ts`)

The extracted module's request bodies match the corresponding `4f9e6f8a4` functions in the former monolith. The Rust mapping is `requests.rs`:

| Frozen behavior | Rust behavior / proof |
|---|---|
| Trim request bodies, reject empty input, persist optional project path and return row ID | `post_architect_request`; `differential_control_db::operation_scripts_match_the_pinned_typescript_module` |
| List pending rows by ascending ID with `max(1, floor(limit))` | `list_pending_architect_requests`; operation-script differential |
| Requeue claims older than two minutes, then claim pending rows by ID in an immediate transaction | `claim_pending_architect_requests`; operation-script differential and `session_control_db::architect_requests_claim_renew_and_complete` |
| Renew unique IDs in input order; update only matching claim tokens; report the first lost claim | `renew_architect_request_claims`; operation-script differential and Rust lifecycle test |
| Complete only a matching claimed token and optional sender | `complete_architect_request`; operation-script differential and Rust lifecycle test |

`cross_implementation_control_db::architect_requests_cross_implementations` is the bidirectional persistence proof: frozen TypeScript writes/Rust reads, then Rust writes/frozen TypeScript reads. It also alternates Rust and TypeScript claim, renew, and completion operations on both rows. It passes at `/tmp/pi-rust-repin2/storage/test-architect-reciprocal-full.log`; `session_control_db::architect_requests_claim_renew_and_complete` passes at `/tmp/pi-rust-repin2/storage/test-architect-lifecycle-postcommit.log`. The operation-script differential also passes at `/tmp/pi-rust-repin2/storage/test-control-db-operation-scripts-postcommit.log`.

## Shared helper extraction (`helpers.ts`)

The extracted module maps the former monolith's shared helpers to native storage code. `writeCanonicalMailboxPayload` matches `write_canonical_mailbox_payload` in `mod.rs`; `withImmediateTransaction` maps to `with_immediate_transaction` and uses `BEGIN IMMEDIATE`, commit on success, and rollback on callback error; `normalizeSessionName` maps to `normalize_session_name` with JavaScript trim semantics. The current-pin `TERMINAL_AGENT_ROW_TABLES` constant matches the three tables and order in `retention.rs`. `TableInfoRow` and `PersistedAgentRow` are type-only; the latter's detached-artifact consumer remains an open row.

`parseProcessIdentity` now uses `parseStoredJsonObject(value, context)` in the extracted source. Rust `parse_process_identity` matches normal OS-generated identity values. Malformed persisted JSON/error wording and non-OS numeric identities remain recorded invalid-persisted-data gaps: frozen checks safe integers, while the native `pid` carrier is `u32`. Do not infer exact parity for those values.

| Behavior | Existing proof |
|---|---|
| Name normalization, including raw UTF-16 units and SQLite text-boundary projection | `session_control_db::session_name_normalization_matches_the_typescript_helper`; `lossless_runtime_mailbox::session_name_normalization_retains_units_until_sql_text_binding` |
| Immediate transaction rollback/reentry and original callback behavior | `session_control_db::runtime_mailbox_routing_preserves_payload_order_and_identity`; `repin_storage_control_reentrant` |
| Canonical mailbox updates and stored-object migration | operation-script differential and `repin_control_schema` migration fixtures |
| Terminal table cleanup | `repin_control_terminal_retention::terminal_agent_retention_matches_the_frozen_control_db_opener` |

Runtime fault gaps: if `COMMIT` fails, frozen JavaScript attempts `ROLLBACK`, while Rust returns the commit error without that attempt. If rollback fails while handling either error, frozen JavaScript surfaces the rollback error; Rust preserves the original callback/commit error. These are SQLite runtime-fault shapes covered by the standing gap policy.

## Control DB path extraction (`control-db-path.ts`)

The current-pin module's storage exports map to `get_control_db_path` (`mod.rs`), `claim_codex_restriction_recovery` (`incoming.rs`), `read_running_session_id_by_pid` (`health.rs`), and `is_known_local_session` (`mailbox.rs`). The PID lookup selects the newest `updated_at` row for that PID with `check_status = 'ok'`; no match returns `undefined` in TypeScript and `None` in Rust.

`differential_control_db::operation_scripts_match_the_pinned_typescript_module` now writes two running rows and a newer non-running row for one PID, then checks the latest eligible session and a missing PID. The RED at `/tmp/pi-rust-repin2/storage/test-control-db-path-red.log` failed because the Rust operation mapper lacked the export; GREEN is `/tmp/pi-rust-repin2/storage/test-control-db-path-green.log`. Existing `repin_control_exports::restriction_claim_and_known_local_admission_share_peer_state` and `session_control_db::control_db_path_joins_control_sqlite` cover the other exports.

Scope note: `cli/control-command.ts` uses this helper to target `pi control send --pid`. The parent assigned that caller to the CLI lane. This storage row closes the API only; it does not close the CLI caller or claim its user-visible behavior is ported.

## Incoming history extraction (`incoming-history.ts`)

`writeLastMessage`/`readLastMessage` and prompt-history operations map to `sessions.rs`. The stored last-message row is returned only when its role is `assistant`. Prompt recording trims content and skips empty/consecutive duplicates; history reads order by descending row ID and use the supplied limit.

The current source changed the successful empty-database migration result from the former monolith: after all prepared rows are inserted, it returns `readPromptHistoryRows(db, limit)`, not the raw legacy slice. Rust now rereads the persisted rows on that branch. It keeps the frozen raw-slice result when preparation yields no rows and reads the current DB if another writer inserted rows first.

`differential_control_db::prompt_history_migration_matches_trimmed_persisted_rows_bidirectionally` uses separate actual-source and Rust databases, compares the migration result, then cross-reads each database with the other runtime. Its RED exposed raw Rust output `[' one ', 'two', 'two', 'three ']` against source output `['one', 'two', 'three']`; GREEN: `/tmp/pi-rust-repin2/storage/test-incoming-history-reciprocal.log`. `session_control_db::prompt_history_deduplicates_and_migrates_legacy_entries` passes with the updated expected return at `/tmp/pi-rust-repin2/storage/test-incoming-history-native.log`.

## Detached artifact listing (`detached-job-artifacts.ts`)

`listDetachedArtifactAgentsUpdatedAtOrBefore` maps to `list_detached_artifact_agents_updated_at_or_before` in `agents.rs`. Both select rows whose persisted `updatedAt` is at/before the cutoff, whose lifecycle is `completed`/`failed`/`aborted`, and whose `result.fileRefs` includes `Bash output` or `Pyrun output`; both order by timestamp, session path and agent ID. The returned agent retains unknown nested fields.

`differential_control_db::detached_artifact_listing_reads_source_and_rust_databases` verifies TypeScript writes/Rust reads, then Rust writes/TypeScript reads. It covers eligible and excluded lifecycle, label and cutoff rows, ordering, and `futureData` retention. GREEN: `/tmp/pi-rust-repin2/storage/test-detached-artifacts-diff-green.log`. The native filter test passes at `/tmp/pi-rust-repin2/storage/test-detached-artifacts-native.log`. Malformed-object validation remains in the open `codecs.ts` audit; the separate detached-job cleanup row remains open.

## Codec extraction (`codecs.ts`)

The 19 function bodies were compared with the former monolith. The current pin keeps the empty-host fallback and adds one mailbox-payload rule: a present `fromUser` must be literal `true`. Rust returns the frozen `Invalid persisted fromUser at <context>: expected true` error; the source/native upsert test compares this branch.

| Source export | Rust mapping |
|---|---|
| `addRuntimeMailboxRouting`, `assertRuntimeMailboxRouting` | `schema.rs`; enqueue/compare callers in `mailbox.rs` |
| `stripRuntimeMailboxDeliveryState` | `mailbox.rs::strip_runtime_mailbox_delivery_state` |
| `nullableStringField`, `optionalStringField`, `requireStringField` | `mod.rs::require_native_string_field` and `runtime_mailbox_message_from_canonical_row` |
| `toRuntimeMailboxMessageKind`, `toRuntimeMailboxMessageStatus` | `mod.rs::to_runtime_mailbox_message_kind`, `to_runtime_mailbox_message_status` |
| `parseSteeringCheckpoint`, `parseFileRefs` | `mod.rs::parse_steering_checkpoint`, `parse_file_refs` |
| `validateMailboxPayload`, `validatePersistedAgentPayload`, `validatePersistedAgentRevisionAndNotificationPolicy`, `rejectLegacyArtifactFields` | `mod.rs` validators; recursive SQLite mutation is `schema.rs::strip_legacy_artifact_fields` |
| `parseStoredJsonObject`, `parseJsonObject` | `mod.rs::parse_stored_json_object_lossless`, `parse_json_object_lossless` |
| `isNonterminalLifecycle` | `agents.rs::is_nonterminal_lifecycle` |
| `arraysEqual` | Ordered `Vec` equality in `schema.rs` lifecycle migration state comparisons |
| `stripLegacyArtifactFields` | `schema.rs::strip_legacy_artifact_fields` |

Current-pin proof passes: the control-DB operation-script differential; schema-constraint test; 8 lifecycle tests; empty-host retry source/native test; and zero-limit source/native test. Logs: `/tmp/pi-rust-repin2/storage/test-codecs-operation-script.log`, `/tmp/pi-rust-repin2/storage/test-codecs-artifact-constraints.log`, `/tmp/pi-rust-repin2/storage/test-codecs-lifecycle.log`, `/tmp/pi-rust-repin2/storage/test-empty-host-current-source.log`, `/tmp/pi-rust-repin2/storage/test-zero-limit-current-source.log`.

Recorded invalid-persisted-data gaps: the current TypeScript nullable/optional field helpers throw on missing or wrong-typed address/optional text fields; Rust's `runtime_mailbox_message_from_canonical_row` maps wrong-typed optional text to `None`. `parseStoredJsonObject` also attaches a JavaScript `cause` for malformed JSON that the Rust error carrier does not preserve. These values are outside valid writer-produced records. `parseFileRefs` matches POSIX `isAbsolute`; Windows path rules remain the existing platform gap.

Test-fixture note: the old empty-host and `limit=0` discrepancy assertions described the prior source pin. They now match the current source and pass. Runtime mailbox registration now accepts the current loaded-entry predicate callback; the focused transcript audit and oracle updates are recorded in [runtime-mailbox-transcript](runtime-mailbox-transcript.md). The remaining control-database rows stay open.

## Historical frozen audit — 2026-10-25 (source `4f9e6f8a4`)

Closed at the prior source pin under the user-observable parity bar: all 7547 lines/127 exported functions and their normal private branches mapped to the native module. This audit does not close the re-pin row for `258073c32`; current re-pin evidence is recorded below. Final whole-runtime integration is parent-owned.

| Features / branches | Native area | Proof |
|---|---|---|
| Path/open/transaction callbacks, original throws, runtime UUIDv4/cache, retained reentry/release, cleanup/no-write reads | mod/retention | callback, instance, owned-child reentry and contended-read fixtures; exact-age cleanup |
| Incoming/restriction claim/status; last message, prompt history/migration, health and counters | incoming/health/sessions/agents | reciprocal base flow, exports/whitespace, history limits |
| Canonical enqueue/retry/routing/hosts/birth, claim/take eligibility, original predicate rejection, read/public reference normalization, release/fail/CAS-delete and receipts | mailbox/schema/mod | reciprocal mailbox flow, raw JSON/order/CAS, eligibility/reference-wire/acceptance fixtures |
| Registration/replacement/probe rejection, nonce/PID ownership, retirement/health generations, trusted paths, live IDs/single coordination recipient, dead-claim recovery and real wake | mailbox | listener/legacy-owner/probe/path, mailbox/export/recovery and owned SIGUSR2 fixtures |
| Trim/import origins, post/read/tail, monotonic cursors, pending-coordination classification and retention | channel/retention | channel fixture and reciprocal channel/cursor flow |
| Architect claims/renewal/completion; supervisor priority, deadline/recovery, tokens/kinds, cancellation/requeue/late completion | requests | request priority/recovery/cancellation fixtures and reciprocal supervisor flow |
| Metadata/sparse writes/name clears, model/thinking/goal/sandbox, resume/empty/archive selection, descendants/aliases, delete/atomic relocation/archive/unarchive | sessions | session/export fixtures, reciprocal metadata/rollback/base flows, Unicode archive ordering |
| Agent raw/copy bytes, child/attachment guards, activity/model/slot/transcript, ownership/acquisition, steering/detach/lifecycle/terminal CAS, detached finalize/recovery/replay and outbox acknowledgements | agents/lifecycle | reciprocal agent/outbox flow; acquisition/metadata/cancellation/recovery/finalization/wire fixtures |
| Primary DDL/PRAGMAs, future versions, v14/v15 quiescence/self-restart, legacy leases/counters/names/lifecycle/mailbox/outbox/artifacts/columns and birth/rejection triggers | schema | exact source/native schema; migration/reverse-init/constraint fixtures and compact reciprocal table flows |

Final light proof: suite_core_4 repin_control_reciprocal8 PASS; native routing1, retained-reentry1 and reference-wire1 PASS. Protected strict .mts fixture types PASS with unchanged compiler options. Workspace all-target check and formatting PASS. Warning-mode Clippy storage/fixture targets PASS with zero owned changed-line diagnostics; inherited global lint debt is not a clean-workspace claim. Manual changed-line Rust/TS readability audit found no remaining introduced issue. Compact reciprocal/type proofs atd69e6199c remain applicable after76d25b687's type-only callback alias. The final routing-only correction restores frozen BEGIN IMMEDIATE and samples its timestamp after lock acquisition; `/tmp/storage3-control-routing-transaction-{red,green}.log` adds one native exact-error/rollback check to the existing routing byte/order/idempotence test. Logs: `/tmp/storage3-control-light-reciprocal-valid.log`, `/tmp/storage3-control-light-{native-routing,reentrant-final,reference-wire-final}.log`, `/tmp/storage3-control-mts-types.log`, `/tmp/storage3-control-close-clippy-{storage,fixtures}.{jsonl,log}`; command/revision ledger `/tmp/storage3-proof-ledger.md`.

Standing gaps: pathological/wrong-typed JSON, OS/runtime faults, numeric extremes, Windows-only branches and engine/scheduling oddities follow the current parity exclusions; no new carrier/API or fault-hunting matrix.

Hostname reads share the existing OsStr→JsString Node byte-ingress decoder for routing, local claims and notification checks; no control-DB to_string_lossy path remains.

Fixture: `oracle/control-db-oracle.mts` is the single ESM fixture; all Rust callers use it. This replaces the former CommonJS-classified .ts path after protected TS1479, without copies, alternate paths or compiler-option changes.

## Supervisor response JSON preservation (F01, 2026-10-26)

Frozen `session-control-db.ts:1740–1752,1923–1945` parses/stores the response directly; it validates only the response kind against the request kind. `SupervisorRequest.response` now retains `JsValue`, and `complete_supervisor_request` accepts that lossless value without a typed round trip. `SupervisorResponse` remains a typed consumer projection; service-created decisions retain their existing constructor order.

Reciprocal tests `repin_control_requests::supervisor_ts_completion_preserves_response_wire_on_native_read` and `supervisor_native_completion_preserves_ts_response_wire_in_sqlite_and_peer_read` use the actual frozen public producer/claim/completion/read APIs. They compare full public JSON strings and exact SQLite `response_json` bytes for kind/reason/instructions order and an unknown nested property with a lone-surrogate value. Valid RED: `/tmp/accept-supervisor-order-red-valid.log`; GREEN (five request tests): `/tmp/accept-supervisor-order-green.log`. The initial RED attempt had a fixture callWire argument error and is not behavioral evidence. Existing response-kind rejection and claim-fencing assertions remain unchanged. No new dependency, schema, source delta or gap.

## Reply routes and question requests (258073c32)

VERIFIED: the pinned `session-control-db/supervisor.ts` writes `replyTo` to the existing `reply_to_json` column, exposes it on `SupervisorRequest`, and cancels by `senderSessionId` plus `replyTo.requestId`. Rust carries the public route as raw `JsValue` to retain unknown properties and JSON order, and at that pin allowed cancellation of pending/claimed requests plus completed `question` requests; the e731bb033 re-pin below narrows this to pending, claimed, and escalated requests. The schema migration was already present.

VERIFIED: `question` is a request kind, with `answer`/`escalate` response kinds and `{answer, reason}` answer entries. Rust stores response JSON losslessly, exposes the question-answer type, and the Supervisor service validates exact question coverage and nonblank answers/reasons.

VERIFIED: the reciprocal route test compares TypeScript/native public request JSON (including an unknown nested route property) and exact `reply_to_json` bytes, then exercises source-to-Rust and Rust-to-source cancellation (`/tmp/pi-rust-repin2/storage2/test-routes-final1.log`). Mailbox request/reply and parser proofs are listed in [Supervisor mail](supervisor-mail.md).

Earlier route/question proof at `fccdbaba0446ad132e22ca940edef6d22410e962`: supervisor differentials 24/24, client tests 6/6, service/main tests 19/19 (two child helpers intentionally ignored), control DB tests 60/60 and reciprocal flows 8/8. Logs: `/tmp/accept-supervisor-order-{service,client,supervisor,control,reciprocal}.log`. Strict Clippy passes for storage/tools all targets and coding-agent lib/bins plus the five affected test targets (`/tmp/accept-supervisor-order-clippy-{storage-tools,consumers}.log`). Targeted lib/bin cargo check, pre-commit format check and source inventory pass; inventory remains 686 rows/186679 lines with zero mismatches. Manual changed-line Rust readability audit found no introduced issue; optional metrics executable is unavailable. Exact commands/scope/results: `/tmp/accept-supervisor-order-proof-ledger.md`. No whole-workspace or independent verification claim.

## Supervisor question escalation, answers, and revisions (e731bb033)

VERIFIED: pinned `supervisor.ts` adds newest-first question listing, an `escalated` state without `completedAt`, atomic first-user-answer completion, local-answer storage on withdrawal, and answer revision for completed or cancelled questions. `types.ts` adds answer source and revision time. Rust maps these APIs in `requests.rs` and carries optional `localAnswers` through local and remote cancellation mail. Bidirectional frozen proofs pass: `repin_control_question_requests` 3/3, `repin_control_requests` 8/8, and `supervisor_mail` 7/7. Touched storage/tools/agent Clippy and package check pass.

CROSS-LANE GAP: frozen `supervisor/request-evaluation.ts` sends replies for both `completed` and `escalated` question rows, and the Supervisor-session extension opens panels for `escalated` rows. Rust `request_evaluation.rs` still sends only `completed` rows, and `supervisor_session/server.rs` still requires `Completed`; frozen `supervisor/service.ts` also tags model answers with `answeredBy: supervisor`, which Rust `service.rs` does not yet set. cli-ext owns these integrations.

## Supervisor queue order and persisted-row validation

VERIFIED: `44fcb4b06` adds source-context errors for malformed persisted supervisor payloads and responses. `ed7437b2c` extracts the queue module; `4b196ec87` adds the `question` kind, `answer`/`escalate` responses, and lowest queue priority; `6b849e076` persists `replyTo` and changes cancellation to a route; `c595877d1` allows a route to cancel a completed question. Source tests added or changed in this range include `session-control-db.test.ts`, `suite/supervisor-questions.test.ts`, and `supervisor-request-repository.test.ts`.

| Source behavior | Rust mapping | Proof |
|---|---|---|
| Parse persisted payloads and routes as objects; parse responses as objects with a string `kind`; omit empty response/route strings | `supervisor_request_from_row`, `parse_supervisor_response`, `parse_supervisor_reply_to` | `malformed_supervisor_request_json_errors_match_frozen_source` compares exact payload/response errors and checks empty response/route omission against the frozen reader. |
| Claim only when no active claim exists; order approvals, goal reviews, advisory, then questions, with ID order within a priority | `read_next_supervisor_request_to_claim`, `claim_next_supervisor_request` | `supervisor_question_priority_matches_frozen_request_order` posts six requests in reverse priority to separate source/native databases and compares all claims and completions, including ID order within goal and question priorities. |
| Post/read requests, enforce response-kind rules, preserve response bytes, recover expired deadlines, and requeue unexpired claims | `post_supervisor_request`, `read_supervisor_request`, `complete_supervisor_request`, `recover_supervisor_requests`, `requeue_supervisor_request` | Existing `repin_control_requests` wire/recovery/response tests and `session_control_db::supervisor_requests_prioritize_approvals_and_validate_responses`; the differential operation script covers the public queue sequence. |
| Persist and cancel by reply route, including pending/claimed requests and completed questions | `post_supervisor_request`, `cancel_supervisor_request_by_route` | `supervisor_question_routes_and_cancellation_match_frozen_storage_both_ways` checks reciprocal route bytes and completed-question cancellation; `cancelled_peer_request_stays_cancelled_and_rejects_completion` uses the frozen route contract. |

VERIFIED: `cancel_supervisor_request` is called by `pi-coding-agent-tools/src/supervisor/client.rs`; the frozen `supervisor.ts::cancelSupervisorRequest` contract maps to `cancel_supervisor_request_by_route`. INFERRED: the sender-fenced helper serves a separate native consumer, not a compatibility fallback for the route API. Focused proof passes: `repin_control_requests` 8/8 (`/tmp/pi-rust-repin2/storage3/repin-control-requests-after-fix-final3.log`), `session_control_db::supervisor_` 3/3 (`/tmp/pi-rust-repin2/storage3/session-control-db-supervisor-after-fix.log`), and `differential_control_db` 5/5 (`/tmp/pi-rust-repin2/storage3/differential-control-db-after-supervisor-fix.log`). Touched-crate `cargo check` and Clippy pass (`cargo-check-supervisor-final.log`, `clippy-supervisor-final3.log`).

## Empty listener-path assertion (2026-10-25)

Actual-source RED `/tmp/storage3-control-listener-path-red.log` omits the public trusted path for an empty registration path while native exposed sessionPath:"". Registration now timestamps only nonempty supplied paths, preserving the original path value in SQLite. Source/native GREEN `/tmp/storage3-control-listener-path-green.log` covers omitted, empty and ordinary absolute paths with real public registration/read APIs. No new carrier or path fallback.

## Public mailbox reference normalization (2026-10-25)

Actual-source complete-wire RED `/tmp/storage3-control-file-refs-red.log` returns path/label references while native leaked original label/path order and unknown reference properties. The existing parse_file_refs/AgentFileReference serializer now supplies only the public projection; RuntimeMailboxMessage retains its existing lossless JsValue carrier. GREEN `/tmp/storage3-control-file-refs-green.log` compares the entire actual-source/native JSON string, including CJK filenames, and proves canonical SQLite bytes remain unchanged. This normalization follows frozen parseFileRefs; raw persistence still preserves its original fields/order.

## Retention-free reads under writer contention (2026-10-25)

Actual-source RED `/tmp/storage3-control-read-contention-valid-red.log` holds an owned SQLite BEGIN IMMEDIATE writer across both real-source and native reads. Frozen returns an empty mailbox; native's unconditional cleanup DELETE waits five seconds then fails database-locked. Mailbox/channel cleanup now performs the frozen due-row read before each conditional delete. GREEN `/tmp/storage3-control-read-contention-green.log` reads successfully while the writer remains held. Existing exact-age/invalid-birth differential remains GREEN in `/tmp/storage3-control-read-contention-clock.log`. This is ordinary WAL contention, not an injected OS fault or scheduling-race waiver. The first probe had a fixture-only JsString Display compile error and is not production evidence.

## Retained callback reentrancy (2026-10-25)

Owned-process RED `/tmp/storage3-control-reentrant-red.log` proves frozen nested withControlDb/enqueue returns ID1 while native deadlocks on its non-reentrant connection mutex. Main approved exact parking_lot for RetainedControlDb only; [dependency purpose](../../dependencies.md) and Cargo.lock are tracked. Its ReentrantMutex protects the existing RefCell/optional connection; nested callbacks borrow the same connection, while closing waits for the active-call count to reach zero. GREEN `/tmp/storage3-control-reentrant-green.log` also verifies an outer immediate transaction rolls back a nested public enqueue, leaving exactly the original message to claim. The child is bounded and killed/waited on failure; no unsafe pointer, alternate connection, fallback or production API is added.

## Runtime instance UUID wire format (2026-10-25)

Actual-source RED `/tmp/storage3-control-instance-red.log` validates frozen UUIDv4 then finds a native UUIDv7 incarnation in getRuntimeProcessInstanceId output. Generation now uses the existing random_uuid authority; its failures use the existing ControlDbError rather than panicking in the UUIDv7 generator. The public return type is unchanged. Source/native GREEN `/tmp/storage3-control-instance-green.log` checks cached wire equality, exact field order, UUID version/variant and the native live PID; three existing identity/cache tests pass in `/tmp/storage3-control-instance-unit.log`. Random values and process-specific identities are not falsely compared across runtimes.

## Empty-host mailbox wake (2026-10-25)

Actual-source process-boundary RED `/tmp/storage3-mailbox-notify-valid-red.log` receives the frozen SIGUSR2 wake but times out waiting for native enqueue with recipientHost:"". Both enqueue APIs now share the frozen absent/empty/local notification guard. The owned Node child installs its signal handler before registration and carries a recognized entrypoint argument; no provider or external process is used. GREEN `/tmp/storage3-mailbox-notify-green.log` observes real source, native stored-enqueue and native existing-row routing wakes. Retry identity remains under the existing approved empty-host delta.

## Runtime-registration probe rejection (2026-10-25)

Actual frozen baseline `/tmp/storage3-control-registration-source.log` preserves a coded TypeError from the injected live-process probe before replacement. Native API RED `/tmp/storage3-control-registration-api-red.log` accepted only bool. The existing registration option now returns Result<bool,CallbackError>; the existing ControlDbError source preserves it and aborts before listener/health mutation. The test compares full original error/call count and unchanged listener/health records. Default process probing is unchanged; no new carrier or callback family.

## Mailbox eligibility callback rejection (2026-10-25)

Actual frozen baseline `/tmp/storage3-control-eligibility-source.log` invokes the predicate twice, preserves its coded TypeError and leaves all three messages pending. Native API RED `/tmp/storage3-control-eligibility-api-red.log` could return only bool. Eligibility now returns Result<bool,CallbackError> through the existing ControlDbError callback source; failure aborts candidate collection before any claim. Tests throw at the first/second predicate and check exact original error/call count plus all unclaimed rows. Mechanical Ok adapters cover AgentSession, wait/question relay and existing fixtures; no outside-lane algorithm change or new carrier.

## Detached-finalization reference bytes and reciprocal replay (2026-10-25)

Actual-source RED `/tmp/storage3-control-finalization-red.log` shows new output references require label/path order while normalized existing references require path/label. Native used path/label for every reference, breaking canonical bytes and cross-runtime replay comparisons. The finalizer now constructs only its new output reference in the frozen order, leaving existing-reference normalization unchanged. The source/native fixture covers completed/failed/aborted outcomes, duplicate output-ref removal, complete stored bytes and TS-finalized→native-replay plus native-finalized→TS-replay.

## Superseded runtime recovery and replay (2026-10-25)

Actual-source RED `/tmp/storage3-control-recovery-red.log` exposes missing ordinary recovery branches: native rejected a live PID whose old incarnation was superseded by the registered supervisor, and rejected replay of an already recovered lost_runtime terminal row. Recovery now passes the replacement identity to the existing supersession authority and checks the frozen terminal/error/cleared-owner replay before active-runtime planning. Reconciliation supplies no replacement identity, preserving its existing behavior. Two source/native tests cover running→failed and cancelling→aborted, retained tool-call ID, unchanged replay result and exactly one terminal outbox row. Source creates both databases and primes replay through the real public API.

## Agent metadata clearing and insertion order (2026-10-25)

Actual-source RED `/tmp/storage3-control-agent-metadata-red.log` reproduces two ordinary failures: clearing lastActivity retained its previous value, and a combined activity/model update wrote model before currentActivity in canonical JSON. The activity helper now supplies the existing deletion sentinel for None; combined metadata is built in frozen currentActivity-then-model order. Source seeds both DBs; tests compare complete returned values and stored bytes. No new sentinel/carrier or metadata algorithm.

## Attached acquisition lifecycle and legacy owner guards (2026-10-25)

Actual-source terminal acquisition RED `/tmp/storage3-control-acquisition-red.log` returned invalid_agent for completed agents while native acquired ownership and advanced revision. The reader now propagates parsing failures and rejects non-recoverable lifecycles before ownership mutation, matching frozen ordering. Seven lifecycle states are tested with real registered supervisor processes and complete persisted agent/ownership comparisons.

Actual-source shared-DB RED `/tmp/storage3-control-legacy-owner-valid-red.log` preserves an alive nonce owner when its proposed replacement lacks a nonce; native incorrectly superseded it. Acquisition now reuses the existing runtime-process supersession authority (both nonces required); the duplicate weaker helper is deleted. The test uses TS registration/creation, native acquisition and unchanged persisted state. The first legacy probe had a fixture DTO comparison type error, not a production RED.

## Empty-parent creation guards (2026-10-25)

Actual-source attachment RED `/tmp/storage3-control-attachment-parent-red.log` treats an empty parent ID as main-thread attachment; native rejected it. Actual-source child RED `/tmp/storage3-control-child-parent-valid-red.log` rejects empty parent IDs before DB access, while native opened a blocked path and raised EEXIST. Attachments now use the frozen falsey-parent main alias; failed/runtime child creation returns parent_not_found before opening the DB. The first child probe failed only because its fixture supplied a nonexistent native input field; it is not production evidence.

## Detached-cancellation freshness rollback (2026-10-25)

Actual-source RED `/tmp/storage3-control-cancellation-real-red.log` shows expired cancellation timestamps advanced native lifecycle/revision while frozen rejected the command and rolled back the whole mutation. The lifecycle writer now calls the existing retention freshness authority inside the transaction, after the agent CAS and before command insertion, matching frozen ordering. The fixture compares original error, complete agent and canonical command bytes for expired/fresh cases. Earlier cancellation probe logs failed on fixture-only enum serialization/type inference/native-object JSON representation and are not production RED evidence.

## Raw agent writes versus store copies (2026-10-25)

Actual-source attachment creation RED `/tmp/storage3-control-agent-wire-red.log` shows typed agent serialization incorrectly applied store copyAccount order to a raw control-DB payload. Existing approved AgentNode order-only metadata now records object paths (including reference-array entries); no JSON values are duplicated. Raw control reads/creation/mutation retain original nested orders. Only copyAgent discards metadata for the objects it rebuilds (account root; result/reference, worker, transcript and event-stream subtrees), so store copies keep their distinct frozen constructor order. The fixture compares actual frozen/native attachment SQLite data bytes for five ordinary nested fields.

## Archive-candidate Unicode tie ordering (2026-10-25)

Actual-source RED `/tmp/storage3-control-archive-order-red.log` orders ordinary `𠮷野` and fullwidth `Ａ` filenames differently from native UTF-8 sorting. Candidate timestamps/paths now use the existing JsString SQL reader and UTF-16 ordering. The real-source fixture supplies Date to the exported selector; the native test covers date priority, equal-date filename order, cutoff equality, archived/subagent filtering and verifies selection does not archive rows. No new carrier or locale sort.

## Prompt-history migration return limits (2026-10-25)

Actual source/native RED `/tmp/storage3-control-history-red.log` shows ordinary negative migration limits returned every native legacy entry instead of frozen `slice(0, limit)`. Both prepared-empty and successful-insert returns now use the existing JS slice-index authority; persisted rows and subsequent SQLite LIMIT behavior remain unchanged. `repin_storage_control_history` covers six limits on four nonempty entries and four whitespace-only entries, comparing first return, complete stored rows and second return. Four entries prove the positive two-entry limit is not a single-page-only check. No new carrier or fallback. All12 source/native limit/history groups pass atde74f64e0 (`/tmp/storage3-control-history-green.log`); precommit workspace all-target check passes.

## Original callback throws (2026-10-25)

Actual frozen `withControlDb`/`withImmediateTransaction` baseline `/tmp/storage3-control-callback-source.log` preserves original throws and leaves the inserted row committed outside a transaction, rolled back inside one. API RED `/tmp/storage3-control-callback-api-red.log` could not represent CallbackError in ControlDbError. Main approved extending the existing shared SQLite error with one boxed callback source and From conversion, without new signatures or carriers. The existing CallbackError source walker restores original Error identity/properties and non-Error values; no new coercion or panic wrapper. The current eight-case fixture includes coded TypeError and retains existing null/string/object proof only. The eight-case source/native matrix passes at27f88577b (`/tmp/storage3-control-callback-green.log`); all-target workspace check and protected strict fixture types pass. The current60 control/public/differential/reciprocal/schema/concurrent tests also pass (`/tmp/storage3-audit-control_db.log`). Export correspondence audit finds all127 frozen exported functions represented by135 native public functions; this is correspondence, not behavioral acceptance.

## Reciprocal mailbox acceptance (2026-10-25)

`repin_storage_mailbox_compat` in `suite_core_4` proves TS enqueue → Rust claim/accept → TS read, then Rust enqueue → TS claim/accept → Rust reopen of the same recipient JSONL. Both receipts and messages survive, and canonical claims are deleted. RED `/tmp/storage2-mailbox-red.log` exposed a fixture ownership error, not a native delivery defect: frozen `deliverRuntimeMailboxMessage` rejects another process's claimant identity. SQLite reuses the deleted numeric ID, so the invalid second delivery made both final lookups see the latest row. Each runtime now registers/claims its own delivery; the frozen ownership check is unchanged. GREEN `/tmp/storage2-mailbox-green.log`: 1 differential passed. This is bounded compatibility evidence, not whole-module acceptance.

## Q15 writable-open filesystem failure

`interactive_login_defaults::authentication_completion_ordinary_defaults_match_frozen` uses real TS/Rust AgentSessions and persisted managers against a regular-file DB parent. RED `q15-auth-setter-failure-green.log` at `938d142a` is genuinely failing despite its filename: native rendered `File exists (os error 17)` rather than frozen EEXIST/mkdir/path text. `create_private_directory` now uses node_fs argument/error records; ControlDbError retains NativeNodeError and SessionManagerError retains the control error as source. AgentSession forwards that native error. Extended proof compares exact underlying error properties plus complete UI frames and the model mutation before failed metadata persistence. At `4f68b872`, all5 completion cases pass, including native error name/message/code/errno/syscall/path and full original frames; session_control_db46/46 passes and both-package all-target check has zero warnings. Grep found no other raw filesystem projections in session_control_db's open path.

## Q13 prompt-history SQLite read boundary

`read_prompt_history_rows` and `read_latest_prompt_history_entry` now request `JsString` through the existing shared Node SQLite `FromSql` implementation instead of requiring valid UTF-8 `String`. Actual frozen legacy migration uses lossless JSON and SQLite `json_extract`, so a migrated lone high unit stores ED A0 80; direct lone-unit string binding stores EF BF BD. Those two write boundaries remain unchanged. A real DB differential asserts complete stored hex bytes, first-load native units, later inserts and reopened history; the first migrated row is raw, exercising both latest-entry and full-history reads. RED was an actual rusqlite invalid-UTF-8 conversion error; shared `FromSql` makes source/native reopen and stored bytes equal. See [CustomEditor proof](interactive-custom-editor.md). This bounded correction does not establish whole control-DB parity.

## Q18 incoming content SQL boundary

`enqueue_incoming_message` now accepts native content; `IncomingControlMessage.content` and the claimed/delivered DTO retain `JsString`. SQLite's native `ToSql`/`FromSql` boundary matches Node TEXT encoding, rather than pre-repairing the input. `lossless_incoming_content` reproduces actual DTO rejection at `81c32624`, then compares native producer/claim and real stored content to the frozen source for isolated high/low units, a valid pair and NUL. Completion/failure transitions remain covered. Actual Cargo GREEN58 at `6759cfaa` across incoming content/error, control command, control differential and session-control DB (`incoming-content-incrate-green-2.log`), zero warnings. The temporary ASCII-only differential adapter is removed. Status tags and internal serialized identities remain scalar, not human content.

## Q18 incoming error SQL boundary

`fail_incoming_message` accepts `&JsString`; only its SQLite TEXT binding repairs unmatched units. `lossless_incoming_error` compares the same real source/native failure row, asserting source-equal stored text and unchanged native input. Actual Cargo GREEN1 at `37e55e61` (`native-control-boundaries-test.log`); this proves the incoming-error SQL boundary, not whole-module parity.

## Q18 single JSON authority slice

Stored agent/mailbox/request/schema JSON must use one `JsObject`/`JsValue` parser and lossless serializer, without a parallel scalar parsed object. `lossless_control_json_authority` adds source-written raw name/parentId/distinct-key metadata-patch byte preservation and native parent-request match/replacement-rejection regressions. Both pass through Cargo at `37e55e61` (`native-control-boundaries-test.log`, GREEN2). `mod.rs` now removes the scalar parsed-object helpers; validators/native string-field extraction and mailbox/agent projection consume the single lossless object. Agent metadata update/activity/model/slot/transcript APIs now accept/return `JsValue` and patch/stringify the original `JsObject`, preserving unrelated raw fields and key identity. Remaining agent persistence now reads native objects for lifecycle/terminal transitions, creation validation, descendant/parent-target lookup and dead-runtime recovery. Bootstrap/upsert validate the existing native payload directly instead of stringify→scalar-parse; canonical mailbox status now returns `Option<JsString>`. Detached finalization/replay now inspect and patch the same native agent object; supervisor response JSON and channel coordination classification serialize native values. Mailbox routing/delivery/claims, retention validation and legacy schema lifecycle/routing migration now read/mutate native objects directly; scalar mailbox-validation roundtrips are deleted. Claims serialize the same native object used for returned projection. Supervisor service and MCP permission response parsers were already native: audited without production edits. `lossless_control_response_parsers` records object/direct-string/text-content carriers with literal unpaired units and distinct argument keys (actual Cargo GREEN2 at `37e55e61`, `native-control-boundaries-test.log`). Native `session_control_db` fixtures pass 46 cases at `4cffa3fe`; store/lifecycle fixtures pass 23/23 each at `b2156192`. These bounded results are not whole-module acceptance.

Main decision (2026-10-22): process identity JSON is internal ASCII; not part of the lossless text authority. Preserve its existing serialized `String` carrier and SQL bindings; its escaped JSON representation is distinct from parsed human text/IDs. Main approved widening only the parser input to `impl Into<JsString>` so a claimant value read from native canonical JSON need not be scalarized; serializer/instance-ID/SQL carriers remain unchanged.

### Ordinary claim insertion order

Actual Cargo RED (`claim-order-incrate-red-2.log`, test fixture corrected in `c1f1f098`) showed missing `updatedAt` appended before `claimantProcessIdentity`. Frozen source `session-control-db.ts:916–922` appends `claimedAt, claimantProcessIdentity, status, updatedAt`; ordinary claims now follow that order while retaining existing key positions. `lossless_control_claim_order` claims the same source-created raw row with real source/native runtime listeners, restores the exact original row between claims, then compares canonical bytes after normalizing only volatile claim values. Actual Cargo GREEN1 at `642c0167` (`claim-order-incrate-green.log`). The earlier `callWire` double-decoding fixture failure is not production RED evidence.

## Canonical JSON counterexample — bounded regression now GREEN

The historical `489d4381` failure replaced a real TS-created body `before\ud800after` on public projection and claim. At `65e23c966`, the unchanged `repin_control_raw_json::canonical_mailbox_source_surrogate_body_survives_native_projection_and_claim` now passes against the actual frozen producer/reader (`/tmp/storage2-public-payload-final.log`): public projection and claim preserve the exact raw units. No production edit or waiver was required in this successor slice; the integrated native carriers already resolve this counterexample. This supersedes its former RED/blocker classification, not whole-module acceptance. Reciprocal public persistence8, migration4 and store-operation differential1 also pass at the same revision; [current bounded ledger](../storage-successor-proof.md).

### Newer bounded branch proofs through `056d2861`

These extend canonical persistence evidence, not public projection or whole-group acceptance.

Independent supervisor branch proof GREEN2: actual peer producers exercise approval→goal→advisory priority, exclusive in-flight claim, wrong-token requeue rejection, invalid response-kind rejection without mutation, rightful peer/native requeue/completion, relative deadline expiry and unexpired claim recovery, old-owner late-completion rejection, and completed-response stability across repeat recovery. Native-first initialization is covered in the recovery fixture. `supervisor-priority-recovery-proof.log`; no new production fix or raw-payload parity claim.

Legacy routing migration RED→GREEN2: historical claimed-routing merge now edits the original lossless canonical object, retaining raw body/distinct keys/creation/error strings while applying explicit legacy SQL routing/state fields. Both canonical CAS and migration writers now require original/raw serialized or JsObject authority; no serde-map writer remains. Delivered legacy rows still delete (`canonical-legacy-routing-green.log`). Public/store and legacy agent lifecycle migration boundaries remain open.

Legacy artifact migration RED→GREEN5: public-source-created raw mailbox body/unknown keys survive historical artifact cleanup, including array-contained artifact refs; only exact legacy keys disappear. Recursive payload migration now uses JsValue/JsObject/JsString for both mailbox/agent tables rather than normalizing unrelated values. Existing four migration fixtures still pass (`canonical-migration-raw-green.log`). Legacy routing/lifecycle writers and public store/projection boundaries remain separately open.

Agent writer RED2→GREEN9: source raw body/distinct keys survive native multi-agent pending→failed and atomic owned steering claim; canonical bytes for both now come from original lossless rows. Removed the unused serde-map CAS writer so no mutation caller can select it. Lifecycle rollback/replay/suppression8 remain passing (`canonical-agent-writers-green.log`); typed steering return payload remains a public projection blocker.

Enqueue identity RED→GREEN: source canonical U+D800 body and caller U+FFFD body previously aliased after lossy delivery-state stripping. Native now strips delivery keys from lossless JSON; both source/native reject the same collision without row mutation. Ordinary missing-birth retry remains idempotent (`canonical-enqueue-identity-green.log` GREEN2). Public projection/raw-input types remain pending.

Routing persistence RED→GREEN: a source-created unrouted message with raw surrogate body/distinct unknown keys is routed twice natively; source reads show exact original fields and routing idempotence. Routing writes modify only controlled routing fields in the original lossless canonical object. Public projection remains pending (`canonical-routing-raw-green.log`). Follow-up routing identity RED→GREEN: source raw U+D800 recipientSessionId must not alias a caller's U+FFFD recipient; source and native reject the same conflict without mutation. Routing assertions now compare canonical JsObject fields with strict UTF16 identity; typed producer fields only convert one way into JsValue. `canonical-routing-identity-green.log` GREEN2 covers rejection plus raw-field-preserving routing.

### Earlier canonical proof history

The following status/recovery evidence and root-cause description record the earlier checkpoint; newer bounded writer proofs above supersede its pending-writer inventory, not its public/store blockers.

Actual source SQL/receipt boundary: source callWire enqueue of storeRef `/fixture/\ud800/s` + messageId `\udfff` stores replacement-character SQL TEXT keys while canonical JSON `id` retains U+DFFF. A real source SessionManager receipt retains the original UTF16 refs. After verified owned-source-process exit, strict raw receipt identity does not equal row-derived SQL keys, so native recovery requeues rather than deletes. Recovery originally rewrote raw id/body/unknown keys (RED); its original-row lossless mutation now preserves them (GREEN1, `canonical-recovery-sql-green.log`). This proves row-derived returned SQL key encoding, not permission to normalize canonical/ref identity or every incoming identity interface.

Partial internal authority step: `canonical_status_mutations_preserve_source_utf16_body_and_distinct_unknown_keys` RED→GREEN preserves source U+D800 body, distinct U+D800/U+DFFF/U+FFFD unknown keys, and nested arrays through native claim/release/reclaim/fail. These mutations now parse/mutate/stringify the original lossless row and CAS its original serialized bytes. Public projection remains lossy and the combined public-read regression remains OPEN; routing/steering/store/migration writers still require the full lossless authority migration. This is not raw-regression or group acceptance.

Root: canonical `parse_stored_json_object` / `parse_json_object` still use legacy lossy serde `Value` maps, and runtime body is `String`. Lossless receipt scanning is fixed separately; it does not fix canonical payload authority or runtime payload egress. No typed-input exclusion or waiver applies to this source-created persisted JSON. Lossless public payload/egress interfaces require integration-owner coordination; no dual-authority fallback is added. Positive proofs below remain bounded, not whole-group/shared-state acceptance.

## Frozen 4f9e6f8a4 repin — bounded proof

Partial integration only; [integration status and open boundaries](../../specs/control-store-repin.md#integration-status--2026-10-21) are authoritative. The evidence below includes integrated control follow-ups through `2284dc6d`, not whole-module acceptance.

`repin_control_schema_constraints` adds behavior-only shared-schema proof with both primary initialization orders. Native and real frozen source schemas reject nested `artifactIds`/`artifactRefs` on insert and update in both agent/mailbox tables; failed writes leave original payload/timestamp/row count unchanged, and the other initializer preserves those rows. `schema-constraints-proof.log` GREEN1; no SQL-text/trigger-name assertion or whole-schema parity inference.

Whitespace pattern follow-up RED4→GREEN4 covers architect bodies, adjacent prompt-history dedup, legacy migration's original return versus trimmed stored rows, and terminal summary/error text. All native Rust trim sites in this module group now use the shared JS trim helper. Architect token renewal/completion, last-message roundtrip, sandbox identity/relocation/delete and unchanged base control rows have current bounded source-peer evidence (`whitespace-pattern-green.log`, `reciprocal-base-proof.log` GREEN8). These do not resolve the canonical JSON blocker above.

Channel trim RED→GREEN: actual source public posts distinguish JS U+FEFF/NBSP whitespace from U+0085 NEL. Native post now uses the shared JS trim helper; empty U+FEFF rejects before DB mutation. `channel-trim-green.log` focused1 pass over all three cases.

Notification-policy validation: `repin_control_validation` RED2→GREEN2 rejects null/string/number/array/object suppression values before DB setup and rejects invalid persisted policy at the restore boundary, matching TS errors. Typed input exclusions do not hide raw disk payloads.

Mutation negative control at `12acddd6`: disabling only expected-payload equality makes the real-peer-update CAS test fail at stale delivery rejection; restoring byte-identical mailbox source (SHA256 `72c1365c1b9e8d7ff7d9f243fd4b54b783523c439569113483c55695064d66f9`) makes it pass. Mutation never committed/deployed. All 127 frozen exported function names have native counterparts by source inventory; this is not 127 behavioral proofs.

Reciprocal proof: `repin_control_reciprocal.rs` GREEN6 starts fresh Rust public producers, then the same frozen TS initializes/reads, Rust mutates and the same TS reads again. Covers mailbox retry/claim/fail/delete, owned agent model/terminal/peer-ack replay, channel/cursor reserved-key coexistence, cancelled supervisor fencing, unchanged incoming/history/health/counters and archive failure after relocation rolling back metadata/counter moves.

`mailbox-order-cas-proof.log` is historical at source `4f9e6f8a4`: it covers TS upsert after a Rust claim/read snapshot, foreign claimant fences, malformed-receipt ordering, and raw null-ref short-circuiting. Its `limit=0` and empty-host observations are superseded by the `258073c32` behavior recorded in [Mailbox behavior promoted into the re-pin](#mailbox-behavior-promoted-into-the-re-pin).

Historical empty-host discrepancy at `4f9e6f8a4`: the first empty-host enqueue omitted the host, but a retry conflicted. Source `258073c32` changed the identity fallback to truthiness; Rust uses the same empty-to-local-host fallback. The current-source retry test passes at `/tmp/pi-rust-repin2/storage/test-empty-host-current-source.log`.

Migration/liveness follow-up: RED delivered legacy outbox row survives→fixed v12 copy excludes delivered; RED legacy live process identity without an incarnation is wrongly superseded→fixed nonce supersession requires both incarnations, matching the exact TS helper. `migration-live-green.log` GREEN23 across exports/lifecycle/mailbox/migrations. Explicit fixture mutations start from public-TS-created primary schema: legacy secondary routing/outbox marker, metadata missing parent/obsolete search column, monotonic legacy counters, nested artifact stripping and owned-live-owner migration refusal followed by dead-owner success. Owned Node-child exit is awaited explicitly after tsx group termination; prior wrapper wait alone was not sufficient proof of child death.

`repin_control_retention_clock` passes real TS-created SQLite state through the actual Rust retention module at a controlled relative clock, comparing frozen TS cleanup at the same clock. Exactly24h and invalid/missing/null/numeric births expire; 24h−1ms remains for mailbox/channel. Rust rows are asserted before the same TS process reloads them; no peer-row normalization or runtime clock flags. Primary schemas are never hand-built.

`repin_control_exports.rs` compile-RED→GREEN4 supplies omitted frozen exports: resume metadata returns None only for an empty metadata index (Some(empty) after filters), cwd/literal-prefix/archive selection, empty-main candidates; peer-global restriction recovery claims; known-local metadata/health admission; live agent IDs over a real owned TS process lifetime; transaction-owned enqueue rolls back an ID collision and exposes only committed rows. Resume/empty queries cover both initialization orders. Exposes source `withControlDb` / `withImmediateTransaction` and transaction enqueue / notify-recipient primitives required by the later host-relay store; no relay transport is implemented here.

`repin_control_lifecycle.rs` RED4→GREEN7: direct steering consumes its canonical row and returns original payload/status; take-owned-steer atomically advances agent + claims row; an AFTER-agent-update fixture mutation forces message CAS failure and rolls back both changes; suppressed detached finalization emits no transport; finalization replay survives TS outbox deletion. Added missing cancellation suppression input (compile-RED): same-lifecycle suppression increments revision without a duplicate cancel command. Owned TS child process death exercises dead-runtime suppression with a real Rust supervisor identity/listener. No fabricated process IDs. Canonical delivery snapshot retains raw JSON extras; source store copyMessage deliberately drops them.

Retained cleanup / null birth: `repin_control_channel::retained_connection_sweeps_channel_on_source_minute_timer` RED→GREEN proves a retained Rust connection sweeps TS-mutated old channel rows on the real source 60s interval without reopen (60.65s targeted batch). Null-birth validation/defaulted retry RED→GREEN; same TS/Rust unknown delivered-status projection is `failed`, and senderHost survives projection. `retained-null-green.log`: 10 targeted tests pass.

Historical limit-zero discrepancy at `4f9e6f8a4`: a zero limit claimed all rows. Source `258073c32` now returns no rows; Rust does the same. The current-source fixture passes at `/tmp/pi-rust-repin2/storage/test-zero-limit-current-source.log`.

`repin_control_agents.rs` RED3→GREEN3: TS-created mailbox birth remains immutable through Rust upsert; successful message consumption deletes peer row; TS-created owned child → Rust terminal commit → TS outbox delete → identical Rust replay succeeds; Rust outbox acknowledgement deletes and repeat acknowledgement returns false. Outbox delivery signature now matches `(db,record)` (removed obsolete timestamp), status excludes delivered, cleanup targets poisoned only. Mailbox failure mutations use payload CAS and creation cutoff; state/status reads filter birth retention. Expanded stale-failure/migration/suppression/finalization proof still pending.

`repin_control_mailbox.rs` RED5→GREEN5: real TS missing-birth enqueue → Rust idempotent retry/collision rejection; take yields claimed, stale payload cannot delete, release/reclaim then CAS-delete is visible to same TS; foreign-host/session-ID collision cannot claim/consume; creation-age expiration ignores fresh updates; dead owned TS claimant with a complete receipt is deleted rather than requeued on Rust registration. `repin_runtime_mailbox_transcript.rs` RED→GREEN proves raw persisted refs (including `[{}]`), null/malformed complete-record errors, ignored partial final JSON and inactive-branch receipt ordering. Shared [receipt scanner](runtime-mailbox-transcript.md) is the only recovery reader.

Source runtime status is pending/claimed/failed; unknown statuses project failed, not throw. `senderHost` and recipient host routing fields are represented. `markRuntimeMailboxMessageDelivered` retains its source export but now host-guards and CAS-deletes; removed `consumeRuntimeMailboxMessage` had no production caller. `takeRuntimeMailboxMessagesForDelivery` claims only; acceptance/fsync callers and expanded reverse-init/migration/retention-boundary proof remain pending. No SQLite-fixture crash-safety claim.

`repin_control_channel.rs` reproduces and resolves dropped origins/self-filter and initialization retention: imported same-session origins remain pending, origin fields survive TS/Rust projection, cursor decreases do not regress peer state, old relative-age TS-created rows expire on Rust initialization. Retained-connection timer proof is recorded above. `repin_control_requests.rs` reproduces cancelled→completed misprojection; resolves cancellation read, sender-fenced pending/claimed cancellation, repeat/wrong-sender rejection and token-fenced late completion. Three targeted tests pass.


`repin_control_sessions.rs` proves real TS-created v15 → Rust read/write → same TS read/reopen, and fresh Rust → TS initialization → Rust write → TS read. Removed `all_messages_text` from schema, public metadata and producer snapshots. NULL name/explicit clear survives peer writes. Candidate archive selection does not mutate rows. Descendant/subagent exports match plain/archived parent aliases; combined relocation/archive and relocation/unarchive commit together. Bulk metadata removal matches source.

`repin_control_schema.rs` proves Rust-first default INSERT birth, origin uniqueness and restriction-request uniqueness before TS initialization. Four focused tests pass; no whole-module claim. Retention-boundary proof, legacy payload migration proof, remaining mailbox/lifecycle/store deltas and failure-injected atomicity proof remain pending. Existing proofs below are historical, not renewed against the frozen pin. Central coverage remains unchanged.


Historical inventory below predates the current audit; current frozen source is7547 lines at the common pin.
Rust: `crates/pi-coding-agent-storage/src/core/session_control_db/` (`mod.rs`, `schema.rs`, `sessions.rs`,
`incoming.rs`, `mailbox.rs`, `requests.rs`, `channel.rs`, `health.rs`, `agents.rs`, `lifecycle.rs`).

The shared `control.sqlite` is opened by TypeScript and Rust processes at the same time. The historical inventory below maps intended contracts and earlier tests; it does not establish frozen-pin equivalence of every SQL statement, migration or transaction boundary.

## Frozen persisted DDL refresh (2026-10-21)

`cross_implementation_control_db::schema_text_and_pragmas_match_the_typescript_module` reproduced eight persisted `sqlite_master.sql` differences (50 objects on both sides): creation-age index, parent/empty-session indexes, channel creation/origin indexes, restriction-claim table, terminal-outbox table comment and default-birth trigger. Rust DDL strings now copy frozen bytes, including whitespace/comments (`session-control-db.ts` initialization and `MAILBOX_CREATED_AT_MS_SQL`). Fresh-schema cross-implementation tests pass all four cases, including byte-identical schema/PRAGMAs. A comment-only DDL mutant fails the exact schema assertion; restored. Existing DB definitions are not rewritten, matching source IF NOT EXISTS behavior. This is bounded persisted schema parity, not new SQL behavior or whole-module acceptance. Fresh fixture clocks and deleted-row/outbox assertions in `session_control_db` and `terminal_outbox_delivery` follow frozen creation-age expiry and canonical deletion.

## Schema and connection

| Contract | Rust | Proof |
|---|---|---|
| `CONTROL_DB_SCHEMA_VERSION = 15` | `CONTROL_DB_SCHEMA_VERSION` | `schema_and_pragmas_match_the_shared_contract`, `legacy_database_migrates_to_schema_fifteen`, `unsupported_future_schema_is_rejected` |
| `CREATE TABLE`/`CREATE INDEX` for all 17 tables | `schema.rs::CREATE_SCHEMA_SQL` | `cross_implementation_control_db::schema_text_and_pragmas_match_the_typescript_module` |
| Migration from legacy counters, payloads, runtime owners, outbox, mailbox, lifecycle rows, architect/listener/session-metadata columns | `initialize_schema` + `migrate_*` | `legacy_database_migrates_to_schema_fifteen` |
| Legacy artifact-field rejection triggers | `create_legacy_artifact_field_triggers` | migration test; trigger names asserted by cross-language schema test |
| `journal_mode=WAL`, `synchronous=NORMAL`, `busy_timeout=10000` | `configure_shared_sqlite_database` | `schema_and_pragmas_match_the_shared_contract`, cross-language schema test |
| `getControlDbPath(directory = getUserStateRoot())` | `get_control_db_path(&Path)` | `control_db_path_joins_control_sqlite` |
| `getRuntimeProcessInstanceId()` | `get_runtime_process_instance_id()` | listener registration/claim tests |
| `retainControlDbConnection()` | `retain_control_db_connection()` + `RetainedControlDbGuard` | `retained_connection_survives_and_releases` |

Operations retain their frozen explicit transaction boundaries; other single-statement writes are atomic SQLite statements. Reads use a short-lived or retained connection. `ControlDbError` carries the SQLite contention flag used by the
TS `isSqliteContentionError` retry branches.

## Exported symbols by area

All names below are re-exported from `pi_coding_agent::core::session_control_db` under the
snake_case form of the TypeScript name; the area's test file is `tests/session_control_db.rs`
unless noted.

| Area | TypeScript exports | Rust functions | Tests |
|---|---|---|---|
| Incoming messages | `enqueueIncomingMessage`, `claimLatestIncomingMessage`, `completeIncomingMessage`, `failIncomingMessage`, `readIncomingMessageStatus`, `IncomingControlMessage` | `incoming.rs` | `incoming_claim_returns_none_when_queue_is_empty`, `incoming_messages_claim_supersedes_pending_rows`, `repin_control_reciprocal::incoming_messages_route_by_session_across_implementations` |
| Runtime mailbox | `enqueueRuntimeMailboxMessage`, `enqueueStoredRuntimeMailboxMessage`, `recoverDeadRuntimeMailboxClaims`, `takeRuntimeMailboxMessagesForDelivery`, `claimRuntimeMailboxMessages`, `readRuntimeMailboxMessageForDelivery`, `deliverRuntimeMailboxMessage`, `consumeRuntimeMailboxMessageByStoreRef`, `markRuntimeMailboxMessageDelivered`, `releaseRuntimeMailboxMessageClaim`, `failRuntimeMailboxMessage`, `readRuntimeMailboxMessage`, `listRuntimeMailboxMessages` | `mailbox.rs` | `runtime_mailbox_routing_preserves_payload_order_and_identity`, `runtime_mailbox_claim_respects_registered_listener_pid`, `runtime_mailbox_claim_deliver_and_consume`, `mailbox_status_transitions_require_pending_state` |
| Listener registration | `registerRuntimeMailboxListener`, `registerTemporaryRuntimeMailboxWaiter`, `retireRuntimeMailboxListener`, `readRuntimeMailboxListener`, `listRuntimeMailboxListeners`, `assertMainSessionRuntimeAvailable`, `resolveOwnMainRuntimeCoordinationRecipient`, `SessionOpenElsewhereError`, `RuntimeMailboxListener`, `RuntimeMailboxRegistrationOptions`, `RuntimeMailboxAddress`, `RuntimeMailboxStoreRef` | `mailbox.rs`; typed kind `ControlDbErrorKind::SessionOpenElsewhere` in `sqlite.rs` | `session_health_and_listener_registration_track_generations`, `runtime_mailbox_claim_respects_registered_listener_pid`, `repin_storage_control_eligibility` |
| Architect requests | `postArchitectRequest`, `listPendingArchitectRequests`, `claimPendingArchitectRequests`, `renewArchitectRequestClaims`, `completeArchitectRequest`, `ArchitectRequest*` | `requests.rs` | `architect_requests_claim_renew_and_complete` |
| Supervisor requests | `postSupervisorRequest`, `readSupervisorRequest`, `claimNextSupervisorRequest`, `recoverSupervisorRequests`, `hasPendingSupervisorApprovalRequest`, `requeueSupervisorRequest`, `completeSupervisorRequest`, `cancelSupervisorRequest`, `SupervisorReplyRoute`, `SupervisorQuestionAnswer`, `Supervisor*` | `requests.rs` | `repin_control_requests::{supervisor_question_priority_matches_frozen_request_order, malformed_supervisor_request_json_errors_match_frozen_source, supervisor_question_routes_and_cancellation_match_frozen_storage_both_ways}`; `session_control_db::supervisor_requests_prioritize_approvals_and_validate_responses` |
| Shared channel | `postSharedChannelMessage`, `listSharedChannelMessagesAfter`, `readSharedChannelCursor`, `hasPendingRuntimeCoordinationMessage`, `isRuntimeCoordinationMailboxMessage`, `initializeSharedChannelCursorAtTail`, `advanceSharedChannelCursor`, `readSharedChannelTail`, `SharedChannelMessage`, `PostSharedChannelMessageInput` | `channel.rs`, `mailbox.rs` | `shared_channel_posts_and_cursors`, `repin_control_channel`, `repin_control_mailbox::store_ref_message_id_filters_terminal_lifecycle_notices`; differential `empty_channel_body_error_matches` |
| Session health | `readSessionHealth`, `listSessionHealth`, `writeSessionHealth` | `health.rs` | `health_record_round_trips_all_statuses` |
| Session metadata | `writeSessionMetadata`, `readSessionMetadata`, `listSessionMetadata`, `listActiveSessionMetadata`, `listArchivedSessionMetadata`, `findActiveSessionMetadataById/Name`, `removeSessionMetadata`, `isSessionRootIndexed`, `markSessionRootIndexed`, `archiveSession`, `unarchiveSession`, `archiveSessionsOlderThan`, `SessionMetadata`, `WritableSessionMetadata` | `sessions.rs` | `session_metadata_round_trips_and_archives`, `session_metadata_write_preserves_archived_state_and_index_flag`, `repin_control_exports::session_root_index_markers_cross_read_between_frozen_and_native` |
| Named sessions / relocation | `normalizeSessionName`, `writeSessionName`, `readSessionNameState`, `relocateSessionControlData`, `SessionNameState` | `sessions.rs` | `named_sessions_and_relocation_move_all_control_rows` |
| Last message / prompt history | `writeLastMessage`, `readLastMessage`, `recordPromptHistoryEntry`, `readPromptHistory`, `readOrMigratePromptHistory`, `LastControlMessage` | `sessions.rs` | `last_message_only_returns_assistant_roles`, `prompt_history_deduplicates_and_migrates_legacy_entries` |
| Goal / model / thinking / sandbox | `readSessionGoal`, `writeSessionGoal`, `writeSessionModel`, `writeSessionThinkingLevel`, `readSessionSandboxProfile`, `writeSessionSandboxProfile`, `clearSessionSandboxProfile` | `sessions.rs` | `session_metadata_identity_is_enforced_for_sandbox_profiles` |
| Multi-agent persistence | `bootstrapMultiAgentAgent`, `readMultiAgentAgent(s)`, `readActiveMultiAgentAgents`, `readMultiAgentState`, `deleteReleasedTerminalMultiAgentAgents`, `MultiAgentAgentKey`, `upsertMultiAgentMailboxMessage`, `getMultiAgentMailboxMessageStatus`, `listLiveMultiAgentMailboxMessageIds`, `markMultiAgentMailboxMessageDelivered/Failed`, `writeMultiAgentCounters`, `allocateMultiAgentCounter`, `updateMultiAgentAgentActivity`, `updateMultiAgentAgentCurrentActivity`, `updateMultiAgentAgentDisplayName`, `updateMultiAgentAgentSlot`, `updateMultiAgentAgentTranscript`, `MultiAgent*` records | `agents.rs` | `read_multi_agent_state_orders_rows_by_rowid`, `multi_agent_counters_allocate_monotonic_sequences`, `bootstrap_refuses_to_mutate_owned_rows`, `repin_storage_control_bootstrap::*`, `repin_storage_control_agent_metadata::*`, `repin_storage_control_multi_agent_state::*`, `repin_storage_control_multi_agent_mailbox::*` |
| Lifecycle mutations | `createMultiAgentChildWithRuntimeOwnership`, `createMultiAgentAttachment`, `createFailedMultiAgentChild`, `acquireAttachedRuntimeOwnership`, `readMultiAgentRuntimeOwnership`, `commitMultiAgentLifecycleMutation`, `commitMultiAgentSteeringMutation`, `commitMultiAgentSteeringDelivery`, `commitMultiAgentDetachMark`, `commitMultiAgentTerminalMutation`, `recoverDeadMultiAgentRuntime`, `reconcileDeadDetachedAgentRuntimes`, `MultiAgentRuntimeOwnership*`, `MultiAgentRuntimeOwnerIdentity`, `SupervisorRuntimeOwnership` | `agents.rs` | `child_creation_requires_active_parent_and_running_revision_one`, `repin_storage_control_attachment_branches::*`, `repin_storage_control_agent_wire::control_attachment_preserves_input_json_without_store_copy_normalization`, `repin_storage_control_acquisition::attached_runtime_acquisition_rejects_terminal_agents_without_changing_them`, `lifecycle_coordinator::acquires_attached_runtime_ownership_and_advances_revision`, `detach_mark_is_idempotent_and_fenced_by_ownership`, `steering_mutations_require_registered_authority`, `lifecycle_and_terminal_mutations_write_the_outbox`, `agent_error_type_is_persisted_through_terminal_mutation` |
| Terminal outbox | `claimMultiAgentTerminalOutbox`, `deliverMultiAgentTerminalOutbox`, `failMultiAgentTerminalOutbox`, `cleanupMultiAgentTerminalOutbox`, `MultiAgentTerminalOutboxRecord`, `ClaimMultiAgentTerminalOutboxOptions` | `agents.rs` | `outbox_claim_recovers_stale_claims_and_poisons_after_max_attempts`, `terminal_outbox_replay_is_idempotent` |
| Detached artifacts / finalization | `listDetachedArtifactAgentsUpdatedAtOrBefore`, `finalizeDetachedJob`, `prepareControlDbForSelfRestart`, `FinalizeDetachedJob*`, `DetachedArtifactAgentRecord` | `agents.rs`, `lifecycle.rs` | `detached_artifact_listing_filters_by_label_and_lifecycle`, `finalize_detached_job_records_terminal_transport_and_artifacts` |

The session-manager consumer contract (20 symbols) is compile-locked by
`tests/control_db_public_api.rs::session_manager_contract_is_public`.

## Cross-implementation and differential proof

`tests/cross_implementation_control_db.rs` (temp DBs only):

- `typescript_writes_are_readable_by_rust`
- `rust_writes_are_readable_by_typescript_in_source_order` (v15 reference)
- `concurrent_typescript_and_rust_writers_keep_every_row`
- `schema_text_and_pragmas_match_the_typescript_module`

`tests/differential_control_db.rs` runs 74 operation steps against
`oracle/control-db-oracle.mts` on separate temp databases and compares `JSON.stringify` output
(key order included) after masking timestamps. Covers schema creation, session metadata, named
sessions, prompt history, incoming messages, mailbox routing/claims, architect/supervisor queues,
shared channel cursors, health, multi-agent bootstrap/state/lifecycle/outbox/counters, and
relocation.

## Discrepancies / gaps

- TypeScript's dual driver (`bun:sqlite` / `node:sqlite`) collapses to `rusqlite::Connection`; the
  observable schema, SQL, and PRAGMA contract is unchanged.
- `getRuntimeProcessInstanceId`: TS throws when `/proc/self/stat` cannot be read. Rust returns
  `Err(ControlDbError)` with the identity-read message instead of synthesizing a pid/zero-start-time
  identity; the value is memoized once, matching the `globalThis` cache. Proof:
  `process_instance_id_propagates_identity_read_failure`,
  `process_instance_id_serializes_identity_in_typescript_key_order`,
  `runtime_process_instance_id_uses_the_live_process_identity`.
- Typed-core exclusion: TS accepts arbitrary runtime payloads for `enqueueStoredRuntimeMailboxMessage`
  and mailbox JSON; Rust requires typed structs. Invalid JS payload shapes cannot be constructed.

## Mailbox payload key order

Every canonical mailbox payload mutation spreads the stored object and then appends keys in the
TypeScript literal order (`claimedAt`, `claimantProcessIdentity`, `status`, `updatedAt`; routing
appends `recipientSessionId`, `recipientAgentId`, `senderSessionId`, `senderAgentId`; delivery appends
`deliveredAt` then `error`). Rust inserts in the same order with `shift_remove`/`remove` after the
inserts, so `JSON.stringify` bytes match. Covered by the 74-step `differential_control_db` suite.

## Session-name v15 deviation (approved 2026-10-20)

Reference: `c248b0067c9fc3fa438f967f826c222875c54834` in
[source-lock.json](../source-lock.json); v15 is now included in the common re-pin (old approval to re-validate against 4f9e6f8a4).

| Contract / branch | Rust | Behavioral proof |
|---|---|---|
| Lifecycle target 14, database target 15; future-version error | `schema::{LIFECYCLE_PROTOCOL_SCHEMA_VERSION, CONTROL_DB_SCHEMA_VERSION}` | `legacy_database_migrates_to_schema_fifteen`, `unsupported_future_schema_is_rejected` |
| Legacy normalization/precedence, matching rows only, drop table, idempotence | `migrate_legacy_session_names`, `move_legacy_session_names_into_metadata` | `version_fourteen_session_names_migrate_into_metadata_and_drop_the_legacy_table` |
| Refuse live lifecycle owners before moving names; retry after owners stop | `assert_control_db_migration_quiescent` | `session_name_migration_requires_runtime_quiescence` |
| Absent/NULL versus stored empty name; missing-metadata writes throw | `read_session_name_state`, `write_session_name` | `session_names_live_only_in_session_metadata`, `write_session_name_requires_a_metadata_row` |
| Metadata snapshots preserve names and explicit clears; relocation moves name | `read_session_metadata_write_values`, `relocate_session_control_data` | `generic_metadata_snapshots_preserve_dedicated_session_names`, `named_sessions_and_relocation_move_all_control_rows` |

`cross_implementation_control_db` now uses the authorized v15 reference: exact schema/PRAGMA
comparison (no removed fields), TS-created already-v15 DB → Rust update → TS readback,
Rust-created DB → TS reads, and concurrent TS/Rust writers. All DBs are temporary.
`differential_control_db` retains all operation comparisons, replacing deleted TS named-session
APIs with `writeSessionName`/`readSessionNameState`. No v14 version expectation is masked.
The writer-lock migration-state race remains enforced in code; no deterministic race harness yet.

Quiescence errors preserve TS Set encounter order (runtime PIDs, then owner identities), not numeric sorting; `name_migration_errors_preserve_owner_pid_encounter_order` reproduces the prior Rust ordering failure with live parent/current process identities.

Existing v15 databases with live lifecycle owners accept name updates without rerunning lifecycle migration or mutating running-agent payloads: `existing_v15_names_update_without_reentering_lifecycle_migrations`. Schema comparison initializes separate TS/Rust databases and compares every schema/PRAGMA field.

## Mailbox behavior promoted into the re-pin

The zero-limit and empty-host behaviors formerly tracked as approved deltas (`8fbfcef2`, `93b7d9af`) are in source `258073c32`. `control-db-oracle.mts` now imports only the common locked source. `approved_mailbox_deltas` checks that source directly: zero leaves both messages pending, a positive limit claims only the requested count, an empty-host retry reuses the canonical row, and a different host conflicts. Frozen-source and native results match; these are no longer discrepancies.

## Re-pin `258073c32`: schema, migrations, and reminders removal

`session-control-db/` is an extraction of the prior module into focused TypeScript files; Rust keeps the existing grouped storage implementation. The current migration delta is ported in `schema.rs`:

- Fresh DDL includes `session_metadata_indexed_roots` and `session_metadata.name_revision`; initialization adds missing `name_revision`, `incoming_messages.target_session_id`, and `supervisor_requests.reply_to_json` to existing databases.
- All column additions and removals use one immediate transaction per table and recheck columns after taking the writer lock. `repin_control_schema::concurrent_processes_initialize_shared_control_databases_without_column_races` exercises six opener processes across 20 temporary databases.
- The pinned schema runs `DROP TABLE IF EXISTS reminders` on open. `repin_control_schema::native_and_frozen_control_db_open_drop_legacy_reminders_table` verifies that both openers remove an existing legacy table and its rows; the schema version remains unchanged.
- `cross_implementation_control_db::schema_text_and_pragmas_match_the_typescript_module` compares persisted schema objects and PRAGMAs from separate TS- and Rust-created databases. `repin_control_migrations` covers legacy counters, payloads, names, and lifecycle quiescence against the common source.

The reminders extension, settings accessor, time helper, control-DB API, and feature-specific tests/oracles are removed. Generic settings unknown-field behavior remains. No schema fallback or legacy reminder reader remains.

## Re-pin `258073c32`: session-targeted incoming control

`incoming-control.ts` now stores an optional `target_session_id`. `claimLatestIncomingMessage` requires the running session ID, selects the newest pending row addressed to that session or to no session, and supersedes only other pending rows that the same session could claim. Rows addressed to another session remain pending. Rust passes the active session ID from `main.rs`; the generic `pi control send` producer writes an unaddressed message.

`repin_control_reciprocal::incoming_messages_route_by_session_across_implementations` proves Rust-produced addressed/unaddressed rows are claimed by the frozen TypeScript API with the exact statuses, then proves a TypeScript-produced addressed row is claimed by Rust. `session_control_db::incoming_messages_claim_supersedes_pending_rows` and both lossless incoming tests pass. The new test first failed to compile because the Rust API had no target argument; see `/tmp/pi-rust-repin2/storage/test-incoming-target-red.log`. GREEN: `/tmp/pi-rust-repin2/storage/test-incoming-target-green.log`.

## Re-pin `258073c32`: connection retention

The extracted `connection.ts` adds a 24-hour retention for completed/cancelled Supervisor requests and terminal-agent rows. Rust `retention.rs` now uses the same `completed_at` cutoff and terminal-row eligibility rules. It preserves recent/non-terminal agents, detached-output owners, agents with an undelivered terminal outbox row, and parents with active children. For eligible rows it deletes terminal outbox, runtime-owner, and agent records in one immediate transaction. Existing `with_control_db` initialization and timer paths run this cleanup.

- `repin_control_reciprocal::supervisor_retention_deletes_finished_requests_after_twenty_four_hours`: completed/cancelled old requests are deleted; pending and recent cancelled requests remain. Rust-created rows are cleaned by Rust and read by TS; TS-created rows are cleaned by TS and read by Rust. RED: `/tmp/pi-rust-repin2/storage/test-supervisor-retention-red.log`; GREEN: `/tmp/pi-rust-repin2/storage/test-supervisor-retention-green.log`.
- `repin_control_terminal_retention::terminal_agent_retention_matches_the_frozen_control_db_opener`: expired terminal lifecycle rows and parents with only terminal children are removed; recent/running agents, artifact owners, undelivered-outbox owners, and parents of active children remain. Both openers perform the same cleanup, and auxiliary row deletion is checked. RED: `/tmp/pi-rust-repin2/storage/test-terminal-agent-retention-red.log`; GREEN: `/tmp/pi-rust-repin2/storage/test-terminal-agent-retention-green.log`.
- `repin_control_retention_clock::exact_creation_boundary_and_invalid_birth_match_frozen_sqlite_cleanup` remains GREEN after adding terminal-row cleanup: `/tmp/pi-rust-repin2/storage/test-retention-clock-after-query.log`.

## Re-pin `258073c32`: detached-job finalization, recovery, and terminal outbox

The new `detached-job-finalization.ts`, `detached-job-recovery.ts`, and `terminal-outbox.ts` files extract operations from the parent control-DB barrel. Rust keeps the grouped operations in `lifecycle.rs` and `agents.rs`.

- `295494324` changes detached finalization: after a successful terminal-state/outbox commit, read the owner listener and send its SIGUSR2 wake when a terminal transport exists. Rust does this after the immediate transaction. Suppressed jobs and idempotent replay results do not send a second wake. RED: `/tmp/pi-rust-repin2/storage6/control-finalization-red.log`; GREEN: `repin_storage_control_finalization::detached_finalization_wakes_the_owner_listener` (`/tmp/pi-rust-repin2/storage6/control-finalization-green.log`) starts a separate listener process, finalizes a detached job, and observes the real signal without a provider or user state.
- Finalization bytes/results remain reciprocal: `repin_storage_control_finalization::detached_finalization_uses_distinct_new_and_existing_reference_orders_and_replays_cross_runtime` covers completed/failed/aborted outcomes, persisted agent data, and both TS/native replay directions. `repin_control_lifecycle::detached_finalization_replays_after_peer_outbox_deletion` proves idempotent replay after acknowledgement removes the outbox row.
- `368159664` and `bbb9da65e` are extraction-only for recovery and terminal outbox operations. `agents.rs` maps recovery/reconciliation and all four outbox exports. Existing source-backed recovery tests cover superseded owners, terminal replay, lifecycle/suppression state; `repin_storage_terminal_matrix::reciprocal_terminal_publication_ack_and_real_artifact_cleanup` and `::reciprocal_mismatch_retry_poison_and_acknowledgement_conflict`, plus `repin_control_terminal_retention`, cover reciprocal outbox rows, retry/poison, retention, and persisted state.

VERIFIED: the separate `repin_storage_terminal_matrix::cleanup_finally_runs_after_later_failure_and_preserves_original_clock_throw` fails on this host because the native cleanup leaves the expired artifact directory after a later clock error (`/tmp/pi-rust-repin2/storage6/terminal-outbox-cleanup-repro.log`). INFERRED: this exercises `terminal-outbox-delivery.ts` cleanup, not the extracted terminal-outbox DB operations; this lane did not change that delivery algorithm.

The parent barrel and these three child rows are audited at the pinned source. Remaining storage-wide acceptance stays separate.

## Re-pin 293fea626 (RPC/misc lane)
7b9d004cf: `list_multi_agent_agent_ids` reads DISTINCT agent_id without lifecycle, payload or session filtering. `detached_artifact_listing_reads_source_and_rust_databases` compares ID sets from both readers on both written databases.
