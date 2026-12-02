# Common-pin re-pin proof inventory: `6490d9fac`

VERIFIED (Git and bytes, 2026-12-02): `6490d9fac684a08a29977f24d03dd485c84b9825` follows `d1332333800179a089a50ce60734c3b0fbf1fe56` via docs-only `c519a4947`. Its tree is `8faaf2eed0b54666ffe5db94e0c682d3e2660f99`. All 2,360 tracked blobs and modes match (2,358 raw, two with declared CRLF conversion: `pi-test.bat` and `pi-test.ps1`). The prepared checkout `/home/osso/.worktrees/pi-rust-source-6490d9fac` is clean. The retired type patch fails `git apply --check` for both providers; no patch is used. The tracked model catalog is unchanged.

## Historical evidence

The [d13323338 integrated module closure](repin-d13323338-proof.md#integrated-changed-module-closure) is recorded in Rust `1c79f3f1d` before this re-pin. It closes the server-command restore-ownership row using integrated `58f3eb9f4` and the real restart proof. This is historical evidence, not a new server regression run or workspace gate. Existing delta locks and historical selectors are unchanged.

## Dependency verification

VERIFIED (2026-12-02): dependency manifests and locks are byte-identical to `d13323338`. The prepared root and `packages/{agent-core,ai,coding-agent}/node_modules` are real local directories. All 24 lock-declared workspace links resolve to their exact workspace paths under the new checkout (including `pi-tui`); `tsgo`, `tsx` and `vitest` also resolve within it. All 400 installed non-link package versions match their pinned lock entries, including the nested example Anthropic SDK; all 78 absent entries are optional. No dependency installation or source modification was needed for this checkpoint.

## Changed path classification

VERIFIED (Git diff): five modified paths and one added test, all under `packages/`; no renames or deletions. Exactly two production source rows reset to `todo`.

| Source/path | Verified change | Classification |
|---|---|---|
| `packages/tui/src/components/editor.ts` | Character deletion branches no longer independently match `shift+backspace` or `shift+delete`; only the shared configurable binding decides. | `todo`; [editor trace](traceability/editor.md#re-pin-6490d9fac-shared-character-deletion) |
| `packages/tui/src/keybindings.ts` | Default backward keys are `backspace`, `shift+backspace`; forward keys are `delete`, `shift+delete`, `ctrl+d`. | `todo`; [keybindings trace](traceability/keybindings.md#re-pin-6490d9fac-shared-deletion-defaults) |
| `packages/tui/test/shifted-delete.test.ts` | Adds nine cases: seven single-line default deletion cases (including Kitty, modifyOtherKeys, CSI and legacy shifted encodings) and two multiline editor custom override cases. The override inhibits the old shifted aliases. | Added test, excluded from source rows; native proof pending. |
| `packages/coding-agent/docs/keybindings.md`, `packages/tui/CHANGELOG.md` | Document shared character deletion bindings for the editor and single-line input. | Documentation, excluded from source rows. |
| `packages/coding-agent/docs/skills.md` (`c519a4947`) | Clarifies that Pi ignores the experimental `allowed-tools` field and that it does not grant approval. No code, test or dependency change. | Docs-only commit; no source row reset. |

`Input` itself is unchanged; the new default binding behavior must still be tested there when proving the coupled TUI delta. No implementation or behavioral closure is claimed here.

VERIFIED (inventory at regeneration): 903 rows, 210,629 lines; 872 done, 29 gap, 0 partial, 2 todo. See [inventory](inventory.md) and [coverage](coverage.md).

## Infrastructure verification

VERIFIED (2026-12-02; protected commands via `scripts/test-sandbox.py` unless indicated):

| Scope | Result |
|---|---|
| `source-inventory.py --write` (unguarded), protected inventory validation | Pass; only the two classified source rows reset to todo; 901 other rows and removed appendix retain their previous contents. |
| `typecheck-reference.mjs check`, `session-name-reference.mjs` | Both resolve the prepared new source checkout. |
| All five `oracle/*.test.mjs` files | 26/26 pass, including strict public-index compilation, negative diagnostics, source import resolution and RPC oracle lifecycle. |
| `test_source_inventory.py`, `test_test_sandbox.py` | 3/3 and 16/16 pass. |
| `cargo fmt --check`, `git diff --check` (unguarded) | Pass. |

The prepared source remained clean after all preflights. These are focused infrastructure checks, not proof of the TUI changes or a full workspace gate.

## Integrated changed-module closure

VERIFIED (Git, 2026-12-02): Rust `1015177fc` is integrated in `a25f6a61e`. The keybindings registry adds the shifted deletion defaults in source order; the editor removes its independent shifted aliases, so a custom binding replaces the complete default list. Input uses the same registry without a code change. The [editor](traceability/editor.md#re-pin-6490d9fac-shared-character-deletion), [keybindings](traceability/keybindings.md#re-pin-6490d9fac-shared-deletion-defaults) and [input](traceability/input.md#re-pin-6490d9fac-shared-deletion-defaults) traces record the changed behavior and proof.

Integrated test evidence supplied at handoff (not rerun for this documentation checkpoint):

| Scope | Result |
|---|---|
| `shifted_delete` | RED 2/2, GREEN 2/2; both components honor default and overridden deletion, including shifted terminal encodings and grapheme boundaries. |
| `differential_keybindings` | 2/2 pass against the unmodified common pin. |
| `differential_input` | 1/1 pass against the unmodified common pin. |
| Editor/input regression targets | 309 passed. |

Coverage at closure: 903 rows, 210,629 lines; 874 done, 29 gap, 0 partial, 0 todo. No new broad gate is claimed.
