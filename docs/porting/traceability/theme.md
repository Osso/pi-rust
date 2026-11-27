# theme.ts traceability

## Common-pin native theme contract

`Theme.name/source_path`, ThemeInfo, registered/current/watched names and paths, load/get/set APIs, auto-setting names, export text and extension ThemeSetResult use `JsString`. JSON uses `parse_lossless` and `JsValue`/`JsObject`; variable keys/references and validation labels/errors retain raw units. No scalar/raw copies or early encode adapter. Actual read/existence/watch paths encode at filesystem operations only; numeric hex channels pass their native unit slices directly to the sole shared parseInt API.

`raw_theme_native.rs` tests native file metadata/registry/get-set, raw variable resolution/errors, and frozen source differential 24 file scenarios: high/low/pair × valid, slash-name error, raw variable validation error, missing reference, partial/invalid surrogate hex channels, circular reference and missing file. Paths themselves contain raw units and map to Node UTF8 only at file IO. Actual theme/controller/chalk/watch modules compile in the isolated harness; settings/source-info/highlighter/config fixtures bound proof to explicit theme files. That initial Q18 harness alone did not establish watcher/controller integration; the current whole-module proofs below supply those boundaries. `/tmp/q18-theme-native-source-green3.log` records GREEN. Parent owns SettingsManager native migration and whole-coding gate.

Source: `packages/coding-agent/src/modes/interactive/theme/theme.ts` (1281 lines). Rust: `crates/pi-coding-agent-tool-support/src/modes/interactive/theme/mod.rs`. JSON asset identity, actual inclusion paths and unresolved schema distribution are mapped separately in [theme assets](theme-assets.md).

## Re-pin `258073c32` → `e731bb033`

VERIFIED: source commits `02762e10c` and `38a3ab6f9` make two behavior changes in `theme.ts`. The CLI highlight theme now maps its `default` scope to the theme's `text` foreground; `getLanguageFromPath` now extracts the extension from `path.basename(filePath)`, not the full path. The wrapped `highlight` options line is formatting-only.

Rust maps `default` to `ThemeColor::Text`. `unscoped_highlight_uses_theme_text_color` failed before the fix with raw `plainIdentifier` instead of the theme-colored output, then passed after it at `/tmp/pi-rust-repin3/modes/theme-default-highlight-green.log`. `get_language_from_path` now selects the last non-empty POSIX `/` component before reading its extension; `theme_helpers_match_typescript` covers `/repo/Dockerfile`, `tools/Makefile`, a dotted parent path, and a dotted parent with an extensionless file, and passes 1/1 at `/tmp/pi-rust-repin3/modes/theme-path-green.log`.

GAP: Node `path.basename` uses Windows separators on Windows; this Rust helper implements the POSIX `/` branch only, per the approved Windows path gap in `AGENTS.md`.

VERIFIED: `cargo fmt --all -- --check`, Clippy for `pi-coding-agent-tool-support` and `pi-coding-agent`, and source inventory pass. Clippy log: `/tmp/pi-rust-repin3/modes/theme-clippy.log`.

## Exported symbols

