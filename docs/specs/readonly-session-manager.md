# Readonly session manager

`ReadonlySessionManager` provides a live session view with isolated reads, including for [footer overrides](footer-data-provider.md). [Mapping](../porting/traceability/readonly-session-manager.md).

## What it must do

- [x] Reads observe current underlying session state, not a constructor-time copy.
- [x] Entries, headers, branches, context entries and tree nodes are owned snapshots; edits to returned data cannot mutate session storage.
- [x] `loaded_assistant_usage()` returns usage totals for all currently loaded assistant messages and the latest cache hit percentage, based on file order. It does not load older entries or clone the full list of loaded entries.
- [x] `contains_history_entry(id)` checks entry IDs even outside a compacted session's loaded context without expanding it. This distinguishes copied parent turns during [child recovery](agents-core-runtime.md#admission-and-recovery).
- [x] Allow explicit set/clear goal operations without exposing the backing mutex or structural session mutators.
- [x] `search_history()` returns an owned search snapshot and its context IDs from the same session state. It returns `None` if the session has no nonempty file path. See [history search](search-current-session-history.md).
- [x] Propagate original goal/storage Result errors without reclassification; the invalid-database wrapper test compares complete error values.

## How it works

- [Export and branch map](../porting/traceability/readonly-session-manager.md)

## Implementation inventory

- `crates/pi-coding-agent-storage/src/core/readonly_session_manager.rs`: private live session handle and owned read surface.
- Footer data/default/core/interactive consumers: construct and read this restricted view.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/readonly_session_manager.rs`
- [History search tests](search-current-session-history.md#tests-asserting-this-spec) cover the persisted-session requirement and snapshot results through the tool.

## Known gaps (current cycle)

No unresolved implementation gap within the approved concrete-manager input boundary. The128-descendant, exact-error and current consumer proofs pass; see the [checkpoint proof](../porting/footer-data-provider-proof.md).

## Out of scope

- Custom structural manager inputs: native accepts a concrete SessionManager. Parent approved this typed-context exclusion2026-10-24; no built-in consumer passes a custom manager. See the gap row in traceability.
- JS returned-object identity/mutation-through-reference is unnecessary here: frozen already requires isolated snapshots.
