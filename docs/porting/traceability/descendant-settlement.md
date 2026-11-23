# Descendant settlement — frozen 4f9e6f8a4

Source `extensions/agents-core/src/descendant-settlement.ts`; native `agents_core/descendant_settlement.rs`, called by dispatch runtime.

| Symbol / branch | Proof |
| --- | --- |
| `waitForActiveDescendants`: refresh before checking, empty completion, abort only when parent is not cancelling | `agents_core_runtime::cancelling_parent_waits_for_descendants_even_after_abort`; initial native RED returned early with an aborted cancelling parent |
| `waitForDescendantStateChange`: subscribe, 250ms poll, abort wake, unsubscribe | Same test wakes on a local terminal update; persistence test wakes without a local event; scoped subscription/timer futures drop on completion |
| `refreshPersistedDescendantSnapshots`: no persistence/no state, descendant-only projection, publish missing or newer revision | `descendant_settlement_reconciles_persisted_newer_revision_without_local_event`: separate SQLite writer, real 250ms reconciliation, missing grandchild import, stale persisted revision rejection, unrelated-root exclusion and both terminal revisions/lifecycles asserted; original native RED timed out |
| `listDescendantSnapshots`: parent index, stack traversal with sibling insertion order | Native parent index traverses persisted snapshots using the same stack ordering; persisted child/grandchild and unrelated-root fixtures prove stack traversal, publishing missing descendants and preserving newer local revisions |

Proof: `/tmp/agents-core-descendants-red.log`, `/tmp/agents-core-descendants-green2.log` (21 agents-core runtime tests passed). Exact error propagation uses Result; database failure is not converted into absence. `frozen_settlement_abort_and_detached_predicate_match` now invokes actual frozen waitForActiveDescendants with an already-aborted signal: cancelling parent remains pending until terminal child update; running parent resolves immediately; both unsubscribe. `/tmp/agents-core-terminal-cleanup-green.log`: all 23 runtime tests pass. VERIFIED: `empty_agent` uses a 1970 `updated_at`, but control DB initialization runs the pinned 24-hour terminal-agent cleanup before reads. The persistence regression now gives its stale and final terminal snapshots a recent `updatedAt`, so the test exercises descendant reconciliation instead of cleanup. `suite_core_1::agents_core_runtime::descendant_settlement_reconciles_persisted_newer_revision_without_local_event` passes 1/1.

Runtime fault/scheduling oddities are a gap under the project parity boundary.
