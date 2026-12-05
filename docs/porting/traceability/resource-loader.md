# resource-loader.ts → core::resource_loader

Frozen baseline `4f9e6f8a4`, 1191 lines; re-pin `258073c32`, 1228 lines. Native: `crates/pi-coding-agent-tools/src/core/resource_loader.rs`.
Common-pin whole-module audit closed 2026-10-25. The `258073c32` re-pin delta is audited below. VERIFIED: targeted re-pin tests pass. UNVERIFIED: the independent integration gate remains pending. Contract: [coding-agent resource-loader spec](../../specs/coding-agent-resource-loader.md). Current commands and prior results: [extension API proof](../ext-api-repin-proof.md). Re-pin scope behavior is tracked in [rules-scope](rules-scope.md).

## Exported contracts

| Frozen symbol | Native mapping | Observable proof |
| --- | --- | --- |
| ResourceCollision / ResourceDiagnostic | diagnostics reexports | conflict/collision assertions in `resource_loader` |
| ResourceExtensionPaths | ResourceExtensionPaths / ExtendedResourcePath | extend-resource paths, metadata and invalid-path differential |
| ResourceLoaderReloadOptions | ResolveProjectTrust callback | trust bootstrap behavioral cases |
| ResourceLoader | ResourceLoader trait | default/static getters, reload and extend tests |
| loadProjectContextFiles | load_project_context_files | actual frozen 8-tree context differential; regular-file candidates, silent missing paths, stat/read warnings, and pre-read global-memory exclusion are tracked in the re-pin audit below |
| loadRulesFilesFromDir / loadRulesFromDir | same snake-case functions | actual frozen rule differential; UTF-16 code-unit order, regular-file filtering, empty files, and broken-link/directory skip are tracked in the re-pin audit below |
| RulesScope | `core::rules_scope::RulesScope` | shared/Main/SubAgent/Supervisor selection and trusted-project rules; [scope trace](rules-scope.md) |
| DefaultResourceLoaderOptions / DefaultResourceLoader | same names | constructor boundary and prior common-pin resource-loader behavioral tests; current re-pin proof is listed below |
| InlineExtension | native factory/name representation | factory failures, disabled inline IDs, conflict and trust tests |

## Re-pin delta audit (`4f9e6f8a4` → `258073c32`)

| Source behavior change | Rust mapping | Evidence |
| --- | --- | --- |
| Context candidates are statted and only regular files are read; ENOENT/ENOTDIR stay silent, other stat/read/realpath errors warn. | `load_context_files_from_dir`, `read_context_file` | `startup_skips_directory_context_candidates_without_warning` and `startup_warns_when_context_candidate_stat_is_denied` added. |
| A project memory path that canonicalizes to global memory is skipped before reading. | `append_project_context_files` | `startup_does_not_read_global_memory_through_a_project_symlink` added; existing context fixtures assert output and ordering. |
| Rule discovery filters `.md` entries to regular files and sorts by JavaScript UTF-16 code units instead of locale collation. | `read_rule_file_names` | `rule_files_use_code_unit_order_and_skip_non_files` covers a file symlink, directory, dangling symlink, and self-referential symlink. |
| Rules use `RULES_SCOPE_DIRECTORIES` for global and trusted-project scope directories. | `load_rule_scope_files` | Existing shared/Main/SubAgent/Supervisor fixtures. |
| Resolved package metadata remains on loader state for later `extendResources` updates. | `ResourceLoaderState::resource_metadata_by_path` | Existing `extend_resources_loads_skills_and_prompts_with_metadata` behavior. |
| Package paths named `pi-claude-bridge` are filtered only when an explicit `<first-party:claude-bridge>` inline factory is active. Native activation retains the first filtered resolved entry for SDK discovery. | `filter_bundled_bridge_package_paths` and `load_extension_factories` in both normal and project-trust loading | `bundled_claude_bridge_filters_package_and_direct_paths_in_both_load_phases` asserts deduplication and the resolved entry. `startup_claude_bridge_discovers_sdk_executable_from_installed_package` proves offline SDK launch from the user's package. Without the first-party inline path, configured package paths continue to select the hidden native port (`native_settings_packages_resolve_manifest_entries_to_native_identity`). |
| Final extension order reapplies first-party flag defaults after pre-trust loading. | `load_final_extension_set` | Existing `final_extension_order_reapplies_project_flag_defaults_after_pre_trust_load` behavior. |
| Prompt-template load warnings precede prompt-name collision diagnostics. | `update_prompts_from_paths` | `prompt_load_warnings_precede_collision_diagnostics` added. |
| Append-prompt discovery is called once when no explicit source is set. | `load_system_prompts_into` | One discovery call is visible in the native control flow; this is a behavior-preserving read-count fix, not a separate output contract. |
| Imports, the `RulesScope` type move, and option-comment edits do not change runtime behavior. | N/A | Source-diff audit. |

