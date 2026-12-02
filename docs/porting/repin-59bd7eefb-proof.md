# Common-pin re-pin: `f4a27ac19` → `59bd7eefb`

VERIFIED (2026-12-02, Git): the prepared checkout is clean at `59bd7eefbc41fc320d3fbf8da1c2b1d22289d5d8`, tree `02e85036cc74b3d88fa54283e08c6ddd4bcfb08e`. File modes match for all 2,365 tracked paths. The bytes match their Git blobs for 2,363 paths; `pi-test.bat` and `pi-test.ps1` match after their declared CRLF conversion. No lockfile, manifest or catalog changed. The retired provider patch still fails `git apply --check` at both paths; no patch was applied.

## Dependency verification

VERIFIED (resolved paths and installed manifests): the root and `packages/{agent-core,ai,coding-agent}/node_modules` directories belong to the new checkout. All 24 locked links resolve to their declared targets inside it. All 400 installed non-link dependency versions match the lock; the 78 absent entries are optional. The `tsx`, `tsgo` and `vitest` executables resolve inside the checkout.

## Classification

VERIFIED (complete Git diff, `42f86aa5f` and `59bd7eefb`): five paths changed under `packages/tui/`. The table describes TypeScript behavior, not Rust parity.

| Path | Matrix status | Change at the new pin |
|---|---|---|
| `src/components/padded-lines.ts` | Added, `todo` | If equal margins leave one content column and the left margin is nonzero, render at two columns first. Keep that result and remove one right-margin cell if a rendered line starts with a two-cell glyph; otherwise render at the original column count. |
| `src/components/text.ts` | Reopened, `todo` | Use the shared margins and wrapped lines after tab expansion. |
| `src/components/markdown.ts` | Reopened, `todo` | Apply the same rule to rendered token lines, updating the token cache for each render width. A wide glyph in a hidden comment does not consume a margin cell. |
| `test/text-padding.test.ts` | Excluded: test | Adds width 1, 3 and 4 cases for CJK, width 3 cases for emoji and ASCII, and checks for styled glyphs and a hidden comment. |
| `CHANGELOG.md` | Excluded: documentation | Records the narrow-width padding fix. |

VERIFIED (`scripts/source-inventory.py`): 904 unique rows, 210,649 lines: 872 done, 29 gap, 0 partial, 3 todo. The base matrix is `3580d7563`; the previous [CLI resource path proof](repin-f4a27ac19-proof.md#classification), removed-row appendix and historical delta locks are retained.

## Infrastructure preflight

VERIFIED (protected `typecheck-reference.mjs check` and `session-name-reference.mjs`): both selected `/home/osso/.worktrees/pi-rust-source-59bd7eefb`. All 45 infrastructure tests passed: 26 Node oracle tests, 3 Python inventory tests and 16 Python sandbox tests. No Rust parity test or full workspace gate was claimed at preflight.

## Implementation closure

`f190aac76`, integrated by `7ed275d10`, closes the three component rows. The implementation receipt supplied at closure reports 16 passing frozen TS tests and 27 passing Rust tests, including live differential tests. The integrated test and trace changes were inspected:

| Row | Evidence |
|---|---|
| [padded-lines.ts](traceability/padded-lines.md) | Both components exercise the two-column probe, equal-margin retry, CJK, emoji, styled rows and blank rows. |
| [text.ts](traceability/components-text.md) | Native rendered-row assertions and a live TS comparison for styled narrow content with vertical and background padding. |
| [markdown.ts](traceability/markdown.md) | Native rendered-row assertions and live TS comparisons for visible styled glyphs and a wide glyph in a hidden comment. |

Closure matrix: 904 rows, 210,649 lines; 875 done, 29 gap, 0 partial, 0 todo. No full workspace gate or unrelated parity claim.