| TypeScript export | Rust item | Tests |
|---|---|---|
| `class Theme` | `struct Theme` | `theme.rs` probes, `differential_theme.rs` |
| `Theme.fg/bg/bold/italic/underline/inverse/strikethrough` | same methods | `theme_global_probe`, differential fg/bg |
| `Theme.getFgAnsi/getBgAnsi/getColorMode` | same methods | `theme_global_probe`, differential |
| `Theme.getThinkingBorderColor(level)` | `get_thinking_border_color(ThinkingLevel) -> StyleFn` | exact styled border outputs for xhigh/max/ultra in `differential_theme` |
| `Theme.getBashModeBorderColor()` | `get_bash_mode_border_color() -> StyleFn` | source/native direct constructor corpus in both color modes |
| `getAvailableThemes()` | `get_available_themes() -> Result<Vec<String>, ThemeError>` | `theme_picker_probe` |
| `getAvailableThemesWithPaths()` | `get_available_themes_with_paths() -> Result<Vec<ThemeInfo>, ThemeError>` | `theme_picker_probe` |
| `loadThemeFromPath(path, mode?)` | `load_theme_from_path(&Path, Option<ColorMode>)` | `theme_validation_probe`, differential (22 cases) |
| `getThemeByName(name)` | `get_theme_by_name(&str) -> Option<Arc<Theme>>` | `theme_global_probe` |
| `parseAutoThemeSetting(setting)` | `parse_auto_theme_setting(Option<&str>)` | `theme_detection_probe`, differential helpers |
| `resolveThemeSetting(setting, terminalTheme)` | `resolve_theme_setting(...)` | both |
| `detectTerminalBackgroundFromEnv(options?)` | `detect_terminal_background_from_env(&BTreeMap)` | both |
| `detectTerminalBackgroundTheme({ui, timeoutMs, env})` | `detect_terminal_background_theme(&dyn TerminalBackgroundThemeDetector, Duration, env)` | `theme_detection_probe` |
| `detectTerminalThemeForAuto({ui, timeoutMs, env})` | `detect_terminal_theme_for_auto(&dyn TerminalAutoThemeDetector, ...)` | `theme_detection_probe` |
| `getThemeForRgbColor(rgb)` | `get_theme_for_rgb_color(RgbColor)` | both |
| `getDefaultTheme()` | `get_default_theme()` | `theme_global_probe` (via `init_theme(None)` path) |
| `theme` (global Proxy) | `current_theme() -> Arc<Theme>` / `try_current_theme() -> Result<Arc<Theme>, ThemeError>` / `with_theme` | `theme_missing_builtin_probe`, all probes that render |
| `setRegisteredThemes(themes)` | `set_registered_themes(Vec<Arc<Theme>>)` | `theme_global_probe` (registered lookup path covered by differential load) |
| `initTheme(name?, enableWatcher?)` | `init_theme(Option<&str>, bool) -> Result<(), ThemeError>` | `theme_global_probe` (missing-theme fallback), `theme_missing_builtin_probe`, `main_process::missing_builtin_theme_differential` |
| `setTheme(name, enableWatcher?)` | `set_theme(&str, bool) -> Result<SetThemeResult, ThemeError>` | `theme_global_probe`, `theme_missing_builtin_probe` |
| `setThemeInstance(theme)` | `set_theme_instance(Arc<Theme>)` | `theme_global_probe` |
| `onThemeChange(callback)` | `on_theme_change(Rc<dyn Fn()>)` | `theme_global_probe` |
| `stopThemeWatcher()` | `stop_theme_watcher()` | real-file watcher cancellation/switch sequence |
| `getResolvedThemeColors(name?)` | `get_resolved_theme_colors(Option<&str>) -> Result<Vec<(String,String)>>` | `theme_resolved_probe` |
| `getThemeExportColors(name?)` | `get_theme_export_colors(Option<&str>) -> ThemeExportColors` | `theme_export_probe` |
| `highlightCode(code, lang?)` | `highlight_code(&JsString, Option<&HighlightLanguage>) -> Result<Vec<JsString>, Box<NativeNodeError>>` | Named/grammar corpus; `unscoped_highlight_uses_theme_text_color` proves the default scope uses theme text; prototype-generated rejections retired under approved runtime-oddity exclusion |
| `getLanguageFromPath(path)` | `get_language_from_path(&JsString) -> Option<HighlightLanguage>` | Explicit named language or None; `theme_helpers_match_typescript` covers nested Dockerfile/Makefile paths and dotted parent directories; own_key_tables asserts excluded prototype-like names stay absent |
| `getMarkdownTheme()` | `get_markdown_theme() -> Box<dyn MarkdownTheme>` | all14 style callbacks after a live theme swap, sparse-palette highlighter catch, strikethrough before global initialization |
| `getSelectListTheme()` | `get_select_list_theme()` | all5 callbacks after live theme swap; real selector component proofs |
| `getEditorTheme()` | `get_editor_theme()` | border/prompt and nested select-list callbacks after live swap; real editor proofs |
| `getSettingsListTheme()` | `get_settings_list_theme()` | selected/unselected label/value, description/hint after swap, cursor retains factory-time theme |

## Inherited language gap (2026-10-23)

| Frozen boundary | Native | Status/proof |
|---|---|---|
| theme.ts:1156–1221 ordinary-object extension lookup leaks constructor/__proto__ values; :1132–1147 highlighting rejects the non-string value | Own-key extension lookup returns None; HighlightLanguage aliases JsString | **gap**, approved Node/V8 runtime-oddity exclusion; own_key_tables RED/GREEN |