## Current re-pin proof (`258073c32`)

- VERIFIED (prior proof): `cargo test -p pi-coding-agent --test suite_core_4 resource_loader::` passed 32/32; log: `/tmp/pi-rust-repin2/session-rt5/resource-loader-suite-core-4.log`.
- VERIFIED (prior proof): `cargo test -p pi-coding-agent-tools --lib native_identity_tests::native_settings_packages_resolve_manifest_entries_to_native_identity` passed 1/1; log: `/tmp/pi-rust-repin2/session-rt5/native-bridge-identity-targeted.log`.

## e731bb033 re-pin delta (2026-11-26)

| Source change | Rust mapping | Proof / remaining work |
|---|---|---|
| `createReloadableEventBus` tracks listeners added through the loader by generation; `reload` removes the prior extension set after the new set loads. | `ReloadableEventBus`, `create_reloadable_event_bus`, and `DefaultResourceLoader::reload_with`. | VERIFIED: `suite_core_2 event_bus::` 12/12 and `suite_core_4 resource_loader::` 35/35. Logs: `/tmp/pi-rust-repin3/core-modes/event_bus-reload-9999d33b6.log`, `/tmp/pi-rust-repin3/core-modes/resource_loader-reload-9999d33b6.log`. The real loader history checks two reloads, one delivery to the current extension, and survival of the direct host listener. |
| `loadRulesFilesFromDir` checks `existsSync` before `stat`; this skips dangling and self-referential symlinks. | `read_rule_file_names` calls `Path::exists` before `fs::metadata`, then keeps the existing stat-error behavior for races and other errors. | VERIFIED: `rule_files_use_code_unit_order_and_skip_non_files` now includes dangling and self-referential symlinks; the loader returns only the valid rules. The complete `suite_core_4 resource_loader::` target passes 35/35; log: `/tmp/pi-rust-repin3/core-modes/resource-loader-loop-0e6f62f2b.log`. |

Current Clippy, source inventory, and parent integration gate remain pending. `rust-code-analysis-cli` is unavailable; manual review of the changed Rust found a simple existence guard, simple generation ownership, and no warning suppressions.

## Branch audit

