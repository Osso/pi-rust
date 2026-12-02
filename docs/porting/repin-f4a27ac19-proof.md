# Common-pin re-pin: `a2aa64529` → `f4a27ac19`

VERIFIED (2026-12-02): the prepared source checkout is clean at `f4a27ac19e1dee71c4a3ca4cf8596a32d1acea78`, tree `afb4fe63efcf83893cd9887ab4b856b485bbb9f9`. All 2,364 file modes and Git blob hashes match: 2,362 files match byte-for-byte; `pi-test.bat` and `pi-test.ps1` match after their declared CRLF conversion. No catalog, lockfile or manifest changed. The retired provider patch still fails `git apply --check` at both paths; no patch was applied.

## Dependency verification

VERIFIED (resolved paths and installed manifests): the root and `packages/{agent-core,ai,coding-agent}/node_modules` directories belong to the new checkout. All 24 package links resolve to their locked targets inside it. All 400 installed non-link entries match their locked versions; all 78 absent entries are optional. The `tsx`, `tsgo`, and `vitest` executables resolve within the checkout.

## Classification

VERIFIED (complete Git diff, `d556e93b4` and `f4a27ac19`): three paths changed under `packages/coding-agent/`.

| Path | Status | Change |
|---|---|---|
| `src/cli/args.ts` | **Done** (`865adc5bc`) | `--extension`, `-e`, `--skill`, `--prompt-template`, and `--theme` report `<flag> requires a path` when last. With a value, the parser initializes the list if needed and appends the next argument, even when it starts with `-`. VERIFIED (implementation receipt): [focused parser and process regressions; 15/15 real CLI comparisons of stdout, stderr, and exit status](traceability/args.md#f4a27ac19-re-pin-resource-paths). |
| `test/missing-resource-path.test.ts` | Test only | For each spelling, checks that `-local` and `./second` remain in order after a trailing flag, with one error and no unknown flag. |
| `CHANGELOG.md` | Documentation only | Records the CLI diagnostic. |

VERIFIED (`scripts/source-inventory.py`): 903 unique rows, 210,637 lines; 874 done, 29 gap, 0 partial, 0 todo. The [skill metadata closure](repin-a2aa64529-proof.md#classification) carries forward from Rust commit `030d22ae3`.

## Infrastructure checks

VERIFIED (2026-12-02): the protected `typecheck-reference.mjs check` and `session-name-reference.mjs` invocations both selected `/home/osso/.worktrees/pi-rust-source-f4a27ac19`. All 45 preflight tests passed: 26 Node tests across five `oracle/*.test.mjs` files, 3 Python inventory tests, and 16 Python sandbox tests. These checks do not establish Rust parser parity. No full workspace gate was run.
