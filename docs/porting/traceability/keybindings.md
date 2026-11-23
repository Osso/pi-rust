# keybindings.ts frozen traceability

Reference: immutable `4f9e6f8a4`, `packages/tui/src/keybindings.ts` (249 lines).
Rust: `crates/pi-tui/src/keybindings.rs`. [Q1 proof](../q1-tui-core-proof.md).

| Frozen export/function/branch | Rust mapping | Proof |
|---|---|---|
| Keybindings, Keybinding, KeybindingDefinition(s), KeybindingsConfig | named ids, public definitions, ordered configuration pairs | 12 unit tests + source differential |
| TUI_KEYBINDINGS | ordered 32-action `tui_keybindings` table | complete resolved-key differential |
| normalizeKeys | first-occurrence deduplication | repeated keys, empty overrides and default cases |
| constructor/rebuild | definition filtering, ordered user claims, conflicts only for multiple user claimants, no default eviction | seven concrete source configurations |
| matches/getKeys | key matcher and copied key list | units + resolved source corpus |
| getDefinition | borrowed immutable definition | known/unknown definition unit cases |
| KeybindingConflict/getConflicts | deep-copied conflict records | source conflict ordering and dedup cases |
| setUserBindings/getUserBindings/getResolvedBindings | rebuild and copied configuration/key lists | unit + source resolved/conflict output |
| setKeybindings/getKeybindings, lazy initialization | process-global manager with Arc-owned immutable definitions and Arc/Mutex mutable state | direct frozen global identity differential |

Frozen defaults exclude later historyPrevious/historyNext/altScreen actions and ctrl+home/end/pageUp/pageDown aliases. The old defaults produced RED before removal.

`KeybindingsManager::clone` is a shared handle, not a snapshot. Mutations through one holder affect all holders and the originally installed manager. Replacing the registry leaves old holders attached to the old manager. Direct frozen comparison covers shared mutation, reset and replacement; RED `/tmp/q1-global-red.log`, GREEN `/tmp/q1-global-green.log`.

Typed representation: string-or-array key unions become Vec; configuration objects become ordered pairs; resolved values are key lists even for a single key. Rust callers extend definitions explicitly rather than TypeScript declaration merging. Invalid JS runtime input types are excluded by the typed API. No shared-global clone discrepancy remains.

## Native registry authority

Registry IDs, default/user keys, descriptions, resolved bindings and conflict claimants use `JsString`; get/match lookups accept native strings. `raw_keybindings` compares frozen source snapshots for high/low/pair/mixed IDs and keys, duplicate normalization, descriptions, conflicts, resolved/user bindings and matching. `keybindings` retains the legacy default/override/conflict/lifetime behavior corpus with native typed fixtures.

## Re-pin 258073c32 delta (partial)

The new `canonicalKeyId` helper is applied to normalized user keys only when rebuilding conflict claims. Rust calls `canonical_key_id` at the same point: conflict records use canonical IDs, while `get_keys` preserves each configured spelling. The native regression covers modifier order, `esc`/`escape`, case folding, and unchanged returned keys; `differential_keybindings` passes 2/2. See [key-id traceability](key-id.md).

The other `keybindings.ts` pin hunks (`getDefinition`'s optional return annotation and the singleton-array guard in `getResolvedBindings`) remain for the module-row audit. This row is partial.
