# extensions/loader.ts → `core::extensions::loader`

Source: `packages/coding-agent/src/core/extensions/loader.ts` (758 lines at frozen `258073c32`).
Rust: `crates/pi-coding-agent-tools/src/core/extensions/loader.rs`.

Whole-module audit closed 2026-10-25 and revalidated against `258073c32` on 2026-11-25. Current proof: [extension API closure](../ext-api-repin-proof.md). Discovery, runtime defaults and API forwarding match the current pin; current named tests supersede historical pending notes.

Approved deviation: TypeScript module loading (`jiti`, virtual modules,
workspace aliases, factory cache) is not ported. Rust extensions are static
factories registered in `ExtensionRegistry`; discovery, enabled/disabled
filtering, load order, and diagnostics text follow the source.

## Symbols → Rust

| Source | Rust | Tests |
| --- | --- | --- |
| `VIRTUAL_MODULES`, `resolveAliasEntries`, `createAliases`, `getAliases` | not ported (module loading deviation) | — |
| `clearExtensionCache` | `clear_extension_cache` (no-op; no module cache) | compile-time |
| `createExtensionRuntime` | `create_extension_runtime` (re-exported from `extension_runtime`) | runner tests |
| `createExtensionAPI` | `ExtensionApi::new` + typed `on_*`/registration methods | differential |
| `loadExtensionModule`, `loadExtension` | `ExtensionRegistry::load_extension` + `load_extension_from_factory` | discovery tests |
| `captureFactoryRegistrations` | `FactoryRegistrationRollback::capture` | `failed_factory_rolls_back_flags_providers_and_event_listeners`, `failed_factory_releases_flag_name_ownership` |
| `createExtension` | `create_extension` (source/baseDir synthetic source info) | discovery tests |
| `loadExtensionFromFactory` | `load_extension_from_factory` | all runner tests |
| `loadExtensionsInternal`, `loadExtensions`, `loadExtensionsCached` | `load_extensions`, `load_extensions_cached` (identical for static factories) | discovery tests |
| `isExtensionFile` | `is_extension_file` | discovery tests |
| `resolveExtensionEntries` | `resolve_extension_entries` | `package_manifest_entries_keep_declared_order` |
| `discoverExtensionsInDir` | `discover_extensions_in_dir` | `discovers_direct_files_and_index_entries` |
| `discoverAndLoadExtensions` | `discover_extension_paths`, `ExtensionRegistry::discover_and_load_extensions`, free `discover_and_load_extensions` | discovery tests |
| — (resource-loader filtering) | `is_extension_path_disabled`, `is_extension_factory_disabled`, `inline_extension_name` | `disabled_extension_names_filter_paths_and_inline_ids` |
| — (static registry) | `ExtensionRegistry::{register, register_hidden, get, ids, load_registered}` | `registered_extensions_honor_hidden_and_disabled_ids` |

Diagnostics text preserved:

- `Extension does not export a valid factory function: {path}`
- `Failed to load extension: {message}`

## Re-pin 258073c32 audit (2026-11-25)

- `delegateToolApprovalsTo`, first-owner flag defaults, failed-factory registration rollback, per-extension `pi.events` error reporting, and `setSessionName(name, expectedRevision?)` results map to the existing native API/runtime. Focused native tests and the session-name/control-DB proofs cover these branches.
- `registerFlag` now rejects a default whose runtime type differs from the declared type before it mutates extension flags or runtime values. The error is exactly `Invalid default for flag "<name>": expected <type>, got <actual>`; a later valid factory can still own the name. Proof: `extensions.rs::repin_flag_defaults_must_match_the_declared_type`.
- `loadExtensionFromFactory` accepts a separate resolved path and shares rollback with filesystem-loaded factories. Native inline and path factories already use that boundary.
- `canonicalizePath(extensionPath)` is used only for jiti's module import. TypeScript execution remains the approved native-loader deviation; native `resolvedPath` retains the frozen logical path used by source metadata and approval-authority lookup.

## Relative-path audit (2026-10-25)

Whole frozen loader inspection found three ordinary path defects: configured paths and registry lookup used the process cwd instead of the supplied cwd; filesystem-loaded extensions kept the unresolved path as `resolvedPath`; absolute manifest entries were joined below the package instead of replacing it. These now follow frozen resolution and source metadata. Public discovery/loading returns `Result` and propagates path errors rather than panicking or using the unresolved input. Resource-loader and fixture callers propagate or unwrap this mechanically.

RED: actual frozen relative `entry.ts` loads successfully while native reports an invalid factory (`/tmp/ext-api2-loader-red.log`). New differential covers relative loading, source metadata, configured directory and absolute manifest resolution, plus invalid file-URL errors. GREEN in current `lossless_extension_loader` proof.

## Pre-bind action audit (2026-10-25)

Frozen runtime rejects requestResumeContinuation before binding, while native silently succeeded. Its callTool/callCommand/setModel rejections use the short `Extension runtime not initialized` message; native incorrectly used the long synchronous-action text. Actual frozen/native RED `/tmp/ext-api3-loader-unbound-red2.log` proves all four differences through the real API/runtime. The continuation callback now returns its existing public Result; core binding and six fixture action tables propagate this mechanically. Current focused proof is GREEN.

