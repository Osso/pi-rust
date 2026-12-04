# coding-agent footer-status traceability

Pinned source: `packages/coding-agent/src/utils/footer-status.ts` at the [common pin](../source-lock.json).

Differential proof: request `26004` executes the real pinned module with 8 sanitize and 10 line-formatting fixtures. Focused tests: `crates/pi-coding-agent/tests/footer_status.rs`.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `footer-status.ts:6-12` | Format token totals with k/M suffix thresholds | `modes::interactive::components::footer::format_tokens`; existing footer behavioral and differential tests |
| `footer-status.ts:14-32` | With nonempty home, eagerly resolve cwd then home (including relative cwd); abbreviate only equality or directory descendants, otherwise retain original cwd | `modes::interactive::components::footer::format_cwd_for_footer`; POSIX footer path tests and common-pin differential |
| `footer-status.ts:34-40` | Replace CR/LF/TAB with spaces, collapse runs of ASCII spaces, trim | `utils::footer_status::sanitize_footer_status_text`; focused sanitizer test |
| `footer-status.ts:42-48` | Stable `localeCompare` ordering of ordinary keys; join their sanitized statuses; emit mission then goal on separate lines | `format_extension_status_text_lines`; focused mission-order test and differential cases |
| `footer-status.ts:49` | Return ordinary, mission, and goal lines in order; drop absent lines, keep present empty lines | Focused empty/mission/goal cases; differential request `26004` |

## Re-pin delta: mission status line

The 258073c32 source removes `mission` from the joined extension-status line and emits it on its own line between ordinary extension statuses and `goal`. Rust now follows that order. Historical proof for that re-pin: `suite_interactive footer_status::` passed 9 tests; default-footer status/width/child tests and the interactive narrow-width test pass. Common-pin `differential_footer_status`, `differential_footer`, and `differential_interactive_components` pass. Targeted clippy passes for `pi-coding-agent-base` and `pi-coding-agent`.

## Discrepancies

- The former scalar-order discrepancy is closed in the implementation: ordinary keys use host-locale ICU4C UTF-16 collation with a stable sort.
- The former Rust Unicode trim discrepancy is closed in the implementation: JavaScript trim removes U+FEFF but preserves U+0085. Control whitespace folding maps only CR/LF/TAB to ASCII space; repeated ASCII spaces collapse without collapsing internal non-ASCII whitespace.

## Fixture inventory

VERIFIED at `0d0f4cd2c`: 22 focused tests passed, including the 18 status fixtures, 27 raw cwd comparisons, and full interactive and default footer renders. Strict all-features library Clippy passed for both affected crates (`target/verify-footer-formats.log`). After naming the UTF-16 whitespace units at `fa3c791fd`, all 18 status fixtures and 3 raw status comparisons still matched pinned TypeScript; strict base library Clippy passed (`target/verify-footer-fold.log`).

- `footer_status.rs`: 8 focused tests (including 5 sanitizer assertions in one test).
- Differential request `26004`: 18 cases, including canonically equivalent keys in insertion order, empty mission/goal lines, and JS whitespace boundaries.
- `raw_footer_statuses.rs`: 3 status-formatting comparisons (unpaired high surrogate, unpaired low surrogate, supplementary character), 1 focused U+0085 trim test, and 27 cwd comparisons (9 path pairs × 3 raw-unit inputs). The separate provider tests cover 4 map histories (3 snapshots each) and 3 native-path/branch/executable cases.
- `differential_interactive_components.rs`: 5 footer cwd cases (request `200`).

## Order audit

`formatExtensionStatusTextLines` sorts ordinary extension keys with `pi_js_compat::collator::locale_compare_utf16`. Mission and goal use dedicated lines after that group. Insertion order is observable when ordinary keys compare equal under ICU; the stable sort preserves that order. Differential `26004` includes a composed/decomposed accent tie. Token formatting and CWD formatting are audited separately through the common-pin footer and interactive-component differentials.

## CWD containment

`format_cwd_for_footer` and `shorten_home_path` share `utils::paths::abbreviate_resolved_home`, which tests normalized absolute POSIX paths at directory boundaries using raw UTF-16 units. Equality yields `~`, descendants yield `~/` plus the normalized suffix (including for root home), and outside paths retain their original spelling. The footer retains its distinct eager resolution of cwd then home when home is nonempty, even for relative cwd; home shortening instead returns relative targets unchanged before resolving either operand. With absent or empty home the footer returns cwd unchanged. See [paths](paths.md). The raw cwd fixtures include relative cwd/home, normalized parent escapes, literal dot-prefixed components, root and unpaired surrogates.

Native status text uses `JsString`, with native IndexMap input and ICU UTF16 locale comparison. Control whitespace flattening and repeated-space collapse retain every other native unit; final trim follows JS, not Rust Unicode whitespace. `raw_footer_statuses` compares high/low/pair formatting, goal-line separation and sort output to frozen helpers. The pre-migration sanitizer removed U+0085 although JS trim preserves it (behavioral RED), now corrected. Direct renderer consumers must remain native; no encoding adapter is provided.
