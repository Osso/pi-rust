# Scoped model selection

Authority: complete 359-line `modes/interactive/components/scoped-models-selector.ts` at pin `258073c32` ([lock](../porting/source-lock.json)); see [traceability](../porting/traceability/interactive-scoped-models-selector.md).

- Keep configured IDs as either all-enabled (`null`) or an explicit ordered UTF-16 list. At construction, remove IDs that have no available model; preserve order and duplicate IDs that do exist. Duplicate model keys retain the last model record while the available-ID array retains duplicates.
- Preserve the literal toggle, enable-all, clear-all, move and sorted-ID operations. Enable-all collapses to `null` by resulting length alone; duplicate configured IDs can still cause this frozen discrepancy.
- Search reads the actual shared Input, including changes made through its getter. Use shared model-search ranking so an exact trimmed, case-insensitive `provider/id` query wins fuzzy ties. Retain fuzzy candidates, model order, eight-row scrolling, wraparound navigation, selected model name, enabled marks and dirty/save hints.
- Resolve every app/select action through shared keybindings. The configured `app.clear` action clears a nonempty live query; `tui.select.cancel` cancels. An empty query does not make the clear action cancel by itself. Forward all remaining input to the shared Input and refresh. Focus propagates to that same Input.
- Change/persist callbacks receive independent copies of configured IDs. Invoke synchronously at the frozen point without awaiting a callback result; asynchronous work belongs to the callback. Preserve synchronous failures, including persist failure before dirty-state reset. Frozen built-in callbacks change session/settings or close the selector; they do not mutate its model records.
- [x] Treat selector IDs as temporary bare `provider/id` values. Before session updates and `enabledModels` persistence, restore each ID's thinking-level suffix from the starting scope. Preserve `null` and empty-list values.
- Inherit Container's live children, render, add/remove/clear and invalidation behavior. Keep typed handles to the same Input/list/footer children; no parallel cached search authority or silent downcast failures.
- A filtered reorder keeps the moved model selected after refreshing the reordered model list. It must not underflow the visible index or fail while updating the model-name row.
- The frozen component has no `updateModels` or refresh-status API. Catalog refresh/loading belongs before construction, not an alternate selector implementation.

[Selector traceability](../porting/traceability/interactive-scoped-models-selector.md) and [pattern-mapper traceability](../porting/traceability/interactive-scoped-model-patterns.md).
