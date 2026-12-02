# Source inventory reconciliation

Pinned source: [source-lock.json](source-lock.json). Matrix: [coverage.md](coverage.md).

## Scope and counting

Inventory covers all five directories under `packages/`, including bundled extensions, examples, tooling, native addons and vendored sources. Select tracked `.ts` (including `.d.ts`), `.js`, `.mjs`, `.cjs`, `.c`, `.sh`, `.sql`, `.css`, `.html`, plus `.json` anywhere under `src/`. Do not restrict discovery to top-level package `src/` directories. Public `testing/` conformance helpers are source, not test suites.

Exclude directories named `test`, `tests`, `__tests__`, filenames containing `.test.` or `.spec.`, and the standalone GitLab Duo example `test.ts` (test driver). Runnable demonstrations such as `overlay-test.ts` remain inventoried; test-runner configuration is tooling source. Generated/vendored tracked source is included; ignored generated data is not part of the pinned Git tree.

Line count = LF bytes plus one for a nonempty unterminated final line. Other tracked files are metadata/configuration/data/docs or binary assets, not text-source rows: `.md`, `.json` outside `src/`, `.jsonl`, `.service`, extensionless dotfiles, `.png`, `.node`, `.wasm`. Validator reports these categories and rejects unknown extensions. Binary assets remain outside source totals; parity is not established by this inventory.

## Re-pin reconciliation (verified: 2026-12-02)

VERIFIED (Git): the requested target is `73438708afe5c2ac410d6ef168461988a4d054ff`, tree `3ec311a4d52b3fe5bacfc337c19e705d521c03c4`, a descendant of `11413358f`. The previous matrix is Rust commit `52dff9fcf` (903 rows, 210,566 lines), after the [integrated module closure](repin-11413358f-proof.md#integrated-module-closure-2026-12-02).

VERIFIED (inventory): at regeneration the matrix has **903 unique files / 210,569 lines**: `done` 873, `gap` 29, `partial` 0, `todo` 1. Byte-identical rows retain their status and proof. The one modified source row, `coding-agent/extensions/goal/src/mission.ts`, resets to `todo`. See the [active re-pin proof inventory](repin-73438708a-proof.md); the [11413358f proof inventory](repin-11413358f-proof.md) is historical.

VERIFIED (classification): [recorded package paths](repin-classification.json) equal `git diff --name-status -M50% 11413358f 73438708a -- packages`: three modified, no additions, renames or deletions. Source selection retains one modified module; it excludes one test and one changelog. The previous classification remains at `52dff9fcf:docs/porting/repin-classification.json`.

## Repeatable validation

From the Rust checkout:

```text
python3 scripts/source-inventory.py
python3 scripts/source-inventory.py --write
python3 -m unittest discover -s scripts -p test_source_inventory.py
```

[Validator/generator](../../scripts/source-inventory.py) reads the lock, verifies the exact HEAD, tree and clean checkout, compares the classification to the Git diff from the previous lock, and validates selection completeness, duplicate rows, line counts, package subtotals, header totals, row statuses and displayed status totals. Legacy rows with Rust mappings stored in the Level column are normalized before regeneration; proof text moves to Notes without loss. `--write` regenerates using the previous matrix (`REPIN_BASE` in the script), recorded classification and removed Rust source prefixes; it does not establish behavior parity. The removed appendix can be regenerated through the same `render` function without resetting later active-row proof updates. Behavioral fixtures cover source selection, line counts, unchanged/modified/renamed/added/removed policies and rejected matrix mutations. Unknown extensions fail explicitly.
