# Coding-agent keybindings

Source: current pin `e731bb033`, `coding-agent/src/core/keybindings.ts`, all 480 lines. Native: `crates/pi-coding-agent-data/src/core/keybindings.rs`. [Contract](../../specs/coding-agent-keybindings.md). The underlying registry is independently mapped in [TUI keybindings](keybindings.md).

## Whole-module map (2026-11-24; baseline audited 2026-10-25)

| Frozen surface / branch | Native mapping | Behavioral proof |
|---|---|---|
| `AppKeybindings`, `AppKeybinding`, `KEYBINDINGS`, type reexports | App catalog layered after the TUI definitions; existing native key/config types | Complete ordered exported definition/default/description differential; background and agent-slot units |
| Legacy table; `migrateKeybindingsConfig` renamed/unchanged/collision branches | `keybinding_name_migrations`, `migrate_keybindings_config` | Five concrete source migration fixtures; explicit namespaced value wins; values retained |
| `orderKeybindingsConfig` known order, extras, JS numeric enumeration | `order_keybindings_config`, native UTF-16 comparison and JS object enumeration | Exact source entries for known/unknown/alphabetic/numeric ids; existing raw app-keybinding corpus |
| `isRecord`, `toKeybindingsConfig`, `readKeybindingsFile` | Existing object/string/string-array filter; `node_read_error` and `JsonParseError::into_message` retain Node read/parse diagnostics | Four source load cases: legacy/mixed/malformed/missing file; exact native tests cover absent-file defaults, Unix directory-read text and malformed-JSON V8 text; focused keybindings module passes 5/5 |
| `KeybindingsManager.loadError`, `getError()` | Shared native load-error state and `get_error()` | Exact absent/read/parse/non-object messages; successful reload clears the error |
| Constructor, `create(agentDir)`, config path, `getEffectiveConfig` | Manager around the existing shared TUI authority; Node path join and config-dir authority | Full loaded effective-id/key order snapshots; file-loading units |
| `reload` with/without config path | Reload current file through the same TUI manager; no-path return; update the shared load-error state | Eight source/native snapshots: new override, conflicting legacy override, deletion, duplicate/empty overrides; user/effective/conflict/match results and final unchanged file bytes; filesystem-backed startup/reload warning regression passes 1/1 |
| Inherited matching/conflict/user/resolved behavior | Delegated to the mapped TUI authority | Reload snapshots plus underlying registry proofs; scalar/array JS key unions normalize to native key lists |

RED: `/tmp/repin-interactive-2-proof/keybindings-red.log` exposes the extra native `app.message.copy` id. Expanded RED `keybindings-definitions-red.log` compares the actual exported data, including every visible description. The port removes that old-only definition/action, the clipboard description suffix and the obsolete macOS fold/unfold ordering branch. Parent confirmed that old-only feature removal is the re-pin rule; `/copy` is unchanged. GREEN `keybindings-green.log` covers complete definitions, five migrations, four file loads and eight reload snapshots.

File formats are read-only here: migration returns the original values in frozen key order, and loading/reload does not write the input bytes. UTF-16 ids, keys, descriptions and config paths retain existing `JsString`/`JsValue` carriers through the actual filesystem boundary. Owned returned values and typed Rust shape exclusions follow project policy; no alternate path or compatibility table is added.

## Recorded exclusions

- Windows and macOS default-key branches are not executed on this host; they are literal ports of the
  `process.platform` conditionals.
- `getKeys`/`getConflicts` delegate to the already-ported TUI manager; this module adds no new conflict logic.

## Proof

- Focused manager: `cargo test -p pi-coding-agent --test suite_core_3 keybindings::` (5 passed).
- Frozen differential: `cargo test -p pi-coding-agent --test suite_core_2 differential_keybindings::` (2 passed), including Node-compatible invalid UTF-8 decoding and exact pin comparison.
- Interactive startup/reload: `cargo test -p pi-coding-agent-interactive --lib native_audit_keybindings_file_errors_show_on_startup_and_reload` (1 passed).
- Selector installation: `cargo test -p pi-coding-agent --test config_selector_cli loads_user_keybindings_from_agent_dir` (1 passed).
- Raw UTF-16 app bindings: `cargo test -p pi-coding-agent --test suite_core_4 raw_app_keybindings::` (1 passed).

