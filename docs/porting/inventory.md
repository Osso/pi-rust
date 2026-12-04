# Source inventory reconciliation

Pinned source: [source-lock.json](source-lock.json). Matrix: [coverage.md](coverage.md).

## Scope and counting

Inventory covers all five directories under `packages/`, including bundled extensions, examples, tooling, native addons and vendored sources. Select tracked `.ts` (including `.d.ts`), `.js`, `.mjs`, `.cjs`, `.c`, `.sh`, `.sql`, `.css`, `.html`, plus `.json` anywhere under `src/`. Do not restrict discovery to top-level package `src/` directories. Public `testing/` conformance helpers are source, not test suites.

Exclude directories named `test`, `tests`, `__tests__`, filenames containing `.test.` or `.spec.`, and the standalone GitLab Duo example `test.ts` (test driver). Runnable demonstrations such as `overlay-test.ts` remain inventoried; test-runner configuration is tooling source. Generated/vendored tracked source is included; ignored generated data is not part of the pinned Git tree.

Line count = LF bytes plus one for a nonempty unterminated final line. Other tracked files are metadata/configuration/data/docs or binary assets, not text-source rows: `.md`, `.json` outside `src/`, `.jsonl`, `.service`, extensionless dotfiles, `.png`, `.node`, `.wasm`. Validator reports these categories and rejects unknown extensions. Binary assets remain outside source totals; parity is not established by this inventory.

## Re-pin reconciliation (verified: 2026-12-02)

VERIFIED (Git): `57306b4d8442e673e1ec8020da9bf534002983ef`, tree `f4367fab76bb3cc9b9f799e126fd2ad0a1606ad2`, includes seven commits after `057ff305b`. The base matrix is Rust commit `23dbcc7a5` (906 rows, 210,732 lines; 877 done, 29 gaps).

VERIFIED (inventory): **906 unique files / 210,758 lines**. See the [coverage matrix](coverage.md) for current status counts. The [re-pin proof](repin-57306b4d8-proof.md) records the five changed rows and their focused checks before the direct-provider removal.

VERIFIED (classification): the [16 package paths](repin-classification.json) match `git diff --name-status -M50% 057ff305b 57306b4d8 -- packages`: five product files, five tests and six documents. All are modified. One additional document outside `packages/` is excluded. The previous classification is at `23dbcc7a5:docs/porting/repin-classification.json`.

## Repeatable validation

From the Rust checkout:

```text
python3 scripts/source-inventory.py
python3 scripts/source-inventory.py --write
python3 -m unittest discover -s scripts -p test_source_inventory.py
```

[Validator/generator](../../scripts/source-inventory.py) reads the lock, verifies the exact HEAD, tree and clean checkout, compares the classification to the Git diff from the previous lock, and validates selection completeness, duplicate rows, line counts, package subtotals, header totals, row statuses and displayed status totals. Legacy rows with Rust mappings stored in the Level column are normalized before regeneration; proof text moves to Notes without loss. `--write` regenerates using the previous matrix (`REPIN_BASE` in the script), recorded classification and removed Rust source prefixes; it does not establish behavior parity. The removed appendix can be regenerated through the same `render` function without resetting later active-row proof updates. Behavioral fixtures cover source selection, line counts, unchanged/modified/renamed/added/removed policies and rejected matrix mutations. Unknown extensions fail explicitly.

The [direct-provider removal](../specs/retired-direct-providers.md) leaves all pinned source files in the matrix, with `gap` for dedicated retired rows. `removed-rust-sources.json` applies only to the old-pin appendix; it does not track native removals whose TypeScript sources remain pinned. The Azure factory and catalog are already old-pin entries. Run validation without `--write` to check the current matrix without regenerating its hand-maintained statuses and notes.
