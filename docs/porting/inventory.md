# Source inventory reconciliation

Pinned source: [source-lock.json](source-lock.json). Matrix: [coverage.md](coverage.md).

## Scope and counting

Inventory covers all five directories under `packages/`, including bundled extensions, examples, tooling, native addons and vendored sources. Select tracked `.ts` (including `.d.ts`), `.js`, `.mjs`, `.cjs`, `.c`, `.sh`, `.sql`, `.css`, `.html`, plus `.json` anywhere under `src/`. Do not restrict discovery to top-level package `src/` directories. Public `testing/` conformance helpers are source, not test suites.

Exclude directories named `test`, `tests`, `__tests__`, filenames containing `.test.` or `.spec.`, and the standalone GitLab Duo example `test.ts` (test driver). Runnable demonstrations such as `overlay-test.ts` remain inventoried; test-runner configuration is tooling source. Generated/vendored tracked source is included; ignored generated data is not part of the pinned Git tree.

Line count = LF bytes plus one for a nonempty unterminated final line. Other tracked files are metadata/configuration/data/docs or binary assets, not text-source rows: `.md`, `.json` outside `src/`, `.jsonl`, `.service`, extensionless dotfiles, `.png`, `.node`, `.wasm`. Validator reports these categories and rejects unknown extensions. Binary assets remain outside source totals; parity is not established by this inventory.

## Re-pin reconciliation (verified: 2026-11-30)

User-approved target (2026-11-30, "port the latest changes"): `0da55c1d3a5d58f978f4f185bf70775ba9f84a61`, Osso/pi `origin/master` (17 commits after `293fea626`: server move/archive/unarchive, machine home/load/list_directory, allowRemoteExecution, spawn_agent host routing, transcript model restore, pending dialogs for late clients, one question ID per ask_questions). Previous matrix: `b7ee62f1e` at pin `293fea626` (893 rows / 208,893 lines).

Active matrix at regeneration: **901 unique files / 210,192 lines**: `done` 830, `gap` 29, `todo` 42. Byte-identical rows keep status and proof. Modified rows reset to `todo` and keep prior mappings in notes; new rows start as `todo`.

[Recorded classification](repin-classification.json) is `git diff --name-status -M50% 293fea626 0da55c1d3 -- packages` (52 M, 17 A; tests included, selection rules filter them). Earlier re-pin history (`532f7d12` → `4f9e6f8a4` → `258073c32` → `e731bb033` → `4d836f6c5` → `293fea626`) lives in Git history of this file.

## Repeatable validation

From the Rust checkout:

```text
python3 scripts/source-inventory.py
python3 scripts/source-inventory.py --write
python3 -m unittest discover -s scripts -p test_source_inventory.py
```

[Validator/generator](../../scripts/source-inventory.py) reads the lock, verifies HEAD and tracked package bytes, validates selection completeness, duplicate rows, line counts, package subtotals, header totals, row statuses and displayed status totals. Legacy rows with Rust mappings stored in the Level column are normalized before regeneration; proof text moves to Notes without loss. `--write` regenerates using the previous matrix (`REPIN_BASE` in the script), recorded classification and removed Rust source prefixes; it does not establish behavior parity. The removed appendix can be regenerated through the same `render` function without resetting later active-row proof updates. Behavioral fixtures cover source selection, line counts, unchanged/modified/renamed/added/removed policies and rejected matrix mutations. Unknown extensions fail explicitly.
