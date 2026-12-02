# Source inventory reconciliation

Pinned source: [source-lock.json](source-lock.json). Matrix: [coverage.md](coverage.md).

## Scope and counting

Inventory covers all five directories under `packages/`, including bundled extensions, examples, tooling, native addons and vendored sources. Select tracked `.ts` (including `.d.ts`), `.js`, `.mjs`, `.cjs`, `.c`, `.sh`, `.sql`, `.css`, `.html`, plus `.json` anywhere under `src/`. Do not restrict discovery to top-level package `src/` directories. Public `testing/` conformance helpers are source, not test suites.

Exclude directories named `test`, `tests`, `__tests__`, filenames containing `.test.` or `.spec.`, and the standalone GitLab Duo example `test.ts` (test driver). Runnable demonstrations such as `overlay-test.ts` remain inventoried; test-runner configuration is tooling source. Generated/vendored tracked source is included; ignored generated data is not part of the pinned Git tree.

Line count = LF bytes plus one for a nonempty unterminated final line. Other tracked files are metadata/configuration/data/docs or binary assets, not text-source rows: `.md`, `.json` outside `src/`, `.jsonl`, `.service`, extensionless dotfiles, `.png`, `.node`, `.wasm`. Validator reports these categories and rejects unknown extensions. Binary assets remain outside source totals; parity is not established by this inventory.

## Re-pin reconciliation (verified: 2026-12-02)

VERIFIED (Git): the requested target is `ca9ba92c48d03076d76e603d41c170fc814e9c91`, tree `b273d5687746d256c483f3f84f884b8abb8c942d`, 23 commits after `0da55c1d3`. The previous matrix is Rust commit `2edd485f7` (901 rows, 210,192 lines).

VERIFIED (inventory): the regenerated matrix has **903 unique files / 210,564 lines**: `done` 848, `gap` 29, `todo` 26. Byte-identical rows retain their status and proof. Changed and added rows reset to `todo`. The [re-pin proof inventory](repin-ca9ba92c4-proof.md) records every changed source module, its historical proof and what remains pending.

VERIFIED (classification): [recorded package paths](repin-classification.json) equal `git diff --name-status -M50% 0da55c1d3 ca9ba92c4 -- packages`: 37 modified and 11 added, no renames or deletions. Source selection retains 24 modified and two added modules; it excludes the 16 test and six documentation paths. Earlier classifications remain in Git history.

## Repeatable validation

From the Rust checkout:

```text
python3 scripts/source-inventory.py
python3 scripts/source-inventory.py --write
python3 -m unittest discover -s scripts -p test_source_inventory.py
```

[Validator/generator](../../scripts/source-inventory.py) reads the lock, verifies the exact HEAD, tree and clean checkout, compares the classification to the Git diff from the previous lock, and validates selection completeness, duplicate rows, line counts, package subtotals, header totals, row statuses and displayed status totals. Legacy rows with Rust mappings stored in the Level column are normalized before regeneration; proof text moves to Notes without loss. `--write` regenerates using the previous matrix (`REPIN_BASE` in the script), recorded classification and removed Rust source prefixes; it does not establish behavior parity. The removed appendix can be regenerated through the same `render` function without resetting later active-row proof updates. Behavioral fixtures cover source selection, line counts, unchanged/modified/renamed/added/removed policies and rejected matrix mutations. Unknown extensions fail explicitly.
