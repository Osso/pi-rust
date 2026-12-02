# Source inventory reconciliation

Pinned source: [source-lock.json](source-lock.json). Matrix: [coverage.md](coverage.md).

## Scope and counting

Inventory covers all five directories under `packages/`, including bundled extensions, examples, tooling, native addons and vendored sources. Select tracked `.ts` (including `.d.ts`), `.js`, `.mjs`, `.cjs`, `.c`, `.sh`, `.sql`, `.css`, `.html`, plus `.json` anywhere under `src/`. Do not restrict discovery to top-level package `src/` directories. Public `testing/` conformance helpers are source, not test suites.

Exclude directories named `test`, `tests`, `__tests__`, filenames containing `.test.` or `.spec.`, and the standalone GitLab Duo example `test.ts` (test driver). Runnable demonstrations such as `overlay-test.ts` remain inventoried; test-runner configuration is tooling source. Generated/vendored tracked source is included; ignored generated data is not part of the pinned Git tree.

Line count = LF bytes plus one for a nonempty unterminated final line. Other tracked files are metadata/configuration/data/docs or binary assets, not text-source rows: `.md`, `.json` outside `src/`, `.jsonl`, `.service`, extensionless dotfiles, `.png`, `.node`, `.wasm`. Validator reports these categories and rejects unknown extensions. Binary assets remain outside source totals; parity is not established by this inventory.

## Re-pin reconciliation (verified: 2026-12-02)

VERIFIED (Git): the requested target is `6490d9fac684a08a29977f24d03dd485c84b9825`, tree `8faaf2eed0b54666ffe5db94e0c682d3e2660f99`, a descendant of `d13323338`. The previous matrix is Rust commit `1c79f3f1d` (903 rows, 210,629 lines), after the [integrated module closure](repin-d13323338-proof.md#integrated-changed-module-closure).

VERIFIED (inventory): at regeneration the matrix has **903 unique files / 210,629 lines**: `done` 872, `gap` 29, `partial` 0, `todo` 2. Only the two modified TUI modules reset to `todo`; unchanged rows retain their status and proof. The [integrated closure](repin-6490d9fac-proof.md#integrated-changed-module-closure) then closes both rows: 874 done, 29 gap, 0 partial, 0 todo. See the [active re-pin proof inventory](repin-6490d9fac-proof.md); the [d13323338 proof inventory](repin-d13323338-proof.md) is historical.

VERIFIED (classification): [recorded package paths](repin-classification.json) equal `git diff --name-status -M50% d13323338 6490d9fac -- packages`: five modified, one added test, no renames or deletions. Source selection retains two modified modules; it excludes three documents (including the docs-only `c519a4947`) and the added test. The previous classification remains at `1c79f3f1d:docs/porting/repin-classification.json`.

## Repeatable validation

From the Rust checkout:

```text
python3 scripts/source-inventory.py
python3 scripts/source-inventory.py --write
python3 -m unittest discover -s scripts -p test_source_inventory.py
```

[Validator/generator](../../scripts/source-inventory.py) reads the lock, verifies the exact HEAD, tree and clean checkout, compares the classification to the Git diff from the previous lock, and validates selection completeness, duplicate rows, line counts, package subtotals, header totals, row statuses and displayed status totals. Legacy rows with Rust mappings stored in the Level column are normalized before regeneration; proof text moves to Notes without loss. `--write` regenerates using the previous matrix (`REPIN_BASE` in the script), recorded classification and removed Rust source prefixes; it does not establish behavior parity. The removed appendix can be regenerated through the same `render` function without resetting later active-row proof updates. Behavioral fixtures cover source selection, line counts, unchanged/modified/renamed/added/removed policies and rejected matrix mutations. Unknown extensions fail explicitly.
