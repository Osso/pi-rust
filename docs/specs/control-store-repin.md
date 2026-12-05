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
- [x] Expire in-memory mailbox at exactly24h, evict peer-deleted rows, and consume/remove while returning the original message snapshot.
- [x] Enforce store terminal-notification suppression; preserve activity `detail` and publish model/current activity under exact DB ownership.
- [x] After detached finalization commits a terminal notification, wake the registered owner listener instead of waiting for its idle poll.
- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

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

- `crates/pi-coding-agent-storage/src/core/session_control_db/mod.rs`: process-instance key order and live process identity.
- `crates/pi-coding-agent-storage/src/core/session_control_db/agents.rs`: terminal replay distinguishes null and missing payload; cancellation preserves raw fields and reason.

- `crates/pi-coding-agent/tests/session_control_db.rs`: schema migration, metadata, mailbox, channel, supervisor requests, agent lifecycle and ownership.
- `crates/pi-coding-agent/tests/repin_control_schema.rs`: concurrent schema initialization.
- `crates/pi-coding-agent/tests/repin_control_sessions.rs`: revision-checked name writes.
- `crates/pi-coding-agent/tests/repin_control_question_requests.rs`: question response fields.
- `crates/pi-coding-agent/tests/lossless_runtime_mailbox.rs`: raw payload/order, enqueue retries, supervisor response, terminal notifications.
- `crates/pi-coding-agent/tests/repin_multi_agent_store.rs`: mailbox expiry and removal, activity detail, notification suppression.
- `crates/pi-coding-agent/tests/repin_storage_mailbox_acceptance.rs`: retains accepted in-memory mailbox claims.
- `crates/pi-coding-agent/tests/repin_storage_control_finalization.rs`: wakes the registered owner listener.

## Known gaps (current cycle)

