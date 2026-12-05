# Custom header example

Opt-in Rust-native equivalent of pinned `packages/coding-agent/examples/extensions/custom-header.ts`. [Traceability and embedding](../porting/traceability/example-custom-header.md).

## What it must do

See Known gaps for the requirements that no longer have automated tests.

## How it works

- [Native example composition and source mapping](../porting/traceability/example-custom-header.md)

## Implementation inventory

- `crates/pi-coding-agent/examples/extensions/custom_header.rs`: embeddable registration function and private header component.

## Tests asserting this spec

None remain for this example.

## Known gaps (current cycle)

- [ ] Register a `session_start` callback; install a header factory only in TUI mode, never on registration alone. Text/print, RPC, and JSON starts leave the UI untouched: no automated test since the TS oracle removal.
- [ ] Render eight mascot lines followed by the literal subtitle `   shitty coding agent` and ` v` plus the actual package version. Preserve every space, glyph, blank line, and foreground reset: no automated test since the TS oracle removal.
- [ ] Keep eye blocks uncolored, pupils and version dim, roof and legs accent, subtitle muted. Preserve factory-supplied theme colors across narrow and wide render widths: no automated test since the TS oracle removal.
- [ ] Ignore render width; invalidation has no effect on this stateless component's output: no automated test since the TS oracle removal.
- [ ] Register `/builtin-header` with description `Restore built-in header with keybinding hints`; clear the header before notifying `Built-in header restored` at info level, regardless of mode or command arguments: no automated test since the TS oracle removal.

- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

- Automatic loading, bundled registry entries, standalone executables, default CLI startup, and UI redesign: this is an explicitly embedded example.
- Invalid JavaScript runtime inputs: existing approved typed Rust boundary; native command arguments are `String`.