Former prototype descriptor/error emulation and exclusive differential cases are deleted. Named-language/grammar behavior, Result/native-error carriers, real interactive/export catch/reset behavior remain unchanged. [Current contract](../../specs/language-lookup.md). Historical language-prototype proofs are not current parity evidence.

## Branches

| TypeScript branch | Rust branch | Tests |
|---|---|---|
| `hexToRgb`: validate six ASCII hex digits across the full string | `hex_to_rgb` → `InvalidHexColor` | `differential_theme_api`: signed, partial, and trailing-junk hex inputs reject like the frozen constructor |
| `rgbTo256` cube/gray distance, `spread < 10` | `rgb_to_256` | differential `dark256`/`full-vars-256` |
| `fgAnsi`/`bgAnsi`: empty, number, `#`, invalid | same match arms | differential full-vars (empty/0/15/231/232/255) |
| `resolveVarRefs`: literal, circular, missing, recursion | same | differential `circular`, `missing-var`, `full-vars` alias chain; own `undefined` cannot come from JSON.parse, and the source lookup change leaves inherited-property behavior unchanged |
| `createTheme` bg key partition | `create_theme` | differential all cases |
| TypeBox validation (required + union errors, 8-error iterator cap) | `validate_theme_json` + `MAX_VALIDATION_ERRORS` | differential `missing`, `bad-types`, `many-bad`, `required-truncated`, `no-name*` |
| `assertThemeNameIsValid` (only on parsed files/registration) | `assert_theme_name_is_valid` | differential `slash` |
| `parseThemeJsonContent` JSON.parse failure | `ThemeError::Parse` with `SyntaxError: <V8 message>` | differential `invalid-json`/`truncated-json`/`trailing-json`/`empty-json` |
| `getBuiltinThemes` read/parse failure | `ThemeError::Io` (Node fs text) / `ThemeError::Syntax` (raw V8 message, `label()` = `SyntaxError`) | `theme_missing_builtin_probe`, `main_process::{missing,invalid}_builtin_theme_differential` |
| `loadThemeJson` builtin lookup (`name in` → value check) | same lookup | No runtime delta for ordinary names or inherited properties; builtins remain JSON-loaded objects |
| `getCustomThemeInfos` `readdirSync` failure | `ThemeError::Io` (`scandir`) | `theme_missing_builtin_probe` (absent dir is empty, matching `existsSync`) |
| builtin cache (`BUILTIN_THEMES`) | `ThemeState.builtin` thread-local cache | `theme_picker_probe`, `theme_resolved_probe` |
| custom theme discovery, invalid ignored | `get_custom_theme_infos` | `theme_picker_probe` (broken.json ignored) |
| duplicate-name dedupe + `localeCompare` sort | `get_available_themes_with_paths` | `theme_picker_probe` |
| registered theme with/without/empty `sourcePath` | `load_theme_json` / `start_theme_watcher` | `differential_theme_discovery` covers export paths/errors; `differential_theme_sourcepath_watcher` proves watcher directory and basename follow a registered source file that differs from the theme name |
| `getThemeExportColors` error swallowing | `get_theme_export_colors` | `theme_export_probe` (missing theme → defaults); `theme_invalid_builtin_color_probe` proves a basic-index error returns an empty export object |
| `buildCliHighlightTheme.default` uses the theme `text` foreground | `build_cli_highlight_theme` maps `default` to `ThemeColor::Text` | `unscoped_highlight_uses_theme_text_color` (RED/GREEN) |
| `getLanguageFromPath` applies `path.basename` before extension lookup | `get_language_from_path` selects the final non-empty POSIX path component | `theme_helpers_match_typescript`; Windows backslash basename is an approved gap |
| `ansi256ToHex` basic/cube/gray and invalid basic lookup | `ansi256_to_hex` → `InvalidAnsi256ColorIndex` | valid cases: `theme_export_probe` (24 → `#005f87`) and `theme_resolved_probe`; negative built-in index/error and export catch: `theme_invalid_builtin_color_probe` |
| COLORFGBG last-valid-index scan | `get_color_fg_bg_background_index` | differential helpers |
| luminance thresholds | `get_rgb_color_luminance` | differential helpers |
| `detectTerminalThemeForAuto` scheme early return before sequential background query (frozen:771–782) | `detect_terminal_theme_for_auto` | `differential_auto_theme` six delayed scenario traces; `theme_detection_probe` |
| `initTheme` fallback to dark, no watcher; fallback failure escapes | `init_theme` | `theme_global_probe`, `theme_missing_builtin_probe` |
| `setTheme` fallback + callback + error text; fallback failure escapes | `set_theme` | `theme_global_probe`, `theme_missing_builtin_probe` |
| `setThemeInstance` sets `<in-memory>` | `set_theme_instance` | `theme_global_probe` |
| theme file watcher (:901–984; source-path directory watch,100ms debounce,reload,callback) | LocalSet event receiver + cancelable retained timer | `differential_theme_lifecycle`: real-file snapshots, debounce, invalid/missing retention, atomic replacement, stop/switch cancellation; `differential_theme_sourcepath_watcher`: registered path directory/basename differing from theme name |

