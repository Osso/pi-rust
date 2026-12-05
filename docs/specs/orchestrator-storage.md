# Orchestrator storage

Port of frozen `packages/orchestrator/src/storage.ts`. Native boundary decisions and proof scope: [Q3 proof](../porting/orchestrator-proof.md).

## What it must do
- [x] loadMachine/saveMachine/deleteMachine: absent, present, delete idempotence, corrupt JSON.
- [x] loadInstances/saveInstances/getInstance/upsertInstance/removeInstance: empty/default, insert/update order, replace/remove and unknown fields.
- [x] Current-pin load validation rejects machine/instance records with missing or wrong-typed required fields, null/non-string optional fields, and unknown instance statuses; it preserves unknown fields and adds file context to JSON parse errors.

- [x] Report read/open/mkdir/rm/write failures, including EACCES and ENOSPC.

## How it works
- [Module traceability](../porting/traceability/orchestrator-storage.md)

## Implementation inventory
- `crates/pi-orchestrator/src/storage.rs`: native module.

## Tests asserting this spec
- `crates/pi-orchestrator/tests/foundation.rs`
- `crates/pi-orchestrator/tests/foundation.rs::storage_reports_filesystem_operation_failures`: Linux directory read/open/rm, `/dev/full` write ENOSPC, and permission-denied read/open/mkdir/rm.

## Known gaps (current cycle)

No current-cycle gap remains for the tested behavior.

## Out of scope
Live services, user state and real Radius network calls; native packaging follows the approved library boundary.
