# Common-pin re-pin: `b7678e082` → `a2aa64529`

VERIFIED (Git tree and checkout, 2026-12-02): the prepared checkout is clean at `a2aa64529a6ce3f9ba9102ae88c7ed0d65161801`, tree `d31ab83e5ba83d1e0e770dc6e34c7c4c7383ee1c`. All 2,363 tracked blobs and modes match: 2,361 byte-for-byte and two after declared CRLF conversion (`pi-test.bat`, `pi-test.ps1`). No catalog, manifest or lockfile changed. `git apply --check` rejected the retired provider patch at both files; no patch was applied.

## Dependency verification

VERIFIED (installed manifests and resolved paths): the root and `packages/{agent-core,ai,coding-agent}/node_modules` are real directories inside the prepared checkout. All 24 package links resolve to their lockfile targets there. All 400 installed non-link entries match their locked versions; all 78 absent entries are optional. `tsx`, `tsgo` and `vitest` resolve inside the checkout.

## Classification

VERIFIED (complete Git diff, three commits): five paths under `packages/coding-agent/` changed. Only one is a product row.

| Path | Change | Inventory status |
|---|---|---|
| `src/core/skills.ts` | `e5bbab1cd` copies the UTF-16 code units of each retained skill name and description. | **Done**; [retained metadata proof](traceability/skills.md#retained-metadata-e5bbab1cd-at-a2aa64529) integrated from `280a27e34`. |
| `test/fixtures/skill-metadata-memory.ts` | New memory fixture. | Test only. |
| `test/skill-metadata-memory.test.ts` | New regression for retained metadata. | Test only. |
| `test/session-manager/active-slice-load.test.ts` | `6f6475986` runs the bounded fixture with native Node; `a2aa64529` reports launch errors and signals. | Test only; no session-manager product row reopened. |
| `CHANGELOG.md` | Records the skill loader change. | Documentation only. |

## Infrastructure checks

VERIFIED (protected runner, 2026-12-02): `typecheck-reference.mjs check` and `session-name-reference.mjs` both selected `/home/osso/.worktrees/pi-rust-source-a2aa64529`. All 45 infrastructure tests passed: 26 Node tests across five `oracle/*.test.mjs` files, 3 Python inventory tests, and 16 Python sandbox tests. These checks do not prove product parity.

VERIFIED (`scripts/source-inventory.py`): 903 unique rows, 210,633 lines; 874 done, 29 gap, 0 partial, 0 todo after the skill metadata closure. The [previous classifier closure](repin-b7678e082-proof.md#changed-paths) is preserved from Rust base `c25605c18`. No full workspace gate was run for this branch.