## Re-pin 258073c32 delta audit

- `hexToRgb` now rejects any non-hex code unit in its six-character payload; `hex_to_rgb` does the same before parsing channels.
- `startThemeWatcher` watches the registered theme's `sourcePath` directory and basename, with `<customThemesDir>/<name>.json` only when the registry has no source path. Empty source paths still do not start a watcher.
- `ansi256ToHex` now throws for an invalid basic-color index. Rust returns a `ThemeError` with the same message; resolved colors propagate it and export colors suppress it to the source's empty-object result.
- Removed `isLightTheme` from Rust because the pinned module no longer exports it; `getLanguageFromPath` remains covered independently.
- The `??` indexed-access edits are type guards for in-bounds fixed arrays and split-string indices. The `resolveVarRefs` change only distinguishes an own `undefined` (not representable in parsed theme JSON) and leaves TypeScript's inherited lookup unchanged; these edits add no source-runtime delta for file-backed themes.

## Behavioral notes / deviations

- Module state remains `thread_local!` for non-`Send` UI callbacks. notify forwards raw file/error events to a LocalSet receiver; reload timers execute on that same UI loop, updating theme/registry and firing the callback without requiring theme access. No pending-on-getter path or per-event thread remains. Canceled receiver sends are normal watcher shutdown. Real-file RED/ GREEN: `/tmp/pi-rust-repin-lossless-interactive/theme-lifecycle-{red,green}.log`.
- `current_theme()` routes an uninitialized theme through the process-level uncaught handler with the TypeScript message (`Theme not initialized. Call initTheme() first.`); `try_current_theme()` exposes the error. `ThemeColor`/`ThemeBg` are enums, so `Unknown theme color` is unreachable (typed-API exclusion).
- Built-in themes are read without schema validation, exactly like `JSON.parse` in `getBuiltinThemes`.
- `getLanguageFromPath` keeps TypeScript's extension map semantics, including `Makefile` → `makefile` and `Dockerfile` → `dockerfile` (no-dot names are treated as extensions).
- Both highlighter catch boundaries include theme-formatter throws: direct highlight returns raw code; Markdown adapter returns mdCodeBlock-styled code. `syntax_formatter` resolves the live global theme lazily, matching the source proxy callbacks; sparse valid constructor palettes exercise actual error branches.

## Common-pin token reconciliation (2026-10-22)

Removed old-only `scrollbarThumb`, `searchMatchBg`, `searchMatchText` enums, schema keys, built-in asset entries and default-color mappings. Frozen `theme.ts` foreground/background token unions and assets contain none. Read-only trace across every `crates/**/src/**/*.rs` found no production consumer outside theme token conversion/default tables; no component rendering path required deletion or replacement. Removed the two old-only fullscreen-color tests and only those token requests from the differential. Other foreground/background assertions remain exact. Pre-removal differential RED was frozen `Unknown theme background color: scrollbarThumb` versus successful Rust rendering (`test-differential_theme-6183.log`).

### thinkingMax caller mapping

Common-pin `theme.ts:399–419` maps xhigh/max/ultra to `thinkingXhigh`. Rust's sole production `ThinkingMax` consumer was `Theme::get_thinking_border_color`; it now preserves that frozen mapping rather than dropping max/ultra rendering. Removed old-only token/schema/assets and the entire `with_theme_color_fallbacks` injection from creation/export. Built-in resolved colors now contain 51 entries, matching frozen.

Extended existing differential snapshots with complete styled borders for xhigh/max/ultra. RED `test-thinking-max-border-red.log` reproduced different max/ultra colors on dark built-in before implementation; existing missing-token case independently reproduced the injected token. No module-level exception or fallback added. The fixture still explicitly omits `thinkingMax` in its historical fallback-named case; it no longer requests an API absent from frozen.

