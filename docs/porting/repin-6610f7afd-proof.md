# Common-pin re-pin: `440651182` → `6610f7afd`

VERIFIED (2026-12-02, Git tree and clean checkout): the [source lock](source-lock.json) selects `6610f7afd4702c1a828a0fe686ab6d66bfa2a51a`, tree `364f968568b2af0801e8bf1795bb2de2c7a53d86`. All 2,366 tracked entries match in mode and blob content, with the declared CRLF conversion for `pi-test.bat` and `pi-test.ps1`. The retired provider patch still fails `git apply --check` on both files; it was not applied.

## Dependency verification

VERIFIED (source diff, resolved paths and package manifests): no manifest, lockfile or catalog changed. The root and three package-local dependency directories belong to this checkout. All 24 locked links resolve to their specified targets, all 400 installed non-link versions match, and all 78 absent entries are optional. `tsx`, `tsgo` and `vitest` resolve to executables in the checkout.

## Changed row

VERIFIED (Git diff): `coding-agent/src/core/prompt-templates.ts` checks the basename before reading the file. If it contains an ASCII space, the loader returns no template and emits a warning with the file path and message `Prompt template filenames must not contain spaces.` The Rust row is **done** at `ca0f11799`. The other three paths in the [classification](repin-classification.json) are two documents and one upstream test file.

VERIFIED (`scripts/source-inventory.py`): 905 rows, 210,656 lines; 876 done, 29 gap, 0 partial, 0 todo. The [orchestrator closure](repin-440651182-proof.md#implementation-closure) carries forward unchanged from the base matrix at `c6b28edb1`.

## Implementation closure

VERIFIED (commit `ca0f11799`, native test assertions and [module trace](traceability/prompt-templates.md#re-pin-6610f7afd)): `discovers_templates_with_filename_warnings_in_input_order` covers directory discovery and reverse explicit-file order, exact warning type/message/path, spaced parent directories, `.md`, hyphen, tab and NBSP basenames, ignored `.txt`, and filename-warning precedence over invalid YAML. `expands_programmatic_template_without_checking_its_filename` covers expansion of a supplied alias with a spaced filename.

VERIFIED (committed differential fixture and module trace): the same discovery and expansion cases were compared with the pinned TS adapter; `differential_prompt_templates::prompt_templates_match_the_pinned_typescript_source` adds `two words.md` under `explicit prompts` and compares the full load result for directory and explicit file discovery. No new gap was introduced; the existing YAML gaps remain. This is module-level evidence only; no new test execution is claimed by this documentation checkpoint.

## Verification boundary

VERIFIED (protected runner): the type and session-name preflights both selected `/home/osso/.worktrees/pi-rust-source-6610f7afd`. All 45 infrastructure tests passed: 26 Node oracle tests, 3 Python inventory tests and 16 Python sandbox tests. These checks do not establish Rust prompt-template parity.

Prior workspace run (user-reported): 8,559 passed, 173 skipped, one raw-base64 leak failure. The leak was subsequently fixed and checked with a targeted test. That check does not turn the earlier run into a clean gate. No workspace gate was run for this re-pin.
