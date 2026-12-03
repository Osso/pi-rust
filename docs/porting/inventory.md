# Source inventory reconciliation

Pinned source: [source-lock.json](source-lock.json). Matrix: [coverage.md](coverage.md).

## Scope and counting

Inventory covers all five directories under `packages/`, including bundled extensions, examples, tooling, native addons and vendored sources. Select tracked `.ts` (including `.d.ts`), `.js`, `.mjs`, `.cjs`, `.c`, `.sh`, `.sql`, `.css`, `.html`, plus `.json` anywhere under `src/`. Do not restrict discovery to top-level package `src/` directories. Public `testing/` conformance helpers are source, not test suites.

Exclude directories named `test`, `tests`, `__tests__`, filenames containing `.test.` or `.spec.`, and the standalone GitLab Duo example `test.ts` (test driver). Runnable demonstrations such as `overlay-test.ts` remain inventoried; test-runner configuration is tooling source. Generated/vendored tracked source is included; ignored generated data is not part of the pinned Git tree.

Line count = LF bytes plus one for a nonempty unterminated final line. Other tracked files are metadata/configuration/data/docs or binary assets, not text-source rows: `.md`, `.json` outside `src/`, `.jsonl`, `.service`, extensionless dotfiles, `.png`, `.node`, `.wasm`. Validator reports these categories and rejects unknown extensions. Binary assets remain outside source totals; parity is not established by this inventory.

## Re-pin reconciliation (verified: 2026-12-02)

VERIFIED (Git): `367d0b41a054c3394797b32b53334aa57bb9d6a5`, tree `755a567b9f8eb9455ea7e2d9d373f94120caa63d`, is two commits after `6610f7afd`. The base matrix is Rust commit `e526a1c42` (905 rows, 210,656 lines), after the [prompt filename warning closure](repin-6610f7afd-proof.md#implementation-closure).

VERIFIED (inventory): the matrix has **905 unique files / 210,670 lines**: `done` 876, `gap` 29, `partial` 0, `todo` 0. See the [active re-pin proof inventory](repin-367d0b41a-proof.md).

VERIFIED (classification): the [eight package paths](repin-classification.json) match `git diff --name-status -M50% 6610f7afd 367d0b41a -- packages`. Only `coding-agent/src/cli/args.ts` and `coding-agent/src/core/prompt-templates.ts` reopened; both are now closed. Four documents and two test files do not enter the matrix. The previous classification is at `e526a1c42:docs/porting/repin-classification.json`.

## Repeatable validation

From the Rust checkout:

```text
python3 scripts/source-inventory.py
python3 scripts/source-inventory.py --write
python3 -m unittest discover -s scripts -p test_source_inventory.py
```

[Validator/generator](../../scripts/source-inventory.py) reads the lock, verifies the exact HEAD, tree and clean checkout, compares the classification to the Git diff from the previous lock, and validates selection completeness, duplicate rows, line counts, package subtotals, header totals, row statuses and displayed status totals. Legacy rows with Rust mappings stored in the Level column are normalized before regeneration; proof text moves to Notes without loss. `--write` regenerates using the previous matrix (`REPIN_BASE` in the script), recorded classification and removed Rust source prefixes; it does not establish behavior parity. The removed appendix can be regenerated through the same `render` function without resetting later active-row proof updates. Behavioral fixtures cover source selection, line counts, unchanged/modified/renamed/added/removed policies and rejected matrix mutations. Unknown extensions fail explicitly.
