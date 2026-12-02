# Common-pin re-pin proof inventory: `7c6278248`

VERIFIED (Git): `ca9ba92c48d03076d76e603d41c170fc814e9c91` is three commits before `7c6278248f5a997c54d8743adc965a7bd2f542af`. The new worktree has tree `c2510e63bdad2d8f723615bb233ba80ca05e8cdd`. All 2,358 tracked blobs and modes match Git (2,356 raw; `pi-test.bat` and `pi-test.ps1` with declared CRLF conversion); the checkout is clean. Its root and three package-local `node_modules` are real directories in the new checkout, not links to the previous common source. `tsgo`, `tsx` and `vitest` resolve within it.

VERIFIED (classification): the 11 changed paths comprise three source modifications, six changed test paths (one added), and two changelogs. There are no deleted or renamed paths. [Inventory](inventory.md) and [coverage](coverage.md) use Rust `c363d10fa` as their previous matrix; the [ca9ba92c4 integration proof](repin-ca9ba92c4-proof.md) is historical and is not a new gate result.

## Pending source deltas

All three rows stay `todo` until main receives the module-lane proof. The other 900 rows retain their previous status and evidence.

| Source (under `packages/`) | VERIFIED source change | Pending native proof |
|---|---|---|
| `ai/src/utils/overflow.ts` | Recognizes `decoded body exceeds <digits> bytes` as overflow; upstream test adds the OpenCode Go request-size case. | `crates/pi-ai/src/utils/overflow.rs`; [prior proof](traceability/overflow.md). |
| `tui/src/components/input.ts` | `setValue` places the cursor at the end of the new value (UTF-16 length), then clears undo/history action state. | `crates/pi-tui/src/components/input.rs`; [prior proof](traceability/input.md). |
| `tui/src/components/markdown.ts` | Reapplies the enclosing style prefix after a list marker, including inside quoted lists. | `crates/pi-tui/src/components/markdown/`; [prior proof](traceability/markdown.md). |

## Infrastructure proof receipts

VERIFIED at Rust `35b3c37a9` (protected runs unless stated otherwise):

| Scope | Result |
|---|---|
| `source-inventory.py --write` and validation; `cargo fmt --check` | 903 rows, 210,566 lines; 871 done, 29 gap, 3 todo; format passes. The retired `532f7d12` patch still fails `git apply --check` at both providers. |
| `typecheck-reference.mjs check`, `session-name-reference.mjs`, all five existing `oracle/*.test.mjs` files | Both preflights resolve the new checkout, 25 Node tests pass. Includes strict public-index compilation and the exact TS2322 negative case, type resolution, lock mutations and process lifecycle. |
| `test_source_inventory.py`, `test_test_sandbox.py` | 3/3 and 16/16 pass; the guard verifies all locked delta HEADs and hashes. |
| Startup source selection and `session-picker-selection.test.ts` | Default common, opt-in rejection, implicit module-only `b9f0a260e` and explicit `0da55c1d3`/`ebf931b92`/`fd5a8c9aa` selections pass. The unchanged picker test passes 4/4 at `b9f0a260e` and 4/4 at `7c6278248`. |
| Source-only replay through existing `startup-session-reuse`, `reopen-session-cwd`, `self-restart-state` and `tui-leaves` oracles | Startup path/ID returns the indexed cwd/name/DB at common and approved pins; old startup returns header cwd and null DB/name. Old import rejects the stale header, common and approved retain the indexed cwd/DB. Old restart reports the detached call as an error; common resolves it to the first job. Old Rio detection is negative; common and `d3e64b6bf` agree on six environments. |

Existing [delta locks](delta-lock.json) and selectors are unchanged. The source-only replays exercise the historical and common fixture dependencies, not the native half of the Rust differentials. No workspace or module-lane gate is claimed. The initial inline Rio driver assumed batch response order; a one-request/response replay matching the existing fixture protocol passed without source or oracle changes.
