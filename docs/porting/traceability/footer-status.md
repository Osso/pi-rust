# coding-agent footer-status traceability

Pinned source: `packages/coding-agent/src/utils/footer-status.ts` at `258073c32c31095f6c887f64585f3820893aa130`.

Differential proof: request `26004` executes the real pinned module across 6 sanitize and 9 line-formatting cases. Focused tests: `crates/pi-coding-agent/tests/footer_status.rs`.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `footer-status.ts:6-12` | Format token totals with k/M suffix thresholds | `modes::interactive::components::footer::format_tokens`; existing footer behavioral and differential tests |
| `footer-status.ts:14-32` | Resolve cwd and home, then replace home prefix with `~` only when cwd is inside home | `modes::interactive::components::footer::format_cwd_for_footer`; POSIX footer path tests and common-pin differential |
| `footer-status.ts:34-40` | Replace CR/LF/TAB with spaces, collapse runs of ASCII spaces, trim | `utils::footer_status::sanitize_footer_status_text`; focused sanitizer test |
| `footer-status.ts:42-48` | Sort keys with `localeCompare`; join ordinary extension statuses; emit mission then goal on separate lines | `format_extension_status_text_lines`; focused mission-order test and differential cases |
| `footer-status.ts:49` | Return ordinary, mission, and goal lines in order; drop absent lines, keep present empty lines | Focused empty/mission/goal cases; differential request `26004` |

## Re-pin delta: mission status line

The 258073c32 source removes `mission` from the joined extension-status line and emits it on its own line between ordinary extension statuses and `goal`. Rust now follows that order. `suite_interactive footer_status::` passes 9 tests; default-footer status/width/child tests and the interactive narrow-width test pass. Common-pin `differential_footer_status`, `differential_footer`, and `differential_interactive_components` pass. Targeted clippy passes for `pi-coding-agent-base` and `pi-coding-agent`.

## Discrepancies

- `localeCompare` uses ICU collation; the Rust port uses ordinary Unicode scalar ordering. ASCII status keys match; non-ASCII collation order is an explicit typed-boundary deviation.
- Rust `trim()` and JavaScript `trim()` both remove Unicode whitespace; the source's `.replace(/ +/g, " ")` collapses ASCII spaces only, which the port preserves.

## Proof inventory

- Focused cases: 8.
- Differential request: `26004`, 15 cases.

## Order audit

`formatExtensionStatusTextLines` sorts ordinary extension keys with `pi_js_compat::locale_compare`. Mission and goal use dedicated lines after that group. Input insertion order is not observable. Differential `26004` covers the resulting lines. Token formatting and CWD formatting are audited separately through the common-pin footer and interactive-component differentials.

Native status text uses `JsString`, with native IndexMap input and ICU UTF16 locale comparison. Control whitespace flattening and repeated-space collapse retain every other native unit; final trim follows JS, not Rust Unicode whitespace. `raw_footer_statuses` compares high/low/pair formatting, goal-line separation and sort output to frozen helpers. The pre-migration sanitizer removed U+0085 although JS trim preserves it (behavioral RED), now corrected. Direct renderer consumers must remain native; no encoding adapter is provided.