| Frozen branch / private methods | Native mapping | Proof |
| --- | --- | --- |
| resolvePromptInput: absent/literal/file/read failure | resolve_prompt_input | literal/file tests; exact stderr FORCE_COLOR=0/1 differential |
| loadContextFilesFromDir / loadInstructionContextFilesFromDirs | same snake-case helpers | AGENTS family suppresses CLAUDE family globally; all uppercase/local variants; directory candidates are ignored; missing candidates stay silent and other filesystem errors warn; no override-file branch |
| appendUniqueContextFiles / listAncestorDirs | same helpers | realpath dedupe, root-to-leaf order and memory symlink fixtures |
| global memory exclusion | `append_project_context_files` | canonical-path check before read, including project-memory symlinks to global memory |
| constructor normalization and dependency creation | fallible new | eight frozen/native constructor/caller identity cases; owning constructor proof linked below |
| getters | ResourceLoader trait methods | empty state, successful reload, retained partial state, native text tests |
| extendResources / normalizeExtensionPaths / mergePaths | extend_resources and helpers | metadata normalization, reentrant getters, canonical first-wins merge and path errors |
| loadProjectTrustExtensions / loadCurrentExtensionSet | same snake-case methods | forced-untrusted bootstrap, CLI/noExtensions and inline factory tests |
| reload package/CLI paths and enabled metadata | resolve_resource_sets | project-first collisions, no-resource switches and explicit additional paths |
| loadFinalExtensionSet / resolveExtensionLoadPath / filterBundledBridgePackagePaths | same snake-case methods | pre-trust runtime reuse, failure-path reconciliation, disabled inline filtering, and exact bundled-bridge package filtering |
| applyExtensionSourceInfo / findSourceInfoForPath / getDefaultSourceInfoForPath / isUnderPath | same helpers | package/extension prefix metadata, synthetic paths and ordinary local roots |
| mapSkillPath | map_skill_path | auto/package SKILL.md selection and explicit skill fixtures |
| updateSkillsFromPaths / updatePromptsFromPaths | same snake-case methods | overrides, source metadata, retained stage publication, and prompt-load warning diagnostics before collision diagnostics |
| updateThemesFromPaths | same method | valid additional-theme default source metadata differential; package/extension/existing/default precedence |
| loadThemes / loadThemesFromDir / loadThemeFromFile | same methods | file/directory/symlink theme discovery, warning/collision paths and overridden themes |
| dedupePrompts / dedupeThemes | same helpers | first-wins names and exact collision diagnostics |
| getDisabledExtensionNames / isExtensionPathDisabled / filterDisabledExtensionPaths / isExtensionFactoryDisabled | shared loader helpers plus resource-root resolution | trimmed IDs, basename/path/native-unit identity and disabled factories |
| loadExtensionFactories | same method | inline numbering, native Error messages and frozen non-Error fallback differential |
| detectExtensionConflicts / addExtensionConflictDiagnostics | same helpers | exact Tool/Flag diagnostics; keep both loaded |
| rule scope/trust selection | load_rules_into | shared and scoped directories from `RULES_SCOPE_DIRECTORIES`; untrusted/trusted project rules; 32 focused resource-loader tests pass |
| discoverSystemPromptFile / discoverAppendSystemPromptFile | same helpers | trusted project precedence, global defaults and explicit literal/file sources |
| system/append prompt overrides | load_system_prompts_into | actual frozen two-reload publication differential |

## Corrected discrepancies

The successor audit reproduced the remaining realistic defects before code changes:

- Append prompt callbacks saw the previous system prompt. RED `/tmp/ext-api3-resource-prompt-red.log`; publish the existing state before append source/override processing, with no callback under a lock.
- Direct additional themes had no default source metadata. RED `/tmp/ext-api3-resource-theme-red.log`; preserve source precedence and fill the missing local default branch.
- Theme traversal used filesystem order instead of Node readdir's raw-byte name order; the earlier theme-order proof remains applicable. The `258073c32` source separately changes rule filenames from locale collation to JavaScript code-unit order, now asserted by `rule_files_use_code_unit_order_and_skip_non_files`. The real trust-bootstrap differential also proves single loading of successful and failed pre-trust factories; its package-manager helper correction is parent-approved.

The common-pin closure previously rechecked extension/skill/prompt/theme/context stage publication, rule-read failure retention, extend-resource reentrancy, path/metadata errors, warning text, directory candidates, and removed old-only prompt/context behavior. Those results remain historical evidence; they do not verify the current re-pin tests.

Prior common-pin results for `lossless_resource_loader`, the resource-loader behavior suite, and frozen rule/context parents remain in the closure proof. Current re-pin targeted results are listed above; the independent integration gate remains pending.

## Representation and gaps

- Rust-native extensions and static factory registration replace jiti loading/caching, as approved in AGENTS.md. The bundled filter is keyed to an explicit `<first-party:claude-bridge>` inline path; the registered `<native:pi-claude-bridge>` identity remains a path-selected native port and does not activate that filter by itself. Getters return owned snapshots; live extension handles remain shared where frozen consumers require them.
- Typed native Skill/PromptTemplate values always carry source info; erased JS optional/union aliases need no additional native carrier.
- Gap: adversarial shapes, exceptional filesystem failures/races, runtime oddities and numeric extremes are outside the current parity bar; ordinary read/path diagnostics remain exact.

Constructor error identity contract: [spec](../../specs/resource-loader-constructor-errors.md). Existing constructor proof is `/tmp/pi-rust-repin-lossless-interactive/resource-loader-constructor-proof-ledger.md`; this closure does not rerun the fault-injection matrix.

Bug hunt 2026-11-29: an unreadable theme directory reports the Node `readdirSync` error (`EACCES: permission denied, scandir ...`). Proof: `unreadable_theme_directory_reports_the_node_scandir_error`.
Discrepancy (SHARED-TS, not ported) 2026-11-29: an inline factory enabled only by the trusted project settings is not loaded by the final trust pass (only filtered); TS behaves the same.
