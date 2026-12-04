# `components/scoped-models-selector.ts`

Authority: whole 359-line module at pin `258073c32`; compare the earlier common pin in [source-lock](../source-lock.json). Rust: `crates/pi-coding-agent-ui/src/modes/interactive/components/scoped_models_selector.rs`. [Contract](../../specs/scoped-models-selector.md).

| Export / helper / branch | Native mapping | Behavioral proof |
|---|---|---|
| ModelsConfig / ModelsCallbacks, constructor | owned available models and configured IDs; retained typed Input/list/footer children | null/subset/empty/duplicate/missing-ID configurations; complete source/native frames |
| Model lookup and row construction | Last registry entry wins for duplicate model IDs. The enabled prefix preserves configured order and duplicates; the suffix visits all catalog IDs in order, excluding IDs present in the enabled prefix. The all-enabled sentinel is distinct from an explicit empty list. | duplicate key with first/last names; source shows last name for both rows; constructor, scoped-subset and callback payload cases |
| Enablement and toggle | configured missing IDs filtered at construction | null/subset/empty/duplicate/missing-ID configurations |
| enableAll / clearAll | Targeted bulk enable preserves existing ordered duplicates and appends each new target once in encounter order; collapse to null uses array length alone. Targeted bulk clear removes every occurrence of each target; clear with no target produces an explicit empty list. | all/none/subset/provider/search mutations, duplicate catalog versus configured length fixture, and prior scoped-subset differential |
| move / reorder | Swap the first configured occurrence of the selected full ID. No-op for absent or disabled IDs, the all-enabled sentinel, or out-of-bounds moves. After a valid swap, refresh and find the moved full ID in the displayed items; notify only on valid moves, with an owned callback snapshot. | ordinary moves, boundary no-ops and current filtered-reorder source/native process success |
| buildItems / getFooterText | only existing model rows; configured count reflects IDs retained after constructor filtering; dirty warning and save hints | exact full frames, stale-ID pruning, mutation callbacks and persist failures |
| refresh / getSearchInput | shared typed Input is sole query authority; getter returns same live handle | external setter then Ctrl+C, external setter then toggle; raw search and missing IDs |
| updateList | eight-row window, wraparound, provider/status labels and selected name | 12 available models, 15 downs at width24; full source/native output and existing default-theme cases |
| focused | stored flag propagated to actual Input | cursor-marker frames and Input focused state, both directions |
| handleInput | shared navigation/reorder/toggle/all/provider/save/cancel registry; configured `app.clear` only clears a nonempty query; remaining input forwarded | custom clear/cancel bindings, default actions, raw U+D800 input, empty list |
| callback copies and failures | independent EnabledIds passed synchronously; no component-side awaiting/catching | callbacks mutate received lists; subsequent frames/events unchanged; change/persist/cancel throws preserve source state and diagnostic |
| inherited Container / invalidate | real outer Container with live children and typed handles, Deref/capability delegation | child frames, raw appended child, visible invalidation count, removal/clear and detached navigation |

## DISCREPANCIES — retained frozen behavior

**Length-only enable-all collapse:** source :32–39 returns null when the resulting configured list length equals the available-model count, without checking membership. Available duplicate IDs can therefore clear the explicit filter early. Preserved under parent authorization 2026-10-22; current mutation sequences retain it.

**Historical common-pin filtered reorder failure, fixed at 258073c32:** the earlier source underflowed the visible selected index after a filtered reorder and threw. The current source re-finds the moved model after refresh; Rust now does the same. The old process-failure proof below is historical, not current-pin behavior.

## Owned values and consumer audit

Frozen interactive-mode.ts:6154–6186 refreshes before construction; change callbacks copy enabled IDs and update session scope, persist writes settings, cancel closes the selector. It does not mutate selector model records or the supplied configuration afterward. No frozen built-in calls `getSearchInput`; nevertheless its public live-mutation behavior is preserved and proved. Callback argument copies are explicitly required by source, not optional alias projections. Native callback closures own their async scheduling; the component invokes them without awaiting, as source does. The re-pinned per-model level mapping is recorded in [scoped-model-patterns traceability](interactive-scoped-model-patterns.md). No generic backend or Q15-owned file is changed in this checkpoint.

## Re-pin 258073c32

The pinned changes filter configured IDs against the available-model map once during construction, then preserve only the remaining IDs for counts, mutations and persistence. Filtered reorder refreshes the list, finds the moved model by its full ID, selects that row and renders again. `app.clear` clears only a nonempty query; cancellation is controlled only by `tui.select.cancel`.

Current proof: `differential_components::scoped_models_selector_matches_typescript` 1/1; `differential_scoped_models_selector` 4/4, including 16 state sequences and successful source/native filtered-reorder process boundary. New native tests verify stale IDs are removed before callback/persistence and configured clear/cancel behavior. UI/agent Clippy, `cargo check`, and fmt pass. Source inventory passes with 846 rows, done 535 / gap 23 / partial 10 / todo 278.

## Re-pin e731bb033: exact provider/id ranking

**VERIFIED (source diff `862b4e990`):** `refresh` now uses shared `searchModels`, which promotes an exact trimmed, case-insensitive `provider/id` match before fuzzy ties. This resolves proxy IDs such as `openrouter/openai/gpt-5` in favor of the exact `openai/gpt-5` model.

- **VERIFIED:** `exact-provider-id-ranks-first` types `openai/gpt-5` with the `openrouter/openai/gpt-5` model first; the pre-fix native selector diverged from the pinned source on this case (`/tmp/pi-rust-repin3/modes/scoped-models-red-exact-provider.log`).
- **VERIFIED:** the current-source differential target passes 4/4 with the exact-match case (`/tmp/pi-rust-repin3/modes/scoped-models-green.log`).

## Old-only refresh removal

Frozen config has no refresh status and the component has no updateModels. Earlier Q18 removal deleted native post-mount refresh requests, timeout/status/disposal code; no alternate path is restored. The prior full-mode session/persist regression remains evidence for that bounded removal, not whole-mode parity. Q15 owns current pre-mount model-registry integration.

## Proof ledger

Artifacts `/tmp/pi-rust-repin-lossless-interactive/`:

- `test-scoped-models-selector-red-3.log`: five isolated real differences (duplicate last-write, live query, cancel registry, inherited children, filtered TypeError). RED1/2 were masked by source-oracle setup using a different TUI singleton; not accepted parity evidence. Source harness now imports pinned TUI by its absolute source path.
- `test-scoped-models-selector-green-4.log`: 2/2; 16 state sequences with full UTF-16 frames, shared query/focus/children, callbacks and caught errors; actual uncaught source/native process boundary. GREEN1 was only an isize-format compile error; GREEN2/3 were narrower development proofs superseded by expanded test coverage, not production changes.
- `test-scoped-models-selector-existing-green-1.log`: 1/1, four unchanged default-theme source cases.
- `test-scoped-models-selector-raw-green-1.log`: 1/1, raw missing-ID/search regression.

Four focused tests cover this whole component checkpoint. Parent owns final readability/clippy/independent gates; no whole interactive-mode/Q13 completion is implied.
