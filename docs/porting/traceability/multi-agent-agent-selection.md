# `coding-agent/src/core/multi-agent-agent-selection.ts`

**Rust:** `crates/pi-coding-agent-storage/src/core/multi_agent_store.rs`  
**Pinned source:** `e731bb033`  
**Status:** done

The source module was extracted from `multi-agent-store.ts` by `16f3340cf`. That commit changes no tests or runtime rules. Rust keeps the selector and projection methods on `MultiAgentStore`; private search helpers are inline.

| Source operation | Rust mapping | Evidence |
|---|---|---|
| `selectAgentView(WithStatus)`, `selectActiveAgentTarget(WithStatus)`, `selectAgentSlot(WithStatus)`, `selectActiveAgentSlotTarget(WithStatus)` | Matching `select_*` methods | `differential_multi_agent_store::store_operation_scripts_match_the_pinned_typescript_module`; error variants serialize to the same result objects. |
| `getSelectedAgentId`, `clearSelectedAgentView`, `getAgent`, `listAgents`, `listDescendants` | Matching store methods | Operation differential plus `multi_agent_store` selection, descendant-order and copied-snapshot tests. |
| `getProjectionSnapshot`, `listActiveAgents`, `getActiveAgentCount`, `listSlotProjections`, `listRowProjections` | `get_projection_snapshot`, `list_active_agents`, `get_active_agent_count`, `list_slot_projections`, `list_row_projections` | `projections_are_snapshots_and_include_inactive_slot_occupants`; operation differential. |
| `findAgentForSlotSelection`, `findActiveAgentByPinnedSlot`, `listActiveAgentNodes` | Inline Rust search in `select_agent_slot*` | `slot_fallback_uses_active_agent_order`, `pinned_slots_preserve_metadata_and_conflict_with_occupants`, and operation differential. |
| `pinAgentSlot`, `clearAgentSlot`, `findSlotOccupant` | `pin_agent_slot`, `clear_agent_slot`, inline occupant scan | `pinned_slots_preserve_metadata_and_conflict_with_occupants`; stale-revision cases in the store suite. |

Parity details verified against the pinned module:

- A regular view can select an inactive agent. An active-target selection returns `inactive` with a copied snapshot and does not change selection.
- Slot lookup prefers the first active agent pinned to that index. Otherwise it uses one-based active-agent order. Slot conflict detection includes inactive occupants and retains first store insertion order.
- Descendants are depth-first in store insertion order. Slot projections sort by numeric index, then JavaScript `localeCompare` on IDs; row projections retain store order.
- Returned snapshots are copies, not mutable store nodes. Copy validation and unknown-field behavior are covered in [snapshot traceability](multi-agent-snapshots.md).

The Rust operation differential executes the frozen TypeScript module and Rust against the same operation script; it passes 1/1. The storage suite passes 31/31 on the prior implementation.

## Re-pin e731bb033

VERIFIED (2026-11-26): source commit `a75f3824d` imports `MAIN_THREAD_AGENT_ID` and treats absent `parentId` as `main` during descendant traversal. Rust `visit_children` applies the same effective parent only for the comparison. The pinned `multi-agent-store.test.ts` passes 45/45; its new test confirms the attached agent has no stored `parentId` and then appears under `listDescendants("main")` (`/tmp/pi-rust-repin3/core-modes/multi-agent-store-source-final.log`). Native `parentless_attached_agents_are_descendants_of_main` passes 1/1; pre-fix RED returned an empty list instead of `agent_1` (`/tmp/pi-rust-repin3/core-session/multi-agent-selection-red2.log`, `/tmp/pi-rust-repin3/core-modes/parentless-main-green.log`). The pinned store-operation differential passes 1/1 (`/tmp/pi-rust-repin3/core-modes/multi-agent-selection-differential.log`), and touched-crate Clippy passes for `pi-coding-agent-storage` and `pi-coding-agent` (`/tmp/pi-rust-repin3/core-modes/clippy-multi-agent-selection-final.log`).
