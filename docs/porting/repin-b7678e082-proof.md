# Common-pin re-pin: `40fe130be` → `b7678e082`

VERIFIED (Git and checkout bytes, 2026-12-02): `b7678e082366a65c28560592c469ce71c43abce6` has parent `40fe130bedddb5e5b43db7e43492199f5573acef` and tree `b526f72966e348eb154cffd642d0a3cc5b371a4d`. All 2,361 tracked blobs and modes match: 2,359 raw and two after declared CRLF conversion (`pi-test.bat`, `pi-test.ps1`). The tracked model catalog did not change. The retired provider patch still fails `git apply --check` for both files; no patch was used.

## Dependency verification

VERIFIED (Git diff, lock entries and resolved paths): no manifests or locks changed. The prepared root and `packages/{agent-core,ai,coding-agent}/node_modules` are real directories in the pinned checkout. All 24 workspace links resolve to the lock targets. All 400 installed non-link package versions match; all 78 absent entries are optional. `tsx`, `tsgo` and `vitest` resolve inside the checkout. No install was needed.

## Changed paths

VERIFIED (complete Git diff): the following three files changed. Only the classifier is an inventory row.

| Path under `packages/ai/` | Change | Proof status |
|---|---|---|
| `src/utils/retry.ts` | Recognizes the word-bounded phrase `upstream SSE stream failed` as transient. | `done`; integrated `30d86b4e3`. The [retry trace](traceability/retry.md#b7678e082-re-pin-upstream-sse-failure) records native case and word-boundary checks, a frozen differential (524 assistant-message cases), and a session test: one retry made two provider calls, not three. |
| `test/retry.test.ts` | Adds `upstream_error: upstream SSE stream failed` to the transient cases. | Test; excluded from inventory. |
| `CHANGELOG.md` | Describes the classifier change. | Documentation; excluded from inventory. |

## Historical evidence

The [tree-selector closure](repin-40fe130be-proof.md#integrated-changed-module-closure) was recorded at Rust `9f29ace7d`, the regeneration base. It remains historical proof, not a new test run. No delta lock or historical fixture selector changed.

## Infrastructure checks

VERIFIED (2026-12-02): both protected selectors (`typecheck-reference.mjs check` and `session-name-reference.mjs`) returned `/home/osso/.worktrees/pi-rust-source-b7678e082`. All five protected `oracle/*.test.mjs` suites passed (26 tests). Protected Python suites passed: `test_source_inventory.py` (3 tests) and `test_test_sandbox.py` (16 tests).

VERIFIED (inventory at regeneration): 903 rows, 210,628 lines; 873 done, 29 gap, 0 partial, 1 todo. Closing the retry row gives 874 done, 29 gap, 0 partial, 0 todo. The closure uses the recorded classifier proof, not a new test run or a workspace gate.
