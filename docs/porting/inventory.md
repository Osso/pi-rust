# Source inventory reconciliation

Pinned source: [source-lock.json](source-lock.json). Matrix: [coverage.md](coverage.md).

## Scope and counting

Inventory covers all five directories under `packages/`, including bundled extensions, examples, tooling, native addons and vendored sources. Select tracked `.ts` (including `.d.ts`), `.js`, `.mjs`, `.cjs`, `.c`, `.sh`, `.sql`, `.css`, `.html`, plus `.json` anywhere under `src/`. Do not restrict discovery to top-level package `src/` directories. Public `testing/` conformance helpers are source, not test suites.

Exclude directories named `test`, `tests`, `__tests__`, filenames containing `.test.` or `.spec.`, and the standalone GitLab Duo example `test.ts` (test driver). Runnable demonstrations such as `overlay-test.ts` remain inventoried; test-runner configuration is tooling source. Generated/vendored tracked source is included; ignored generated data is not part of the pinned Git tree.

Line count = LF bytes plus one for a nonempty unterminated final line. Other tracked files are metadata/configuration/data/docs or binary assets, not text-source rows: `.md`, `.json` outside `src/`, `.jsonl`, `.service`, extensionless dotfiles, `.png`, `.node`, `.wasm`. Validator reports these categories and rejects unknown extensions. Binary assets remain outside source totals; parity is not established by this inventory.

## Re-pin reconciliation (verified: 2026-11-27)

User-approved target (2026-11-27): `4d836f6c5657731e17a785587a5e31c35072e7e0`, Osso/pi `origin/master` (59 commits after `e731bb033`: pi server daemon/hub, RPC additions, pi-desktop support). Previous matrix: `678ffb81b` at pin `e731bb033` (866 rows / 205,667 lines, 837 done / 29 gap).

Active matrix at regeneration: **885 unique files / 207,965 lines**: `done` 808, `gap` 29, `todo` 48. Byte-identical rows keep status and proof. Modified rows reset to `todo` and keep prior mappings in notes; new rows start as `todo`. Removed rows join the appendix, outside active totals.

[Recorded classification](repin-classification.json) is `git diff --name-status -M50% e731bb033 4d836f6c5 -- packages` (51 M, 40 A; tests included, selection rules filter them). Earlier re-pin history (`532f7d12` → `4f9e6f8a4` → `258073c32` → `e731bb033`) lives in Git history of this file.

## Repeatable validation

From the Rust checkout:

```text
python3 scripts/source-inventory.py
python3 scripts/source-inventory.py --write
python3 -m unittest discover -s scripts -p test_source_inventory.py
```

[Validator/generator](../../scripts/source-inventory.py) reads the lock, verifies HEAD and tracked package bytes, validates selection completeness, duplicate rows, line counts, package subtotals, header totals, row statuses and displayed status totals. Legacy rows with Rust mappings stored in the Level column are normalized before regeneration; proof text moves to Notes without loss. `--write` regenerates using the previous matrix (`REPIN_BASE` in the script), recorded classification and removed Rust source prefixes; it does not establish behavior parity. The removed appendix can be regenerated through the same `render` function without resetting later active-row proof updates. Behavioral fixtures cover source selection, line counts, unchanged/modified/renamed/added/removed policies and rejected matrix mutations. Unknown extensions fail explicitly.
