# Theme

Frozen `modes/interactive/theme/theme.ts` defines theme loading, styling, global switching and custom-file reload. [Authority and implementation map](../porting/traceability/theme.md).

## What it must do

- [x] Custom discovery sorts raw filenames, ignores empty/invalid theme names and preserves built-in/custom/registered precedence.
- [x] Registered empty sourcePath fails like absent sourcePath; export key order uses JS indexed-property enumeration.
- [x] All style/adaptor callbacks preserve UTF-16 and live theme swaps; settings cursor retains its factory-time theme. Markdown strikethrough does not require initialized theme.

## How it works

- [Theme traceability](../porting/traceability/theme.md)
- [Interactive controller](interactive-theme-controller.md)

## Implementation inventory

- `crates/pi-coding-agent-tool-support/src/modes/interactive/theme/mod.rs` — theme state, styling, loading and reload lifecycle.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/theme.rs` — terminal detection, global theme state, theme validation, names, discovery and export colors.
- `crates/pi-coding-agent/tests/theme_controller.rs` — explicit and preview themes, terminal color scheme, UI listener lifetime.
- `crates/pi-coding-agent/tests/raw_theme_native.rs` and `crates/pi-coding-agent/tests/raw_theme_error.rs` — raw name, path, variable references and error text.
- `crates/pi-js-compat/tests/math_round.rs` — exact JS gray rounding.

## Known gaps (current cycle)

- [ ] Watch the custom directory, accepting only the watched filename (or no filename), and debounce reload by 100 ms — no automated test since the TS oracle removal.
- [ ] Reload valid edits on the UI event loop and notify immediately, without requiring a subsequent theme getter — no automated test since the TS oracle removal.
- [ ] Keep the last valid theme after invalid/missing files; observe atomic replacements and later recreation — no automated test since the TS oracle removal.
- [ ] Cache a reload under the watched setting name even when the file's internal name differs — no automated test since the TS oracle removal.
- [ ] Stopping or switching a watcher cancels its pending timer; sibling edits never reload it — no automated test since the TS oracle removal.
- [ ] Direct constructor numeric indices preserve f64 and JS formatting; signed/partial parseInt hex channels retain source values — no automated test since the TS oracle removal.
- [ ] Registration clears first and retains successful earlier inserts on a later name error; duplicates preserve insertion slots — no automated test since the TS oracle removal.
- [ ] setTheme catches callback errors, activates dark, and returns the original UTF-16 message — no automated test since the TS oracle removal.
- [ ] Highlighter formatter throws return raw lines in highlightCode and styled lines in the Markdown adapter — no automated test since the TS oracle removal.
- [ ] OSC and direct RGB numbers retain fractions/nonfinite values; detector luminance and diagnostic text use JavaScript semantics — no automated test since the TS oracle removal.

## Out of scope

Whole interactive-mode integration and final workspace acceptance remain parent-owned.