## Gaps / exclusions

- Watcher lifecycle now has real-file source/native differential proof above; no watcher gap remains.
- `getThinkingBorderColor`'s `default` arm is unreachable (typed enum); `max`/`ultra` map to frozen `thinkingXhigh`.
- Detector RGB is full f64, including nonfinite values. Actual frozen OSC parser overflow reaches the built-in TUI query path; [terminal-colors proof](terminal-colors.md) supersedes the prior byte-channel restriction. `differential_theme_rgb` proves8 parser/direct-channel vectors and exact JS diagnostic text.

## Constructor and callback boundary reconciliation

`differential_theme_api` compares both color modes using actual source class instances:15 direct color vectors (fractional/negative/large/NaN/Infinity/-0, signed/partial hex, empty and errors), raw UTF-16 fg/bg text, ANSI getters, partial registration before a slash-name throw, last duplicate value and locale-equal insertion order, callback TypeError with lone surrogate and caught dark fallback, sparse-palette raw-vs-Markdown highlighter error returns. ColorValue is f64; signed hex channels never pass through u8. Source schema still validates loaded indices as integer0..255.

`setRegisteredThemes` clears first, inserts incrementally, skips absent/empty names and keeps insertion slots on replacement (IndexMap). No transactional rollback is invented. `setTheme` catches callback throws and uses the error message, not its string prefix. Source accepts signed/partial parseInt channel forms (e.g. #-1ff00); preserved as a DISCREPANCY, not repaired.

Theme RGB-to-256 gray rounding now uses shared `pi_js_compat::number::math_round`; `pi-js-compat/tests/math_round.rs` compares14 Node binary64 tie/negative-zero/nonfinite fixtures. Logs: `theme-api-red.log` missing f64 domain; `theme-api-behavior-red.log` actual source failures; `theme-api-green.log` complete GREEN; `math-round-{red,green}.log` shared helper proof. Artifact root remains `/tmp/pi-rust-repin-lossless-interactive`.

## Final discovery / adapter audit

`differential_theme_discovery` constructs real files and compares actual frozen API output: duplicate declared names under a.json/z.json, built-in/custom/registered precedence, invalid files/directories/non-json filtering, empty declared-name omission, raw surrogate name, absent/empty/valid registered sourcePath, and indexed extra color keys written after named keys. Native sorts raw directory names before shared Node decoding and enumerates color objects through `object_entries_lossless`; file serialization does not pre-sort the RED fixture.

RED logs `theme-discovery-red.log` (empty name), `theme-sourcepath-red.log` (empty sourcePath), `theme-enumeration-red.log` (indexed key order), `theme-adapters-red.log` (Markdown strikethrough wrongly required initialized theme). GREEN `theme-final-focused-green.log` covers complete updated API/discovery corpora. Style methods, Bash border and all adapter callbacks now execute against raw text and live theme swaps, not merely construction. `theme-existing-regressions.log`:19 passed +12 child-probe entries for existing source/native/error/controller suites; discovery also reran affected native theme cases8/8 in `theme-discovery-green.log`.

Whole-module row is done. Current check, focused Clippy, and differential proofs are recorded in [interactive-mode verification](interactive-mode.md#current-verification-after-master-ea2568ed7). `rust-code-analysis-cli` is unavailable; the changed Rust lines received a manual readability audit. No watcher or RGB numeric-domain gap remains.

## Native ThemeError values

`ThemeError` remains publicly re-exported from `theme`; its existing value/formatting block lives in `theme/error.rs` for independent actual-module proof. Every error text field is `JsString`; `message()->JsString` retains raw labels/messages/names. `Display` is a Node UTF8 diagnostic projection, not text authority. `SetThemeResult.error` is `Option<JsString>` and source error propagation uses `message()`.

`raw_theme_error` proves high/low/pair message assembly and explicit Display projection. Theme JSON/schema parsing and color/name input domains outside the error value remain unchanged; this proof must not be cited as complete raw Theme JSON acceptance.

## Q18 native UTF-16 integration (2026-10-22)

Theme file read errors receive the original native path before NodeFS error construction. This lane adds no scalar display or lookup path. No primary diagnostics at interactive6; runtime theme tests remain unexecuted.
