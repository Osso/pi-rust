# Common-pin re-pin: `057ff305b` → `57306b4d8`

VERIFIED (Git): the [source lock](source-lock.json) selects `57306b4d8442e673e1ec8020da9bf534002983ef`, tree `f4367fab76bb3cc9b9f799e126fd2ad0a1606ad2`. The checkout is clean. All 2,372 tracked entries match the Git modes and blob hashes, with CRLF normalization only for `pi-test.bat` and `pi-test.ps1`. Historical locks and the previous [proof](repin-057ff305b-proof.md) are unchanged.

## Changed product rows

VERIFIED (Git): all five files at the new pin match the blobs at the TS commits below. Each Rust proof commit is an ancestor of base `23dbcc7a5`; all 13 Rust source and test files from those commits are byte-identical at that base. The other twelve changed paths are five tests and seven documents, including `docs/specs/runtime-inventory.md` outside `packages/`. No persistence or wire format changed.

| Source (`packages/` prefix) | TS / integrated Rust | Verification at the new pin; all five rows closed |
|---|---|---|
| `coding-agent/src/cli/args.ts` | `04c1895ef` / `a3e1d5b75` | Complete TS/Rust help differential passed with and without extension flags. Native `pi tools` reports `yes` for `find`, `grep`, `ls` and the help example’s `ask_questions`. [Trace](traceability/args.md) |
| `coding-agent/src/cli/list-extensions.ts` | `d55631b7b` / `a3e1d5b75` | The live TS formatter and native regression matched the same 616-byte, seven-row Linux table, including tabs, literal backslashes, CJK width and duplicate labels expanded to paths. [Trace](traceability/list-extensions.md) |
| `coding-agent/src/core/prompt-templates.ts` | `aa2e06a2c` / `4d10a104d` | Live parse and expansion differential passed: even backslash runs close double quotes, odd runs escape them. Native expansion regression passed. [Trace](traceability/prompt-templates.md) |
| `tui/src/autocomplete.ts` | `d8a81ca04` / `c4cd92c30` | Native slash suggestion composition and width-53 rendering passed; the TS SelectList regression and live autocomplete differential passed. Only trailing CR/LF in the displayed hint are removed. [Trace](traceability/autocomplete.md) |
| `tui/src/components/input.ts` | `57306b4d8` / `c4cd92c30` | TS Input and native single-line paste drop U+2028/U+2029. Native multiline editor paste retains both; the live Input differential passed. [Trace](traceability/input.md) |

VERIFIED (inventory): regeneration from `23dbcc7a5` marked exactly five rows `todo`. After verification the [matrix](coverage.md) contains 906 rows and 210,758 lines: 877 done, 29 approved gaps, zero partial or todo. No new gap or historical fixture override was needed.

## Dependency verification

VERIFIED: the Git diff contains no manifest, workspace lock or tracked catalog changes. In the prepared checkout, 24 workspace links resolve to their locked targets and 400 installed non-link package versions match the lock. The 78 absent entries are optional. `tsx`, `tsgo` and `vitest` resolve inside the checkout. The retired type patch still fails `git apply --check` on both providers; it was not applied.

## Focused checks

- VERIFIED: protected `typecheck-reference.mjs check` and `session-name-reference.mjs` selected the new source. All 26 Node infrastructure tests and 19 Python inventory/sandbox tests passed, including the strict public-index and negative type fixtures.
- VERIFIED: 150 Rust tests passed across the filtered `suite_core_1`, `suite_core_2`, `suite_core_4`, `suite_extensions`, `suite_core` and `suite_interactive` targets (`args::`, `list_extensions::`, `prompt_templates::`, `raw_autocomplete::`, `input::`, `select_list::`, `editor_paste::`). Another 34 passed in the TUI `autocomplete`, `differential_autocomplete` and `differential_input` targets. The two ignored harness entries are child-process probes, not missing product tests.
- VERIFIED: the protected Node runner passed all 57 tests in the pinned TUI `input.test.ts` and `select-list.test.ts`. No broad suite was run.
