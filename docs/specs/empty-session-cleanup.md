# Empty session cleanup

Port frozen `core/empty-session-cleanup.ts`. [Traceability](../porting/traceability/empty-session-cleanup.md).

## Requirements

- [ ] Explicit removal returns for absent/empty control DB or session file, same resolved target,
  resident IDs/directories or any message entry (native test missing; the oracle test was deleted
  in 5885d8c56).
- [ ] Otherwise remove control metadata first; unlink a still-existing transcript second. Preserve
  native failure records and prior side effects (native test missing; the oracle test was deleted
  in 5885d8c56).
- [ ] Sweep only DB-selected empty main candidates whose file is absent, which are not residents and
  whose health has no truthy live Pi PID (native test missing; the oracle test was deleted in
  5885d8c56).
- [ ] Select the complete abandoned set before removing any rows; return the number selected
  (native test missing; the oracle test was deleted in 5885d8c56).
- [ ] Runtime teardown calls removal after beforeInvalidate and before dispose; cleanup failure
  prevents disposal (native test missing; the oracle test was deleted in 5885d8c56).
- [ ] CLI startup calls sweep before session selection/name validation unless noSupervisor is set
  (native test missing).

## Tests

No surviving native test proves runtime teardown removes the persisted empty file and metadata
before disposal. The oracle test was deleted in 5885d8c56, along with the removal and sweep matrix
in `empty_session_cleanup.rs`. The CLI sweep ordering also lacks a native test.

## Exclusions

Not general session deletion, archive policy or sweeping all files. Process liveness is the shared runtime-process authority. Runtime oddities follow [project rules](../../AGENTS.md).