## Native app registry and keybinding-file JSON

`app_keybindings`, combined definitions, migration/config ordering, registry IDs/keys/descriptions, stored file path and match/get lookups retain `JsString`; file JSON uses `JsObject`/`JsValue` and `parse_lossless`. Raw user key overrides are not discarded by serde scalar-string parsing. Source object ordering still uses JS array-index ordering and native UTF16 comparison for extra keys. Path encoding occurs only in `reload` immediately at the real filesystem call. `raw_app_keybindings` proves raw UTF-16 overrides. The standalone oracle imports the actual production module; its explicit `agentDir` avoids the ambient config-dir authority. Current coding-agent all-target Clippy passes.

## Q18 native UTF-16 integration (2026-10-22)

`KeybindingsManager::create` accepts `Option<&JsString>`; stored `config_path` remains native through reload. Only actual filesystem lookup/read encodes it. Node UTF-8 replacement is matched by the native byte decoder and covered by `differential_keybindings::invalid_utf8_bytes_decode_like_node_and_keep_overrides`.

## Baseline registry re-pin (2026-10-25)

Frozen default app keybindings omit app.message.copy; remove that extra native default. The loaded-config differential was RED on precisely that extra action ID. Explicit user mappings remain governed by the existing manager.

Gap: Windows suspend/paste defaults are not executed on this Linux host; prototype-inherited lookups remain a pathological runtime-oddity exclusion. No new proof matrix or carrier is introduced for them.

## Retained load errors (re-pin `258073c32`)

Source `KeybindingsManager.loadError` survives file read, JSON parse and non-object failures, and `getError()` exposes the latest result after startup or reload. Native `KeybindingsManager` retains that error across manager clones. `node_read_error` formats read failures and `JsonParseError::into_message` preserves the existing V8-compatible parser text; an absent file remains error-free. Defaults remain active after failure; a successful reload clears the error. Exact-message manager tests pass 5/5, including the absent-file default case, Node readFileSync directory error, V8 malformed-JSON message and exact non-object text. The filesystem-backed startup/reload test passes 1/1 and verifies defaults remain active, warnings appear at startup and reload, and a valid reload clears the error and applies `ctrl+y`.

## File decoding (compat re-audit 2026-10-26)

Source reads with `readFileSync(path, "utf-8")` (keybindings.ts:404-408); native reads bytes and decodes with U+FFFD replacement of invalid sequences (same rule as Node), so a stray Latin-1 byte no longer drops the file. RED/GREEN: `differential_keybindings::invalid_utf8_bytes_decode_like_node_and_keep_overrides` (/tmp/config-utf8-red*.log, /tmp/config-utf8-green.log).

## Re-pin e731bb033

VERIFIED (2026-11-26): source commits `efa171f6c`, `6e0c89456`, and `0e7dcee14` add `app.questions.toggleAll`, `refresh`, `new`, `listUp`, and `listDown` with exact defaults and descriptions. Rust exposes all five from `app_keybindings()`. The pinned `questions-tui.test.ts` and `questions-session-names.test.ts` pass 17/17; `keybindings_match_the_pinned_typescript_source` passes 2/2 against the full ordered pinned catalog, migration, load, and reload behavior (`/tmp/pi-rust-repin3/core-modes/keybindings-differential-final.log`). `suite_core_3 keybindings::` passes 5/5 (`/tmp/pi-rust-repin3/core-modes/keybindings-manager-final.log`), and touched-crate Clippy passes (`/tmp/pi-rust-repin3/core-modes/clippy-keybindings-final.log`). The pre-port RED remains recorded in `/tmp/pi-rust-repin3/core-session/keybindings-red.log`.
