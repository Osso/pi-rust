# list-extensions traceability

Pinned source: `packages/coding-agent/src/cli/list-extensions.ts` at `258073c32c31095f6c887f64585f3820893aa130` (129 lines).

Rust: `crates/pi-coding-agent-tools/src/cli/list_extensions.rs`; the coding-agent facade re-exports this implementation. CLI and interactive consumers use the same formatter.

## Current-pin deltas

**VERIFIED (pinned source diff):** Non-first-party paths whose basename matches `index.[cm]?[jt]s` use `basename(dirname(path))/<filename>` as the extension label. If multiple rows share `(scope, source, extension)`, each label becomes its full path. Column widths and padding use `visibleWidth`, not UTF-16 string length.

Rust now builds the same index labels with the shared Node path helpers, disambiguates duplicate labels before calculating widths, and uses `pi_tui::visible_width` for widths and padding. Existing path sorting, scope/source labels, counts, trimming, empty output, and the `console.log` newline remain unchanged.

## Behavior and proof mapping

| TypeScript behavior | Rust proof |
|---|---|
| Empty list returns `Loaded extensions: none` | `no_extensions_message` |
| First-party paths use the text inside `<first-party:...>` and labels `runtime` / `built-in` | Pinned differential case 1 |
| Match `index.js`, `index.ts`, `index.cjs`, `index.cts`, `index.mjs`, and `index.mts` as `<parent-directory>/<filename>`; keep other basenames unchanged | Pinned differential case 1 |
| Use source-info scope/source for non-first-party rows; display command/tool/handler counts | Pinned differential cases 1 and 3 |
| Sort by path with locale comparison | Pinned differential case 2 |
| Replace duplicate `(scope, source, extension)` labels with each full path | Pinned differential case 4 |
| Align columns by visible terminal width and pad by visible width | Pinned differential case 3 (CJK path/source values) |
| Trim trailing whitespace from each output line | Pinned differential cases 1–4 |
| `listExtensions` appends the `console.log` newline | `list_extensions_appends_the_console_log_newline` |
| Preserve raw lone-surrogate basenames | `inventory_keeps_lone_surrogate_extension_basenames` |

The source oracle runs from `crates/pi-coding-agent/tests/differential_list_extensions.rs` against the pinned TypeScript module. It has five inventory fixtures: empty, first-party/index names, path sorting, CJK width, and duplicate labels. No standalone TypeScript test file covers this module.

`Extension.handlers.size` maps to `ExtensionHandlers::len()` (count of event lists with at least one handler), added in master commit `3e0b20e`. The differential fixture registers one handler per event list, so both implementations use the same data shape.

## Test status

**VERIFIED (pinned Node v26.11.1 + Rust):** `PI_TEST_NODE_DIR=/home/osso/.local/opt/node-v26.11.1-linux-x64 CARGO_BUILD_JOBS=4 cargo test -p pi-coding-agent --test suite_extensions differential_list_extensions:: -- --nocapture` passes 4/4 native tests. The pinned-source differential matches serialized output for all five fixtures (`/tmp/pi-rust-repin2/cli/logs/list-extensions-targeted-current-pin.log`).

## Deviations

No discrepancy remains in the audited current-pin branches.
