# Common-pin re-pin: `6610f7afd` → `367d0b41a`

VERIFIED (2026-12-02, Git): the [source lock](source-lock.json) selects `367d0b41a054c3394797b32b53334aa57bb9d6a5`, tree `755a567b9f8eb9455ea7e2d9d373f94120caa63d`. The reference checkout is clean. All 2,367 tracked entries match their Git modes and blob hashes after CRLF normalization for `pi-test.bat` and `pi-test.ps1`. The retired type patch still fails `git apply --check` for both provider files; it was not applied.

## Dependency verification

VERIFIED (source diff, local paths and package manifests): neither manifests, lockfile nor catalog changed. The root and three package-local `node_modules` directories resolve inside this checkout. All 24 locked links resolve to the specified targets; 400 installed non-link versions match and all 78 absent entries are optional. `tsx`, `tsgo` and `vitest` resolve to executables in this checkout.

## Changed rows

VERIFIED (Git diff): the [classification](repin-classification.json) contains two changed product files, four changed documents, one added test file and one changed test file. Only the two product files enter the [matrix](coverage.md).

| Source under `packages/coding-agent/src/` | New TypeScript behavior | Rust proof at this pin |
|---|---|---|
| `cli/args.ts` | A trailing required-value option emits an error: `<flag> requires a value`. The 17 spellings include `-t` and `-xt`; a supplied next token is consumed even if it starts with `-`. | Pending (`todo`) |
| `core/prompt-templates.ts` | `${@:-default}` and `${ARGUMENTS:-default}` select the default when all arguments are empty strings, not the spaces produced by joining them. If any argument is nonempty, they keep the joined text. | Pending (`todo`) |

VERIFIED (`scripts/source-inventory.py`): 905 rows / 210,670 lines; 874 done, 29 gap, 0 partial, 2 todo. Unchanged rows retain their base status at Rust commit `e526a1c42`; the [previous proof](repin-6610f7afd-proof.md) is historical.

## Verification boundary

VERIFIED (protected preflights): both `typecheck-reference.mjs check` and `session-name-reference.mjs` returned `/home/osso/.worktrees/pi-rust-source-367d0b41a`. All 45 infrastructure tests passed in the rollup worktree: 26 Node oracle tests, 3 Python inventory tests and 16 Python sandbox tests. These checks do not establish Rust parity for either changed row. No workspace gate was run for this re-pin.