The Rust-native discovery surface is implemented; `core::resource_loader::DefaultResourceLoader` resolves factories through `ExtensionRegistry` keyed by resolved path or extension id.

## Gaps

- `clearExtensionCache` cannot invalidate a module cache that does not exist.
- `loadExtensionsCached` behaves exactly like `loadExtensions`.
- TypeScript execution remains unsupported; user paths may select registered native ports through [native user extension identity](../../specs/native-user-extensions.md). Bundled extensions use `load_registered` with ids such as `<first-party:goal>`. The pinned jiti realpath import is part of this deviation, not a native path-identity change.

## Native user identity (2026-10-25)

User-approved native identity lookup follows exact path registrations, reads the nearest package name within three directories, then uses the entry stem if there is no usable name. Native ids never auto-load. `native_identity_tests` covers package names, the search boundary, configured relative paths and source metadata, discovered stems, direct-path precedence, unreferenced factories, and the complete settings-packages → manifest-entry flow. `main_process::native_unknown_extension_keeps_frozen_diagnostic_and_exit_one` covers the unchanged process failure.

Proof ledger: pre-change native identity suite RED (4 failures, unchanged-error baseline passes); current suite GREEN (7/7), process diagnostic/exit GREEN (1/1). `cargo check -j3 --workspace --all-targets`, `cargo fmt --check`, `cargo clippy -j3 -p pi-coding-agent-tools --all-targets -- -D warnings` pass; source inventory passes (686 rows, 186679 lines). Readability audit of changed Rust found no outstanding issues. The package lookup helper is private; ports use existing `register_hidden` without a new public API.

## Discrepancies

- Corrected directory order: frozen Node readdir uses raw byte-name sorting. Native now sorts before decoding/filtering, preserving discovery/factory precedence. RED `/tmp/ext-api3-loader-order-red.log` compares ASCII, accented, BMP and astral filenames in their exact loaded order. Package-manager and theme discovery share this correction; rule locale ties retain the initial byte order. Parent approved the cross-lane package-manager helper change; no manifest workaround is used.

## Live registration identity (2026-10-20)

`Extension` is a cloneable handle to one `Arc<Mutex<ExtensionState>>`.
`load_extension_from_factory` returns that handle, not a cloned registry record.
API, loader metadata enrichment, runner, and session resource clones therefore
observe the same state. Mutex guards must not span callbacks or awaits.

| Registration | TS loader evidence | Live Rust reader / proof |
| --- | --- | --- |
| tools | `registerTool` mutates `extension.tools`, calls `runtime.refreshTools()` | runner `get_all_registered_tools` / `get_tool_definition`; `runtime_registration_from_command_is_visible_to_runner` |
| commands | `registerCommand` mutates `extension.commands` | runner command resolution; runtime registration test executes late command |
| flags | `registerFlag` mutates flags; default only if absent | runner `get_flags`, runtime flag values; runtime registration test |
| shortcuts | `registerShortcut` mutates shortcuts | runner `get_shortcuts`; runtime registration test |
| message / entry renderers | register methods mutate corresponding maps | runner renderer lookups; runtime registration test |
| event handlers | `on` appends to the same event list | all runner dispatch paths read callbacks from shared state without holding a guard during callbacks |
| approval reviewers / tool gates | registration appends to corresponding arrays | runner presence checks and dispatch read shared lists; existing gate/reviewer behavior tests |
| providers / native providers / unregister | delegates directly to shared runtime | no extension snapshot involved; queued/immediate provider tests unchanged |
| event bus subscriptions | delegates to shared event bus/runtime subscription tracking | no extension snapshot involved; existing event-bus tests |

Normal callback arrays use live index iteration (including append during dispatch),
matching JS `for...of`. `emitRuntimeMailbox` intentionally gathers callbacks before
dispatch, matching TS `flatMap` at runner.ts:1104–1106.
Tool activation policy remains in `AgentSession::refresh_tool_registry`: registration
immediately refreshes definitions; newly seen permitted names become active;
re-registering an inactive existing name does not reactivate it. Source:
agent-session.ts:5096–5196. No extra synchronization or notification path added.

## Q18 native UTF-16 continuation (2026-10-22)

Registry keys, IDs, paths, cwd, disabled-name candidates, source metadata, and
factory-load errors use `JsString`. Discovery joins decoded directory entry names
to the original native directory, rather than round-tripping the encoded path.
Only filesystem operations encode; timing labels stay native.

`lossless_extension_loader` covers unmatched-unit inline names, disabled path
identity, and distinct raw/replacement registry keys. RED compilation was blocked
by 1877 coding-library errors; behavior remains unexecuted. Diagnostic probe
`replacement-extensions-1` found two local issues, corrected after the probe.
No fresh frozen parity or runtime PASS claimed. Scalar command descriptions stay
with the UI/runner lane; shortcut keys use that lane's native KeyId.