- [ ] Read and update metadata from legacy installations without obsolete transcript search columns: no automated test since the TS oracle removal.
- [ ] List active main-session metadata in newest-first order via the partial `session_metadata_main_idx`, excluding archived and sub-agent rows at the DB boundary: no automated test since the TS oracle removal.
- [ ] List active metadata by an exact session ID via `session_metadata_id_idx`, including sub-agents and all matching paths but excluding archived rows, name matches, and ID prefixes. Order by descending `modified_at`, `updated_at`, and `session_path`: no automated test since the TS oracle removal.
- [ ] Scope the optional main-session listener query to main listeners sharing the exact target's PID; if the exact target has no main listener, return no rows. Without a target, retain the full listener list: no automated test since the TS oracle removal.
- [ ] Read a selected directory metadata row using only its health and competing main listeners. Retire invalid or superseded competing listeners, sync the selected live binding or retire its unbound health, and leave unrelated listeners and health untouched. Apply the existing heartbeat and generation rules: no automated test since the TS oracle removal.
- [ ] `writeSessionModel` updates the model pair and `updated_at` only when either column differs (SQLite `IS NOT`, including NULL). An identical pair performs no model-specific row update; ordinary metadata snapshot writes remain unchanged. [Delta proof](../porting/deltas/session-summary-model.json): no automated test since the TS oracle removal.
- [ ] Resolve direct/transitive subagent paths through plain and `.zst` aliases; remove metadata in bulk: no automated test since the TS oracle removal.
- [ ] Assign missing mailbox birth on INSERT; enforce unique imported channel origins and restriction request IDs: no automated test since the TS oracle removal.
- [ ] Expire old channel messages during DB initialization: no automated test since the TS oracle removal.
- [ ] Exclude expired shared-channel rows from list and pending checks before the cleanup timer removes them: no automated test since the TS oracle removal.
- [ ] Reject malformed persisted supervisor payload/response objects with source context; require a string response kind and treat empty response/route JSON as absent: no automated test since the TS oracle removal.
- [ ] Preserve cancelled supervisor status; cancel only matching sender's pending/claimed requests, clear claim token and reject late completion: no automated test since the TS oracle removal.
- [ ] Scan raw receipt refs across all complete transcript records; propagate malformed complete-record errors and ignore partial final records. Preserve lossless SyntaxError and original Node read error constructor, message and filesystem fields: no automated test since the TS oracle removal.
- [ ] Preserve original mailbox birth through updates, delete terminal outbox acknowledgement rows, and accept identical terminal replay after peer acknowledgement removed the row: no automated test since the TS oracle removal.
- [ ] Sweep expired retained-connection messages on the source minute timer; default null birth once and project unknown runtime status to failed: no automated test since the TS oracle removal.
- [ ] Consume direct steering or atomically claim runtime steering with its lifecycle advance; roll back both writes on message CAS failure: no automated test since the TS oracle removal.
- [ ] Honor suppression in detached finalization/dead recovery and preserve finalization replay after outbox deletion; persist same-lifecycle cancellation suppression without duplicate commands: no automated test since the TS oracle removal.
- [ ] Filter delivered legacy outbox rows, migrate missing parent/obsolete search columns, merge legacy counters, strip artifact fields and enforce live-owner migration quiescence: no automated test since the TS oracle removal.
- [ ] Match SQLite cleanup at controlled exactly24h/24h−1ms and expire missing/null/non-text/invalid births: no automated test since the TS oracle removal.
- [ ] Preserve legacy live process identities without incarnation; supersession requires both nonces: no automated test since the TS oracle removal.
- [ ] Preserve escaped lone-surrogate receipt values/keys and malformed ref elements losslessly; compare raw refs with JS property/strict-equality semantics: no automated test since the TS oracle removal.
- [ ] Preserve readable and writable legacy mailbox, agent/outbox, channel, supervisor and base control state across initialization and subsequent updates: no automated test since the TS oracle removal.
- [ ] Fence delivery against a real peer payload update; abort on malformed later complete receipts before deleting, and honor raw ref short-circuit errors: no automated test since the TS oracle removal.
- [ ] Enforce the expected-payload CAS and preserve bytes when the operation fails: no automated test since the TS oracle removal.
- [ ] Honor limit zero without claims/deliveries; retry empty recipientHost with the same enqueue ID and no extra rows. Retain different-host rejection: no automated test since the TS oracle removal.
- [ ] Preserve mailbox JSON order for public copyMessage outputs and each canonical constructor (direct message, outbound session message, lifecycle notification); preserve byte order at both boundaries: no automated test since the TS oracle removal.
- [ ] Catch and log original lifecycle, transition and update listener failures locally, continue later listeners and finish publication: no automated test since the TS oracle removal.
- [ ] Preserve original clock/abort callback rejection values and callback sampling order; remove abort handles before invocation; skip empty persistence bindings; preserve locale slot order and first-insertion conflict selection: no automated test since the TS oracle removal.
- [ ] Reject relative nested snapshot/reference paths in copy order before publication; canonicalize copied file references and reject an empty parent: no automated test since the TS oracle removal.
- [ ] Preserve snapshot root and spread-copied child JSON key order and unknown nested fields with order-only metadata; emit fixed-copy nested objects in constructor order: no automated test since the TS oracle removal.
- [ ] Preserve original connection/transaction callback throws and rollback state through the existing shared SQLite error source: no automated test since the TS oracle removal.
- [ ] Match legacy prompt-history `slice(0, limit)` return semantics independently of SQLite LIMIT, including negative/zero limits and whitespace-only legacy entries: no automated test since the TS oracle removal.
- [ ] Sort archive candidates by date and UTF-16 path comparison, exclude cutoff-equal/archived/subagent rows and keep selection read-only: no automated test since the TS oracle removal.
- [ ] Preserve raw control-DB agent object/reference-array key order separately from normalized store-copy constructor order, without duplicate JSON values: no automated test since the TS oracle removal.
- [ ] Reject expired detached cancellation commands inside the lifecycle transaction, rolling back agent state and command insertion together: no automated test since the TS oracle removal.
- [ ] Treat empty attachment parents as main-thread roots; reject empty failed/runtime child parents before database access: no automated test since the TS oracle removal.
- [ ] Reject terminal attached-runtime acquisition without mutation and require both incarnation nonces before replacing an alive owner: no automated test since the TS oracle removal.
- [ ] Clear lastActivity on an absent value; preserve currentActivity-before-model insertion order in combined metadata returns and canonical writes: no automated test since the TS oracle removal.
- [ ] Recover superseded live-PID incarnations and replay cleared-owner lost_runtime terminal state without duplicate outbox publication: no automated test since the TS oracle removal.
- [ ] Preserve distinct new-output/existing-reference JSON order in detached finalization and accept replay of persisted legacy records for completed/failed/aborted outcomes: no automated test since the TS oracle removal.
- [ ] Preserve eligibility predicate rejection/call order and leave every mailbox message unclaimed if candidate collection fails: no automated test since the TS oracle removal.
- [ ] Preserve runtime-registration process-probe rejection before listener/health replacement: no automated test since the TS oracle removal.
- [ ] Wake a verified local mailbox listener for an explicitly empty recipient host through both stored-message and existing-row enqueue APIs: no automated test since the TS oracle removal.
- [ ] Generate a UUIDv4 incarnation and cache the runtime process-instance JSON: no automated test since the TS oracle removal.
- [ ] Permit nested retained-database callbacks on the same connection, including rollback of nested public writes in an outer immediate transaction: no automated test since the TS oracle removal.
- [ ] Skip retention writes when no mailbox/channel rows are due, so ordinary WAL readers succeed while another connection holds the writer lock: no automated test since the TS oracle removal.
- [ ] Normalize public mailbox file references to path/label fields and order without rewriting their original canonical payloads: no automated test since the TS oracle removal.
- [ ] Leave empty listener paths unasserted, matching absent-path trust while preserving the supplied stored path: no automated test since the TS oracle removal.
- [ ] Complete the whole multi-agent-store module export/private-branch audit; preserve the separate shared control-DB acceptance boundary: no automated test since the TS oracle removal.
- [ ] Support schema migration and reinitialization of legacy persisted records: no automated test since the TS oracle removal.
- [ ] Finish control/store source exports/branches and compact bidirectional cross-state module acceptance; whole-runtime integration is separate: no automated test since the TS oracle removal.
- [ ] Atomic relocation rollback on failure and migration of legacy records: no automated test since the TS oracle removal.
- [ ] Reject nested legacy artifact insert/update during initialization without changing the original row: no automated test since the TS oracle removal.

## Out of scope

Normal marker/user/tool-result append/fsync/claim acceptance and prompt/steer/interceptor/finally modules now have source/native proof, not whole-group acceptance. Exceptional OS/fsync faults and runtime races follow the current parity exclusions; no injected crash-recovery acceptance is claimed. Relay storage/transport belongs to a separate group. Historical waivers remain pending user revalidation.
