# Source inventory reconciliation

Pinned source: [source-lock.json](source-lock.json). Matrix: [coverage.md](coverage.md).

## Scope and counting

Inventory covers all five directories under `packages/`, including bundled extensions, examples, tooling, native addons and vendored sources. Select tracked `.ts` (including `.d.ts`), `.js`, `.mjs`, `.cjs`, `.c`, `.sh`, `.sql`, `.css`, `.html`, plus `.json` anywhere under `src/`. Do not restrict discovery to top-level package `src/` directories. Public `testing/` conformance helpers are source, not test suites.

Exclude directories named `test`, `tests`, `__tests__`, filenames containing `.test.` or `.spec.`, and the standalone GitLab Duo example `test.ts` (test driver). Runnable demonstrations such as `overlay-test.ts` remain inventoried; test-runner configuration is tooling source. Generated/vendored tracked source is included; ignored generated data is not part of the pinned Git tree.

Line count = LF bytes plus one for a nonempty unterminated final line. Other tracked files are metadata/configuration/data/docs or binary assets, not text-source rows: `.md`, `.json` outside `src/`, `.jsonl`, `.service`, extensionless dotfiles, `.png`, `.node`, `.wasm`. Validator reports these categories and rejects unknown extensions. Binary assets remain outside source totals; parity is not established by this inventory.

## Re-pin reconciliation (verified: 2026-11-22)

User-approved target (2026-11-22): `258073c32c31095f6c887f64585f3820893aa130`, agent-server `~/Repos/pi` master = origin `df4a747ef` plus three local commits. Previous matrix: `0c2c8de3e` at pin `4f9e6f8a4` (686 rows / 186,679 lines, 660 done / 26 gap).

Active matrix: **846 unique files / 202,480 lines**. Current status after the main, package-manager, orchestrator storage/RPC-process, CLI, protocol, IPC client/server, print/RPC mode, and runtime-diagnostics re-pins, **VERIFIED** on 2026-11-25 against [coverage.md](coverage.md) with `python3 scripts/source-inventory.py`: `done` 776, `gap` 26, `partial` 15, `todo` 29. On regeneration, byte-identical rows keep status and proof. Modified or renamed rows reset to `todo` pending re-review and retain prior mappings in notes; new rows start as `todo`. Removed rows join the appendix (217 total), outside active totals.

[Recorded classification](repin-classification.json) is `git diff --name-status -M50% 4f9e6f8a4 258073c32 -- packages` (tests included; selection rules filter them). Earlier re-pin history (`532f7d12` → `4f9e6f8a4`) lives in Git history of this file.

## Repeatable validation

From the Rust checkout:

```text
python3 scripts/source-inventory.py
python3 scripts/source-inventory.py --write
python3 -m unittest discover -s scripts -p test_source_inventory.py
```

[Validator/generator](../../scripts/source-inventory.py) reads the lock, verifies HEAD and tracked package bytes, validates selection completeness, duplicate rows, line counts, package subtotals, header totals, row statuses and displayed status totals. Legacy rows with Rust mappings stored in the Level column are normalized before regeneration; proof text moves to Notes without loss. `--write` regenerates using the previous matrix (`REPIN_BASE` in the script), recorded classification and removed Rust source prefixes; it does not establish behavior parity. The removed appendix can be regenerated through the same `render` function without resetting later active-row proof updates. Behavioral fixtures cover source selection, line counts, unchanged/modified/renamed/added/removed policies and rejected matrix mutations. Unknown extensions fail explicitly.
