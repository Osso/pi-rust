# Common-pin re-pin proof inventory: `40fe130be`

VERIFIED (Git and bytes, 2026-12-02): `40fe130bedddb5e5b43db7e43492199f5573acef` follows `6490d9fac684a08a29977f24d03dd485c84b9825`. Its tree is `329118a937ae16b7a9708844816723e8ee175620`. All 2,361 tracked blobs and modes match (2,359 raw, two with declared CRLF conversion: `pi-test.bat` and `pi-test.ps1`). The prepared checkout `/home/osso/.worktrees/pi-rust-source-40fe130be` is clean. The retired type patch fails `git apply --check` for both providers; no patch is used. The tracked model catalog is unchanged.

## Historical evidence

The [6490d9fac integrated module closure](repin-6490d9fac-proof.md#integrated-changed-module-closure) is recorded in Rust `b46c34f2b` before this re-pin. It closes the two TUI source rows using integrated `1015177fc` and the supplied native and frozen test evidence. No new TUI regression run or workspace gate is claimed. Existing delta locks and historical selectors are unchanged.

## Dependency verification

VERIFIED (2026-12-02): dependency manifests and locks are byte-identical to `6490d9fac`. The prepared root and `packages/{agent-core,ai,coding-agent}/node_modules` are real local directories. All 24 lock-declared workspace links resolve to their exact workspace paths under the new checkout (including `pi-tui`); `tsgo`, `tsx` and `vitest` also resolve within it. All 400 installed non-link package versions match their pinned lock entries; all 78 absent entries are optional. No dependency installation or source modification was needed for this checkpoint.

## Changed path classification

VERIFIED (Git diff): two modified paths and one added test, all under `packages/`; no renames or deletions. Exactly one production source row resets to `todo`.

| Source/path | Verified change | Classification |
|---|---|---|
| `packages/coding-agent/src/modes/interactive/components/tree-selector.ts` | Backward search deletion uses the last grapheme's start index via `Intl.Segmenter`, rather than slicing one UTF-16 unit. Fold reset and filtering remain conditional on deletion. | `done`; [tree-selector trace](traceability/interactive-tree-selector.md#40fe130be-query-grapheme-deletion-2026-12-02) |
| `packages/coding-agent/test/tree-query-backspace.test.ts` | Six cases check retention of the preceding query after deleting a combining accent or ZWJ emoji, using Backspace and two shifted encodings. | Added test, excluded from source rows; native behavioral counterpart covers all six cases. |
| `packages/coding-agent/CHANGELOG.md` | Documents whole visible-character deletion in `/tree` search. | Documentation, excluded from source rows. |

VERIFIED (inventory at regeneration): 903 rows, 210,627 lines; 873 done, 29 gap, 0 partial, 1 todo. See [inventory](inventory.md) and [coverage](coverage.md).

## Infrastructure verification

VERIFIED (2026-12-02; protected commands via `scripts/test-sandbox.py` unless indicated):

| Scope | Result |
|---|---|
| `source-inventory.py --write` (unguarded), protected inventory validation | Pass; only the tree-selector row resets to todo; 902 other rows and the removed appendix retain their previous contents. |
| `typecheck-reference.mjs check`, `session-name-reference.mjs` | Both resolve the prepared new source checkout. |
| All five `oracle/*.test.mjs` files | 26/26 pass, including strict public-index compilation, negative diagnostics, source import resolution and RPC oracle lifecycle. |
| `test_source_inventory.py`, `test_test_sandbox.py` | 3/3 and 16/16 pass. |
| `cargo fmt --check`, `git diff --check` (unguarded) | Pass. |

The prepared source remained clean after all preflights. These are focused infrastructure checks, not proof of the tree-selector change or a full workspace gate.

## Integrated changed-module closure

VERIFIED (Git and test inspection, 2026-12-02): merge `4033cc4b3` integrates implementation `906245d27` and proof receipt `eef80d934`. The last grapheme's UTF-16 start controls query truncation; the filter and folded-node updates remain conditional on a segment existing. The native regression checks the six frozen feature cases plus the rendered query, filter and fold transitions, empty-query no-op and label-input routing in two tests.

| Scope | Recorded implementation receipt |
|---|---|
| `interactive_components_c::tree_selector_*` | 14/14 pass; RED reproduced the retained combining-accent base letter before the fix. |
| `differential_tree_selector` | 7/7 active frozen differential tests pass; standalone private environment probe ignored. |
| UI library Clippy (`-D warnings`) | Pass. |

The test and Clippy results are from the supplied implementation receipt, not new executions at this docs-only checkpoint. The sole changed source row is now `done`. Final source counts: 903 rows, 210,627 lines; 874 done, 29 gap, 0 partial, 0 todo. No full workspace gate or new broad parity claim.

## Full workspace run: INVALID

The reported run for `40fe130be` finished with 7,139 passed, 1,406 failed, and 173 skipped. The canonical pin changed to `b7678e082` during execution, so the run is not acceptance evidence for either pin. At least one failure explicitly reported that the `40fe130be` checkout was missing inside the sandbox. The causes of the other failures have not been established.
