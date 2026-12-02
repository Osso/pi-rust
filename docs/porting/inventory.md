# Source inventory reconciliation

Pinned source: [source-lock.json](source-lock.json). Matrix: [coverage.md](coverage.md).

## Scope and counting

Inventory covers all five directories under `packages/`, including bundled extensions, examples, tooling, native addons and vendored sources. Select tracked `.ts` (including `.d.ts`), `.js`, `.mjs`, `.cjs`, `.c`, `.sh`, `.sql`, `.css`, `.html`, plus `.json` anywhere under `src/`. Do not restrict discovery to top-level package `src/` directories. Public `testing/` conformance helpers are source, not test suites.

Exclude directories named `test`, `tests`, `__tests__`, filenames containing `.test.` or `.spec.`, and the standalone GitLab Duo example `test.ts` (test driver). Runnable demonstrations such as `overlay-test.ts` remain inventoried; test-runner configuration is tooling source. Generated/vendored tracked source is included; ignored generated data is not part of the pinned Git tree.

Line count = LF bytes plus one for a nonempty unterminated final line. Other tracked files are metadata/configuration/data/docs or binary assets, not text-source rows: `.md`, `.json` outside `src/`, `.jsonl`, `.service`, extensionless dotfiles, `.png`, `.node`, `.wasm`. Validator reports these categories and rejects unknown extensions. Binary assets remain outside source totals; parity is not established by this inventory.

## Re-pin reconciliation (verified: 2026-12-02)

VERIFIED (Git): the requested target is `b7678e082366a65c28560592c469ce71c43abce6`, tree `b526f72966e348eb154cffd642d0a3cc5b371a4d`, a direct child of `40fe130be`. The previous matrix is Rust commit `9f29ace7d` (903 rows, 210,627 lines), after the [integrated tree-selector closure](repin-40fe130be-proof.md#integrated-changed-module-closure).

VERIFIED (inventory): the matrix has **903 unique files / 210,628 lines**: `done` 874, `gap` 29, `partial` 0, `todo` 0. `ai/src/utils/retry.ts` was the only row reopened by the re-pin; integrated classifier proof `30d86b4e3` closes it. See the [active re-pin proof inventory](repin-b7678e082-proof.md).

VERIFIED (classification): [recorded package paths](repin-classification.json) equal `git diff --name-status -M50% 40fe130be b7678e082 -- packages`: three modifications, no additions, renames or deletions. Source selection includes the classifier and excludes the changelog and test. The previous classification remains at `9f29ace7d:docs/porting/repin-classification.json`.

## Repeatable validation

From the Rust checkout:

```text
python3 scripts/source-inventory.py
python3 scripts/source-inventory.py --write
python3 -m unittest discover -s scripts -p test_source_inventory.py
```

[Validator/generator](../../scripts/source-inventory.py) reads the lock, verifies the exact HEAD, tree and clean checkout, compares the classification to the Git diff from the previous lock, and validates selection completeness, duplicate rows, line counts, package subtotals, header totals, row statuses and displayed status totals. Legacy rows with Rust mappings stored in the Level column are normalized before regeneration; proof text moves to Notes without loss. `--write` regenerates using the previous matrix (`REPIN_BASE` in the script), recorded classification and removed Rust source prefixes; it does not establish behavior parity. The removed appendix can be regenerated through the same `render` function without resetting later active-row proof updates. Behavioral fixtures cover source selection, line counts, unchanged/modified/renamed/added/removed policies and rejected matrix mutations. Unknown extensions fail explicitly.
