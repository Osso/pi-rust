# Source inventory reconciliation

Pinned source: [source-lock.json](source-lock.json). Matrix: [coverage.md](coverage.md).

## Scope and counting

Inventory covers all five directories under `packages/`, including bundled extensions, examples, tooling, native addons and vendored sources. Select tracked `.ts` (including `.d.ts`), `.js`, `.mjs`, `.cjs`, `.c`, `.sh`, `.sql`, `.css`, `.html`, plus `.json` anywhere under `src/`. Do not restrict discovery to top-level package `src/` directories. Public `testing/` conformance helpers are source, not test suites.

Exclude directories named `test`, `tests`, `__tests__`, filenames containing `.test.` or `.spec.`, and the standalone GitLab Duo example `test.ts` (test driver). Runnable demonstrations such as `overlay-test.ts` remain inventoried; test-runner configuration is tooling source. Generated/vendored tracked source is included; ignored generated data is not part of the pinned Git tree.

Line count = LF bytes plus one for a nonempty unterminated final line. Other tracked files are metadata/configuration/data/docs or binary assets, not text-source rows: `.md`, `.json` outside `src/`, `.jsonl`, `.service`, extensionless dotfiles, `.png`, `.node`, `.wasm`. Validator reports these categories and rejects unknown extensions. Binary assets remain outside source totals; parity is not established by this inventory.

## Re-pin reconciliation (verified: 2026-12-02)

VERIFIED (Git): the requested target is `d1332333800179a089a50ce60734c3b0fbf1fe56`, tree `4723db081a6b8f5675157f8a6546eb9a15ac9bc0`, a descendant of `bf0730a4e`. The previous matrix is Rust commit `757841691` (903 rows, 210,628 lines), after the [integrated module closure](repin-bf0730a4e-proof.md#integrated-changed-module-closure).

VERIFIED (inventory): at regeneration the matrix has **903 unique files / 210,629 lines**: `done` 873, `gap` 29, `partial` 0, `todo` 1. Byte-identical rows retain their status and proof. Only the modified `server-command.ts` row resets to `todo`. See the [active re-pin proof inventory](repin-d13323338-proof.md); the [bf0730a4e proof inventory](repin-bf0730a4e-proof.md) is historical.

VERIFIED (classification): [recorded package paths](repin-classification.json) equal `git diff --name-status -M50% bf0730a4e d13323338 -- packages`: seven modified, no additions, renames or deletions. Source selection retains one modified module; it excludes one modified test, two documents and three package metadata/lock files. Two additional root package metadata/lock paths are outside the inventory. The previous classification remains at `757841691:docs/porting/repin-classification.json`.

## Repeatable validation

From the Rust checkout:

```text
python3 scripts/source-inventory.py
python3 scripts/source-inventory.py --write
python3 -m unittest discover -s scripts -p test_source_inventory.py
```

[Validator/generator](../../scripts/source-inventory.py) reads the lock, verifies the exact HEAD, tree and clean checkout, compares the classification to the Git diff from the previous lock, and validates selection completeness, duplicate rows, line counts, package subtotals, header totals, row statuses and displayed status totals. Legacy rows with Rust mappings stored in the Level column are normalized before regeneration; proof text moves to Notes without loss. `--write` regenerates using the previous matrix (`REPIN_BASE` in the script), recorded classification and removed Rust source prefixes; it does not establish behavior parity. The removed appendix can be regenerated through the same `render` function without resetting later active-row proof updates. Behavioral fixtures cover source selection, line counts, unchanged/modified/renamed/added/removed policies and rejected matrix mutations. Unknown extensions fail explicitly.
