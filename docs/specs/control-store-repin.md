# Frozen shared control DB and store

Shared state follows `session-control-db.ts` and `multi-agent-store.ts` at [the common frozen pin](../porting/source-lock.json), except the approved zero-delivery-limit and empty-host-retry [deltas](../porting/delta-lock.json). Proof mapping: [control DB traceability](../porting/traceability/session-control-db.md).

## Current module status — 2026-10-25

The current native test inventory is listed below. For historical evidence, see [control DB traceability](../porting/traceability/session-control-db.md).

## Integration status — 2026-10-21

Canonical checkpoint merge `35d6429097833d094ca448068dae07ce30c482af` integrates `c7248cac`, not completed control/store parity. Subsequent canonical merge `128df8af` integrates the bounded model-tool work through `58301d0a`. Checked items below describe bounded checkpoint fixtures, not whole-module or runtime acceptance. Frozen source remains `4f9e6f8a4`; full repin is ongoing. Coverage and pending waiver revalidation are unchanged.

| Boundary | Checkpoint status / remaining limitation |
|---|---|
| Control/store follow-ups | This integration combines control checkpoint `2284dc6d` and newer bounded branch proofs through `056d2861` with canonical `2f620213`; earlier integration used canonical `4cb53c3143c0da5850242aa47629a001cfe69737`. Follow-up integration is not whole-module acceptance. Bounded proof: `/tmp/pi-rust-repin-control-store/{REPORT.md,ledger.md}` and linked traceability. |
| Canonical raw JSON | The former source→public regression `489d4381` passes unchanged at `65e23c966`: actual source enqueue/read and native public projection/claim preserve U+D800. Earlier status/recovery/routing/steering/migration proofs remain bounded; no whole lossless-authority or store-serialization acceptance is claimed. [Current proof](../porting/traceability/session-control-db.md#canonical-json-counterexample--bounded-regression-now-green). |
| Receipt scanner/equality | Lossless receipt scanning and raw JS equality `06620ae7` are included in integrated control checkpoint `2284dc6d`. Scanner proof does not resolve public payload egress or all canonical writers. |
| Runtime delivery | Prompt/steer delivery now persists recipient receipts and fsyncs before snapshot-fenced deletion; cloned-message tracking prevents duplicate MessageEnd append. Bounded runtime proof: [acceptance trace](../porting/traceability/runtime-mailbox-acceptance.md). Current [acceptance](../porting/traceability/runtime-mailbox-acceptance.md) and [delivery](../porting/traceability/runtime-mailbox-delivery.md) module audits include tool-result delivery, real source/native marker/user/toolResult persistence and normal prompt/steering/interceptor/finally paths. Whole control/store acceptance remains separate; no injected crash/fsync-fault acceptance is claimed. |
| Model publication | Bounded model-tool work through `58301d0a` is integrated by `128df8af`; [bounded model-tool proof](../porting/traceability/agent-model-tool.md) remain distinct from control/store acceptance. Shared-validator repairs through `f86144ba` are integrated by `8d9bb557`. Independent verifier41 (`/tmp/pi-rust-repin-validation-model-verify`) reports model9/9, viewed5/5, validation26 and50-case PASS; historical admission RED is not current. Six library lint diagnostics were fixed at `2284dc6d`; the remaining model-fixture borrow was fixed by `b458d13f`, where the exact model/viewed-target clippy command passed. [Bounded proof](/tmp/pi-rust-repin-control-checkpoint-verify/REPORT.md) excludes later session integration; no whole-control gate is implied. Owned DB model/activity fixtures do not establish whole agent-session or end-to-end model parity. |

Control DB directory creation follows Node dirname/mkdir semantics and the shared node_fs error authority. Preserve native error message, constructor, code, errno, syscall and path through database/session wrappers; selection callers receive the original error rather than an OS Display projection.

## What it must do

- [x] Preserve canonical persisted JSON UTF16 strings/keys through control/store reads and mutations, with distinct frozen public normalization and raw persistence order; [module proof](../porting/traceability/session-control-db.md).

- [x] Preserve authoritative NULL versus explicit cleared names during metadata updates.
- [x] Select archive candidates without archiving; expose atomic relocation plus archive/unarchive operations.
- [x] Preserve channel origins, count origin-tagged same-session messages as pending, and advance cursors monotonically across peers.
- [x] Preserve supervisor response JSON key order and unknown fields through public reads and completion writes; validate response kind without normalizing the stored object. Typed consumers may project fields without changing the persisted value.
- [x] Claim supervisor requests by approval, goal-review, advisory, then question priority; preserve ID order within each priority and allow only one active claim.
- [x] Retry missing-birth enqueues idempotently without accepting changed message identity.
- [x] Claim before delivery; reject stale payload deletion; CAS-delete after explicit delivery and never consume foreign-host rows locally.
- [x] Hide expired mailbox rows by creation age; delete dead claims with complete transcript acceptance rather than replaying.
- [x] Listener refresh and claim release must snapshot only receipt values from loaded entries, including inactive branches. For each claim checked, compare references in loaded entry order and stop at the first match or validation error.
- [x] Expire in-memory mailbox at exactly24h, evict peer-deleted rows, and consume/remove while returning the original message snapshot.
- [x] Enforce store terminal-notification suppression; preserve activity `detail` and publish model/current activity under exact DB ownership.
- [x] After detached finalization commits a terminal notification, wake the registered owner listener instead of waiting for its idle poll.
- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

- [x] Read and update metadata from legacy installations without obsolete transcript search columns
- [x] List active main-session metadata in newest-first order via the partial `session_metadata_main_idx`, excluding archived and sub-agent rows at the DB boundary
- [x] (2026-12-10) `session_metadata.tool_session` (`INTEGER NOT NULL DEFAULT 0`, added to older databases on open; existing rows read 0) marks a `pi server` tool worker. Only `pi server` registration sets it; metadata upserts keep it. User-facing listings skip marked rows: the resume/main listing, active main IDs, the active and archived listings, the `resume_session` ID/name lookup, the age-based archive selection and the architect live-session snapshot. Exact-ID lookups (`list_active_session_metadata_by_id`, `read_session_identity`) and the unfiltered `list_session_metadata` still return them, so attach, attestation and inspection work. The empty-session sweep keeps them as candidates, so an abandoned empty tool-session row is removed. The file-scan listing without a control DB cannot see the marker. Tests: `session_control_db::tool_session_rows_are_hidden_from_listings_but_found_by_id`, `session_control_db::an_old_control_db_gains_the_tool_session_column`.
- [x] List active metadata by an exact session ID via `session_metadata_id_idx`, including sub-agents and all matching paths but excluding archived rows, name matches, and ID prefixes. Order by descending `modified_at`, `updated_at`, and `session_path`
- [x] Scope the optional main-session listener query to main listeners sharing the exact target's PID; if the exact target has no main listener, return no rows. Without a target, retain the full listener list
- [x] Read a selected directory metadata row using only its health and competing main listeners. Retire invalid or superseded competing listeners, sync the selected live binding or retire its unbound health, and leave unrelated listeners and health untouched. Apply the existing heartbeat and generation rules
- [x] `writeSessionModel` updates the model pair and `updated_at` only when either column differs (SQLite `IS NOT`, including NULL). An identical pair performs no model-specific row update; ordinary metadata snapshot writes remain unchanged. [Delta proof](../porting/deltas/session-summary-model.json)
- [x] Resolve direct/transitive subagent paths through plain and `.zst` aliases; remove metadata in bulk
- [x] Assign missing mailbox birth on INSERT; enforce unique imported channel origins and restriction request IDs
- [x] Expire old channel messages during DB initialization
- [x] Exclude expired shared-channel rows from list and pending checks before the cleanup timer removes them
- [x] Reject malformed persisted supervisor payload/response objects with source context; require a string response kind and treat empty response/route JSON as absent
- [x] Preserve cancelled supervisor status; cancel only matching sender's pending/claimed requests, clear claim token and reject late completion
- [x] Preserve original mailbox birth through updates, delete terminal outbox acknowledgement rows, and accept identical terminal replay after peer acknowledgement removed the row
- [x] Filter delivered legacy outbox rows, migrate missing parent/obsolete search columns, merge legacy counters, strip artifact fields and enforce live-owner migration quiescence
- [x] Match SQLite cleanup at controlled exactly24h/24h−1ms and expire missing/null/non-text/invalid births
- [x] Preserve legacy live process identities without incarnation; supersession requires both nonces
- [x] Preserve escaped lone-surrogate receipt values/keys and malformed ref elements losslessly; compare raw refs with JS property/strict-equality semantics
- [x] Enforce the expected-payload CAS and preserve bytes when the operation fails
- [x] Honor limit zero without claims/deliveries; retry empty recipientHost with the same enqueue ID and no extra rows. Retain different-host rejection
- [x] Preserve original connection/transaction callback throws and rollback state through the existing shared SQLite error source
- [x] Match legacy prompt-history `slice(0, limit)` return semantics independently of SQLite LIMIT, including negative/zero limits and whitespace-only legacy entries
- [x] Sort archive candidates by date and UTF-16 path comparison, exclude cutoff-equal/archived/subagent rows and keep selection read-only
- [x] Reject expired detached cancellation commands inside the lifecycle transaction, rolling back agent state and command insertion together
- [x] Clear lastActivity on an absent value; preserve currentActivity-before-model insertion order in combined metadata returns and canonical writes
- [x] Preserve eligibility predicate rejection/call order and leave every mailbox message unclaimed if candidate collection fails
- [x] Preserve runtime-registration process-probe rejection before listener/health replacement
- [x] Generate a UUIDv4 incarnation and cache the runtime process-instance JSON
- [x] Permit nested retained-database callbacks on the same connection, including rollback of nested public writes in an outer immediate transaction
- [x] Skip retention writes when no mailbox/channel rows are due, so ordinary WAL readers succeed while another connection holds the writer lock
- [x] Normalize public mailbox file references to path/label fields and order without rewriting their original canonical payloads
- [x] Leave empty listener paths unasserted, matching absent-path trust while preserving the supplied stored path
- [x] Support schema migration and reinitialization of legacy persisted records
- [x] Atomic relocation rollback on failure and migration of legacy records
- [x] Reject nested legacy artifact insert/update during initialization without changing the original row

- [x] Reject terminal attached-runtime acquisition without mutation and require both incarnation nonces before replacing an alive owner
- [x] Recover superseded live-PID incarnations and replay cleared-owner lost_runtime terminal state without duplicate outbox publication

- [x] Sweep expired retained-connection messages on the source minute timer; default null birth once and project unknown runtime status to failed
- [x] Consume direct steering or atomically claim runtime steering with its lifecycle advance; roll back both writes on message CAS failure
- [x] Honor suppression in detached finalization/dead recovery and preserve finalization replay after outbox deletion; persist same-lifecycle cancellation suppression without duplicate commands
- [x] Preserve readable and writable legacy mailbox, agent/outbox, channel, supervisor and base control state across initialization and subsequent updates
- [x] Preserve mailbox JSON order for public copyMessage outputs and each canonical constructor (direct message, outbound session message, lifecycle notification); preserve byte order at both boundaries
- [x] Catch and log original lifecycle, transition and update listener failures locally, continue later listeners and finish publication
- [x] Preserve original clock/abort callback rejection values and callback sampling order; remove abort handles before invocation; skip empty persistence bindings; preserve locale slot order and first-insertion conflict selection
- [x] Reject relative nested snapshot/reference paths in copy order before publication; canonicalize copied file references and reject an empty parent
- [x] Preserve snapshot root and spread-copied child JSON key order and unknown nested fields with order-only metadata; emit fixed-copy nested objects in constructor order
- [x] Preserve raw control-DB agent object/reference-array key order separately from normalized store-copy constructor order, without duplicate JSON values
- [x] Treat empty attachment parents as main-thread roots; reject empty failed/runtime child parents before database access
- [x] Preserve distinct new-output/existing-reference JSON order in detached finalization and accept replay of persisted legacy records for completed/failed/aborted outcomes
- [x] Wake a verified local mailbox listener for an explicitly empty recipient host through both stored-message and existing-row enqueue APIs
- [x] Fence delivery against a real peer payload update; receipt refs come from loaded session entries and short-circuit on the first match (raw transcript scanning was replaced in 32b1fb3ef).

### Supervisor request retention

- [x] Delete non-question requests with status `completed` or `cancelled` when `completed_at` is at least 24 hours old. Do not expire pending or claimed non-question requests under this rule.
- [x] Delete Supervisor requests of kind `question` when `created_at` is at least three days old, regardless of status or completion time. The 24-hour rule does not apply to these requests. See [User questions](user-questions.md) for retention of the separate `user_questions` records.
- [x] Listing stored questions reads only the question rows, not the payloads of other Supervisor requests, because the server thread lists them after each question change. The old query scanned the table in ID order: about 5 MB per change on a busy host, and stalls of 0.2-0.7 s when the pages were not in memory (2026-12-24). Test: `retention::tests::listing_questions_does_not_read_other_supervisor_requests`.
- [x] After a question change, the server reads only the questions that were added or updated since its last read (`question_updates`), not the text of the other stored questions. Test: `server_question_utils::a_question_change_does_not_reread_the_other_stored_questions` (2026-12-24).
- [x] Listing main sessions reads the health rows of those sessions and the listeners of main sessions, not the rows of sub-agents: the server lists them every 500 ms. A running tool session, which is not listed, keeps its health history. Tests: `session_directory::listing_main_sessions_does_not_read_sub_agent_health_or_listeners`, `session_directory::listing_main_sessions_keeps_the_health_history_of_a_running_tool_session` (2026-12-24).
- [x] A commit on a retained connection never runs the WAL checkpoint (about 4 MB of disk writes), because the server thread commits there. The 60-second maintenance thread sweeps expired messages and runs a passive checkpoint on its own connection. Test: `connection::tests::a_small_write_leaves_the_wal_checkpoint_to_the_maintenance_thread`.
- [x] Keep the existing 60-second sweep interval on retained connections. After the initial sweep, an idle sweep must check whether any Supervisor requests are due without rereading stored request payloads or issuing a Supervisor request delete when no rows are due.
- [x] Open existing schema-version 15 files with support for this warm-read behavior. Repeated opens must be idempotent: keep schema version 15 and preserve request records except for normal retention deletes.

## How it works

- [Control DB traceability](../porting/traceability/session-control-db.md)
- [Store traceability](../porting/traceability/multi-agent-store.md)

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/session_control_db/` — shared schema and database operations.
- `crates/pi-coding-agent-storage/src/core/multi_agent_store.rs` — persistent/in-memory projection.
- `crates/pi-coding-agent-storage/src/core/session_manager.rs` — metadata snapshot producer.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/lifecycle_coordinator.rs`: cancellation rollback when mailbox insertion fails and recovery of dead children from prior incarnations.
- `crates/pi-coding-agent/tests/lossless_runtime_identity.rs`: lossless incarnation persistence.

- `crates/pi-coding-agent-storage/src/core/session_control_db/runtime_identity.rs`: process-instance key order and live process identity.
- `crates/pi-coding-agent-storage/src/core/session_control_db/agents.rs`: terminal replay distinguishes null and missing payload; cancellation preserves raw fields and reason.

- `crates/pi-coding-agent/tests/session_control_db.rs`: schema migration, metadata, mailbox, channel, supervisor requests, agent lifecycle and ownership.
- `crates/pi-coding-agent/tests/repin_control_schema.rs`: concurrent schema initialization.
- `crates/pi-coding-agent/tests/repin_control_sessions.rs`: revision-checked name writes.
- `crates/pi-coding-agent/tests/repin_control_question_requests.rs`: question response fields.
- `session_control_db::retention::tests::idle_retention_does_not_reread_supervisor_payloads`: repeated initialization of a populated v15 file and bounded logical reads on the next idle sweep.
- `session_control_db::retention::tests::supervisor_request_retention_uses_completion_or_question_creation`: retention by completion time for non-question requests and by creation time for question requests.
- `crates/pi-coding-agent/tests/lossless_runtime_mailbox.rs`: raw payload/order, enqueue retries, supervisor response, terminal notifications.
- `crates/pi-coding-agent/tests/repin_multi_agent_store.rs`: mailbox expiry and removal, activity detail, notification suppression. In `suite_core_4`, `repin_multi_agent_store::gap_control_store_listener_failures_are_logged_and_publication_continues` checks all three listener errors, later callbacks, the completed agent and one mailbox entry.
- `crates/pi-coding-agent/tests/repin_storage_mailbox_acceptance.rs`: retains accepted in-memory mailbox claims.
- `crates/pi-coding-agent/tests/repin_storage_control_finalization.rs`: wakes the registered owner listener.

- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_legacy_metadata_remains_readable_and_writable`: opens legacy columns and updates name, parent, and message count.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_active_metadata_orders_and_filters_rows`: checks exact ordering and archived/subagent exclusions; checks exact ID, prefix/name collision, modified/updated/path ordering.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_main_listener_scope_uses_exact_pid`: checks same-PID main listeners, child-only and missing targets, and full listing.
- `crates/pi-coding-agent/tests/session_directory.rs::exact_directory_entry_reconciles_target_and_competing_pid_only`, `crates/pi-coding-agent/tests/session_directory.rs::exact_directory_entry_retires_dead_main_but_ignores_child_only_listener`: checks targeted reconciliation, stale heartbeat, dead main and untouched unrelated health/listeners.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_identical_model_does_not_update_timestamp`: checks SQLite update side effects, NULL and unchanged timestamps.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_descendants_follow_both_archive_aliases`: checks recursive aliases and bulk removal without affecting unrelated rows.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_schema_enforces_origin_and_claim_uniqueness_and_defaults_birth`: checks missing/null birth, duplicate imported origin and request IDs.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_channel_expiry_filters_before_cleanup_and_removes_on_reopen`: checks expired rows removed on reopen; checks list and pending state before cleanup without deleting stale rows.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_persisted_supervisor_json_rejects_bad_fields_with_context`: checks malformed objects, response kind and empty route/response.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_cancel_supervisor_is_sender_and_claim_fenced`: checks claimed/pending cancellation, sender scope, response and late completion.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_birth_survives_mailbox_updates_and_unknown_status_projects_failed`, `crates/pi-coding-agent/tests/session_control_db.rs::terminal_outbox_replay_is_idempotent`: checks persisted birth, acknowledgement deletion and identical replay.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_legacy_delivery_rows_migrate_to_pending_or_absent`, `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_legacy_counter_merge_preserves_maximum_and_nested_fields`, `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_legacy_metadata_remains_readable_and_writable`: checks active-owner migration fence, legacy row filtering, counter maxima, nested artifacts and metadata.
- `crates/pi-coding-agent-storage/src/core/session_control_db/retention.rs::gap_control_store_mailbox_cleanup_uses_exact_birth_boundary`: checks exact 24-hour SQLite boundary and invalid births.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_legacy_identity_requires_both_incarnation_nonces`: checks live legacy, current and superseded identities.
- `crates/pi-coding-agent-storage/src/core/runtime_mailbox_transcript.rs::gap_control_store_raw_receipt_equality_preserves_utf16_and_js_properties`: checks raw UTF16 keys/values, missing versus null, primitive and object equality.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_delivery_cas_preserves_peer_payload_bytes`: checks actual peer SQLite update, stale CAS rejection and unchanged bytes.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_zero_delivery_limit_leaves_mailbox_pending`, `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_empty_recipient_host_is_idempotent_but_other_host_is_rejected`: checks zero-limit state and empty-host retry identity.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_callback_error_value_and_transaction_boundary_are_preserved`: checks raw callback rejection, autocommit and transaction rollback.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_legacy_prompt_history_limits_preserve_full_storage`: checks literal slice results and full persisted history.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_archive_candidates_use_utf16_order_without_mutation`: checks UTF16 ordering, exclusions and unchanged archive state.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_expired_detached_cancel_rolls_back_agent_and_command`: checks expired cancellation and successful fresh retry.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_activity_clear_and_model_update_keep_wire_order`: checks absence of lastActivity and exact canonical/returned key order.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_eligibility_rejection_keeps_all_candidates_unclaimed`: checks raw rejection, call order and pending rows.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_registration_probe_failure_preserves_listener_and_health`: checks raw rejection and unchanged listener/health.
- `crates/pi-coding-agent-storage/src/core/session_control_db/mod.rs::runtime_process_instance_id_uses_the_live_process_identity`: checks UUIDv4 fields, process identity and cached wire value.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_nested_retained_writes_rollback_with_outer_error`: checks nested reads/writes and rollback on retained connection.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_reader_does_not_acquire_writer_lock_for_empty_retention`: checks WAL reads during independent writer transaction.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_public_file_refs_do_not_rewrite_canonical_payload`: checks normalized public field order and unchanged canonical bytes.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_empty_listener_path_is_stored_without_assertion`: checks persisted absent/empty/real paths and public trust.
- `crates/pi-coding-agent/tests/session_control_db.rs::legacy_database_migrates_to_schema_fifteen`, `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_legacy_delivery_rows_migrate_to_pending_or_absent`, `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_legacy_counter_merge_preserves_maximum_and_nested_fields`: checks legacy schema migration and repeated reads after migration.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_archive_relocation_rolls_back_on_archive_write_failure`, `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_legacy_metadata_remains_readable_and_writable`: checks rollback after relocation and legacy metadata migration.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_nested_artifact_writes_fail_without_modifying_valid_rows`: checks nested insert/update rejection and preserved original row through reopening.

- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_attached_acquisition_rejects_terminal_and_legacy_live_owner`: checks terminal rejection, legacy owner hold, and superseded ownership transfer without unauthorized revision changes.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_superseded_owner_recovery_replays_without_new_outbox_row`: checks failed/aborted recovery, cleared ownership and replay with one outbox row.

- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_retained_connection_timer_sweeps_expired_messages`, `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_birth_survives_mailbox_updates_and_unknown_status_projects_failed`: real retained connection sweeps both tables after one minute without reopening; checks unchanged birth and unknown status projection.
- `crates/pi-coding-agent/tests/session_control_db.rs::steering_mutations_require_registered_authority`: direct delete, raced payload CAS rollback of both rows, runtime claim and lifecycle advance.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_detached_finalization_suppression_and_replay`, `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_dead_detached_recovery_honors_suppression`, `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_same_lifecycle_cancel_adds_suppression_without_command`: suppressed transport, replay after outbox deletion, recovery and revision-only cancellation suppression.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_legacy_base_channel_and_supervisor_state_remains_writable`, `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_legacy_delivery_rows_migrate_to_pending_or_absent`: old-schema records survive initialization, agent rename, incoming completion, history and last-message update, channel append, supervisor completion, mailbox delivery and outbox acknowledgement.
- `crates/pi-coding-agent/tests/repin_store_persistence.rs::gap_control_store_mailbox_return_and_constructor_wire_orders`: literal public and SQLite JSON bytes for direct, outbound and lifecycle messages.
- `crates/pi-coding-agent/tests/repin_multi_agent_store.rs::gap_control_store_listener_failures_are_logged_and_publication_continues`: child-process stderr contains original thrown strings; later listeners run and publication commits.
- `crates/pi-coding-agent/tests/repin_multi_agent_store.rs::gap_control_store_abort_and_clock_rejections_preserve_values_and_sample_order`, `crates/pi-coding-agent/tests/repin_multi_agent_store.rs::gap_control_store_slot_projection_uses_locale_order_and_first_insertion_conflict`, `crates/pi-coding-agent/tests/repin_store_persistence.rs::gap_control_store_empty_persistence_binding_and_restore_clock_sampling`: original callback rejection, sampled clock order, single removed abort callback, locale projection, first-insertion conflict, no empty binding and one restore clock sample.
- `crates/pi-coding-agent/tests/repin_multi_agent_store.rs::gap_control_store_snapshot_path_errors_precede_publication_and_clock`, `crates/pi-coding-agent/tests/repin_multi_agent_store.rs::gap_control_store_copy_message_normalizes_refs_and_rejects_relative_paths`: nested path error order, unchanged state and clock, canonical file-reference copy.
- `crates/pi-coding-agent/tests/repin_multi_agent_store.rs::gap_control_store_snapshot_and_raw_agent_wire_orders_are_distinct`: exact initial SQLite bytes and normalized store-copy JSON including unknown spread fields and constructor-order fields.
- `crates/pi-coding-agent/tests/session_control_db.rs::gap_control_store_empty_parent_distinguishes_attachment_and_child_creation`: empty parent attachment succeeds and preserves the empty string; failed and running child creation return parent-not-found without opening a database.
- `crates/pi-coding-agent/tests/repin_storage_control_finalization.rs::gap_control_store_detached_reference_orders_and_legacy_terminal_replay`: completed, failed and aborted result bytes, duplicate output reference normalization, replay from independently seeded legacy records.
- `crates/pi-coding-agent/tests/repin_storage_control_finalization.rs::gap_control_store_empty_host_notifies_for_both_enqueue_apis`: actual registered child process receives a wake for both enqueue APIs.
- `crates/pi-coding-agent/tests/repin_storage_mailbox_acceptance.rs::gap_control_store_loaded_receipt_refs_short_circuit_on_first_match`: loaded receipt match before null succeeds, null before match propagates the original property-access error. This covers the current loaded-entry path, not the obsolete file scanner.

## Known gaps (current cycle)

None.

## Out of scope

Normal marker/user/tool-result append/fsync/claim acceptance and prompt/steer/interceptor/finally modules now have source/native proof, not whole-group acceptance. Exceptional OS/fsync faults and runtime races follow the current parity exclusions; no injected crash-recovery acceptance is claimed. Relay storage/transport belongs to a separate group. Historical waivers remain pending user revalidation.
