# list-extensions traceability

Pinned source: `packages/coding-agent/src/cli/list-extensions.ts` at `258073c32c31095f6c887f64585f3820893aa130` (129 lines).

Rust: `crates/pi-coding-agent-tools/src/cli/list_extensions.rs`; the coding-agent facade re-exports this implementation. CLI and interactive consumers use the same formatter.

## `d55631b7b`: escape display labels (prepared source `57306b4d8`)

**VERIFIED (Linux, literal formatter output):** `inventory_escapes_tabs_after_selecting_the_display_label` compares the complete seven-row table with output from the prepared TypeScript formatter. Before the port, tabs reached the table and numeric columns did not match. After the port the table matched, including CJK padding, literal `\t`, repeated backslashes before `t`, a backslash before a tab, an unrelated backslash, and duplicate labels expanded to full paths. Escaping follows duplicate detection and precedes width calculation. Sorting and the loader still use the original paths. The Windows separator branch follows the source but was not run on Windows.

## Current-pin deltas

**VERIFIED (pinned source diff):** Non-first-party paths whose basename matches `index.[cm]?[jt]s` use `basename(dirname(path))/<filename>` as the extension label. Duplicate detection uses the exact original `(scope, source, extension)` tuple before escaping. Duplicate rows select their full paths; unique rows select their original labels, which can pass through unchanged when no escaping is necessary. Column widths and padding use `visibleWidth`, not UTF-16 string length.

Rust now builds the same index labels with the shared Node path helpers, disambiguates duplicate labels before calculating widths, and uses `pi_tui::visible_width` for widths and padding. Existing path sorting, scope/source labels, counts, trimming, empty output, and the `console.log` newline remain unchanged.

## Behavior and proof mapping

| TypeScript behavior | Rust proof |
|---|---|
| Empty list returns `Loaded extensions: none` | `no_extensions_message` |
| Exact `<first-party:` prefix and final `>` select the inner path text and `runtime` / `built-in` labels; otherwise use registration scope/source and ordinary basename rules | Pinned differential case 1 |
| Match `index.js`, `index.ts`, `index.cjs`, `index.cts`, `index.mjs`, and `index.mts` as `<parent-directory>/<filename>`; keep other basenames unchanged | Pinned differential case 1 |
| Use source-info scope/source for non-first-party rows; display command/tool/handler counts | Pinned differential cases 1 and 3 |
| Sort by path with stable locale comparison | Pinned differential case 2 |
| Select full paths for exact duplicate tuples; retain unique labels before escaping | Pinned differential case 4 (identical basenames with different scopes or sources, and a selected path that requires escaping) |
| Align columns by visible terminal width and pad by visible width | Pinned differential case 3 (CJK path/source values) |
| Trim trailing whitespace from each output line | Pinned differential cases 1–4 |
| `listExtensions` appends the `console.log` newline | `list_extensions_appends_the_console_log_newline` |
| Preserve raw lone-surrogate basenames | `inventory_keeps_lone_surrogate_extension_basenames` |

The source oracle runs from `crates/pi-coding-agent/tests/differential_list_extensions.rs` against the pinned TypeScript module. It has five inventory fixtures: empty, first-party/index names, path sorting, CJK width, and duplicate labels. No standalone TypeScript test file covers this module.

`Extension.handlers.size` maps to `ExtensionHandlers::len()`: count each event name with at least one callback. The formatter oracle receives handler-map sizes from Rust, so it does not verify registration counts independently.

**VERIFIED (`ca9ba92c4`):** All 39 `ExtensionHandlers` fields match the 39 frozen `ExtensionAPI.on` event names. Only `model_request_start` and `model_request_end` were absent from `event_lists_empty`; both now count once when nonempty.

**VERIFIED (RED/GREEN):** `inventory_counts_distinct_model_request_events` loads two `model_request_start` callbacks and one `model_request_end` callback. The CLI formatter printed `0` before the fix. After the fix, the Rust factory and formatter return the expected literal output with `2` distinct event names. Separately, actual Rust and common-pin TypeScript `pi extensions` processes produced identical stdout (36 lines, 2,249 bytes, 32 extension rows) in the verifier's controlled environment.

## Row snapshots

The formatter takes one owned row per input before sorting by path, so the comparator holds no registration locks. `inventory_preserves_duplicate_shared_extensions` passes the same handle twice and checks that both full-path rows and their registration counts appear. The previous comparator timed out trying to lock that registration twice. This test exercises the formatter directly, not extension discovery.

## Test status

**VERIFIED (pinned Node v26.11.1 + Rust):** `PI_TEST_NODE_DIR=/home/osso/.local/opt/node-v26.11.1-linux-x64 PI_OFFLINE=1 cargo test -p pi-coding-agent --test suite_extensions differential_list_extensions:: -- --nocapture` passes 5/5 tests, including the count regression and the differential that covers five formatter fixtures.

## Deviations

No discrepancy remains in the audited current-pin branches.
