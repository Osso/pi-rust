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

## Infrastructure proof boundary

- VERIFIED: the retired `532f7d12` type-only patch still fails `git apply --check` at both provider modules. The common source remains unmodified.
- Type preflight, startup selection, and existing historical fixture replay: pending focused run; no product gate is claimed.
- Existing [delta locks](delta-lock.json) and explicit historical selectors are unchanged. The active positive fixtures use `7c6278248`; historical comparisons continue to select their specified commits, including `0da55c1d3` for the old startup/reopen behavior. No new historical checkout is needed for these unchanged fixture modules.
