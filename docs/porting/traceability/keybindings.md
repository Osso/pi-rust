# keybindings.ts frozen traceability

Reference: immutable `4f9e6f8a4`, `packages/tui/src/keybindings.ts` (249 lines).
Rust: `crates/pi-tui/src/keybindings.rs`. [Q1 proof](../q1-tui-core-proof.md).

| Frozen export/function/branch | Rust mapping | Proof |
|---|---|---|
| Keybindings, Keybinding, KeybindingDefinition(s), KeybindingsConfig | named ids, public definitions, ordered configuration pairs | 13 unit tests + source differential |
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

## Re-pin 258073c32 delta (done)

The exact source changes are: import `canonicalKeyId` and canonicalize only normalized user-claim keys; widen `getDefinition`'s return annotation to include `undefined`; and guard the singleton branch of `getResolvedBindings` with `keys[0] !== undefined`.

Rust canonicalizes only conflict claims. `get_keys` keeps configured spellings unchanged. `get_definition` returns `Option`, which represents the source's missing-definition `undefined`; existing known/unknown cases cover it. For valid typed key lists, the resolved-binding guard does not change results. The oracle normalizes the source's single-string-or-array return into arrays, matching Rust's `Vec<KeyId>` representation. The new conflict test covers modifier order, aliases, case folding, and preserved configured values; `differential_keybindings` passes 2/2. See [key-id traceability](key-id.md).

GAP (typed-input exclusion): a malformed JavaScript key array with one `undefined` value (including a hole) makes the pinned guard return an array instead of a scalar `undefined`. Rust `KeybindingsConfig` uses `Vec<JsString>` and cannot represent that input. This is excluded by the repository's typed-runtime-input rule.

Proof: 13 keybinding unit tests, the source resolved/conflict differential, and the global-manager identity differential. Status at that pin: done.

## Re-pin 6490d9fac: shared deletion defaults

`keybindings.ts:93–100` adds `shift+backspace` after `backspace` and `shift+delete` between `delete` and `ctrl+d`. Native `tui_keybindings` matches these ordered defaults. `Input` and `Editor` use the same configurable actions; a user override replaces the complete default list.

Proof: `differential_keybindings` 2/2 compares the complete resolved registry and global manager behavior directly against the unmodified `6490d9fac` pin. `shifted_delete` 2/2 proves default and replaced bindings through real Input and Editor edits; see [editor RED/GREEN](editor.md#re-pin-6490d9fac-shared-character-deletion).
