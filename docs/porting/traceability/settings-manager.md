# settings-manager.ts

## Legacy renderer key persistence (2026-10-22)

Frozen settings-manager has no tuiMode/fullscreen known API. Removed typed getters/setters/enums for tuiMode, fullscreenExitOutput and fullscreenScrollbar; no migration strips or rewrites those keys. `differential_settings_manager::legacy_tui_mode_keys_remain_unknown_settings_on_load_and_save` compares complete scoped/effective settings and persisted files against frozen before flush, after unrelated theme save, after external edits/reload and after another save. It includes string, object, number, null and array legacy values. Before deletion this differential passed, proving ordinary unknown-field preservation already matches frozen; no persistence code change was needed. File fixtures are isolated; no user settings changed.
 traceability

## Q18 profile-key input

`get_agent_profile` accepts `&JsString`, trims native units and queries the configured native key; built-in profile selection alone compares scalar literals. After the source-backed public spawn regressions executed RED, the getter now returns `Option<JsValue>` and clones configured JSON directly; it no longer deserializes/drops the whole profile. Callers project only accessed fields. Built-in defaults serialize to that same native representation, without a parallel typed configured-profile authority. Frozen getter itself only clones configured/default values (lines 509–516), so malformed settings are not blanket-rejected; only errors at fields actually accessed may propagate. The two actual in-crate REDs cover numeric-model failure and preservation of Fresh context with unrelated malformed tools; both pass at `4636282b` (`agents-core-drift-incrate-green.log`). This is bounded profile behavior, not whole settings parity.

Frozen source: `e731bb033bb709a44d51aba6241411ad1123424e`, `packages/coding-agent/src/core/settings-manager.ts`.
Rust: `crates/pi-coding-agent-settings/src/core/settings_manager.rs`. Governing [contract](../../specs/settings-manager.md); [token-threshold helper](compaction-threshold.md).

## Historical Mermaid settings

The explicitly authorized historical `532f7d12` setting restores `markdown.mermaid` and the `MermaidRenderingMode` getter/setter. The focused manager tests cover defaults, project overrides, invalid values and nested sibling preservation. `historical_mermaid_settings_are_bidirectionally_compatible` uses the historical TypeScript manager to write a file read by Rust, then reads the Rust update in TypeScript; both persisted objects are checked exactly.

## Re-pin removal — `9801cac58`

The pinned TypeScript manager has no reminder delivery-session accessor. Rust removed `get_reminders_delivery_session_id` and its feature-specific unit/differential assertions. Unknown settings remain lossless generic data; the bidirectional fixture uses an ordinary `futureField` to test nested preservation. The current-pin row closure is recorded below.

## Current status

**Done at the user-observable parity bar (2026-10-25).** Successor whole-module audit covers file/memory storage, migrations, scoped clone/merge/read/write/error queues, all getters/setters and shared drain. Existing five frozen differential tests pass at parent `3672fd002` (`/tmp/settings-models-settings-differential.log`), including exact file text, stale/concurrent writers, reciprocal TS/Rust writes and queued ordering. Successful persistence algorithms and serialization remain unchanged by the successor error-only fixes. Native error REDs reproduce directory-as-settings reads during construction and queued persistence and invalid timeout text. The corrections use Node read/open errors and JS String conversion. Historical phase notes below describe earlier checkpoints, not remaining blockers. Consumers have separate coverage rows.

Re-pin correction: current frozen `deepMergeSettings` merges nested plain objects recursively; the earlier one-level discrepancy no longer applies.

Gap: adversarial/wrong-typed JSON, numeric extremes, unsupported OS/runtime fault shapes and other scheduling races follow the repository parity bar; the absent-file creation race is directly tested below. Existing lossless carriers remain intact.

## Re-pin 258073c32 closure (2026-11-25)

Whole-module deltas were audited against the pinned module and changed source tests. Rust preserves the recursive global/project/override layers across reload and save; runtime overrides stay out of persistence. Approval preset selection honors higher-scope policy, sandbox getters honor runtime overrides, warning updates persist only supplied children, and non-object settings create scoped load errors. `FileSettingsStorage::with_lock` now rereads the file under lock when a writer creates it after the initial absent-file read.

Behavior proof: `repinned_settings_merge_recursively_and_keep_runtime_overrides`, the three-case `higher_scope_approval_policy_replaces_a_conflicting_preset`, `non_object_settings_files_report_errors_for_both_scopes`, and `file_settings_storage_reloads_a_file_created_before_lock_acquisition`; actual loader integration `sdk_settings_overrides_survive_resource_reload_and_unrelated_save`; five `differential_settings_manager` source comparisons. Focused tests, Clippy, formatting, and inventory are recorded in the lane ledger. No new dependencies or user settings were used.
The common-pin cache/selector deletion removed get/set_show_cache_miss_notices; historical Mermaid mode APIs were later restored as described above. [Removal classification](cache-stats.md). PackageFilter.autoload was removed in the successor persistence correction; any legacy JSON key remains ordinary unknown data.

## Re-pin e731bb033 closure (2026-11-26)

VERIFIED (2026-11-26): the module diff from `258073c32` to `e731bb033` contains two source commits: `214cb8e9c` changes `getConfiguredSandboxProfile` to return `full-access` when no profile is configured; `dabd4a961` reports the removed `compaction.thresholdPercent` key on project-trust changes and reload. `getSandboxProfile` retains its `workspace-write` fallback. Rust now uses `FullAccess` for the configured-profile default and `load_errors_for_scope` for initial load, trusted-project load, and reload. The helper preserves per-scope source order: load failure, then removed-key diagnostic; constructor and reload process global before project. Failed reloads still keep the last good settings.

VERIFIED (2026-11-26): the changed source tests are `packages/coding-agent/test/approval-selector.test.ts` and `packages/coding-agent/test/compaction-threshold-tokens.test.ts`. The first adds the unset-profile Full Access assertion; it also contains neighboring selector changes for refused project saves and the `Workspace Write` label, which are outside this module's source delta. The second adds the trust/reload removed-key error case. Both files pass together: 27/27 tests.

VERIFIED (2026-11-26): RED differentials captured all three mismatches before the fix (`/tmp/pi-rust-repin3/core-modes/settings-manager-default-sandbox-red.log`, `settings-manager-threshold-red.log`, `settings-manager-load-order-red.log`). Current proof passes: `differential_settings_manager` 7/7 (`settings-manager-differential-green.log`), native `settings_manager` 41/41 (`settings-manager-native-final.log`), and touched-crate Clippy for `pi-coding-agent-settings` and `pi-coding-agent` (`settings-manager-clippy.log`). Native test `removed_compaction_percentage_is_reported_when_trusted_and_on_reload` checks exact messages and scope order. `rust-code-analysis-cli` is unavailable; manual review of changed Rust lines found no readability issues.

## Re-pin 0da55c1d3 — server.allowRemoteExecution

The pinned `Settings.server` type adds optional `allowRemoteExecution`. Rust `Settings` is the existing ordered lossless `JsObject`, so no settings schema or persistence change is required. `server_daemon::load_server_settings` reads literal `false` and defaults all other values to true. The bidirectional native/frozen process test `server_remote::server_allow_remote_execution_refusal_interoperates_in_both_directions` proves the persisted setting controls the remote refusal while local and normal remote sessions remain available. No settings file outside private test fixtures is read or changed.

## Common-pin lock staleness — `0da55c1d3`

`FileSettingsStorage` passes `realpath: false` and inherits the [10-second stale window](lockfile.md#common-pin-defaults--0da55c1d3). Like `settings-manager.ts:242–258`, it makes at most ten sync attempts with a 20 ms delay between `ELOCKED` failures. `settings_manager::four_second_settings_lock_blocks_global_save` fails with no error on the old default. With the corrected default, it asserts the exact global `Lock file is already being held` error, unchanged settings bytes, and unchanged lock mtime.

## Exported types / lifecycle

| Frozen export | Literal Rust representation | Proof / explicit boundary |
| --- | --- | --- |
| `Settings` | ordered lossless `JsObject` (`Settings`) | every snapshot; unknown root/nested and relay preserved by bidirectional fixture |
| `CompactionSettings`, `BranchSummarySettings`, `RetrySettings`, `ProviderRetrySettings` | matching option-bearing structs; required effective view structs | leaf getters/views; defaults and numeric validation differential |
| `TerminalSettings`, `ImageSettings`, `ThinkingBudgetsSettings`, `WarningSettings` | matching option-bearing structs | snapshots and numeric/media setters |
| `MarkdownSettings` | struct with codeBlockIndent and historical mermaid mode | code indent and restored historical renderer setting observed |
| `AgentProfileThinkingLevel`, `AgentProfileSettings` | corresponding Rust enum/struct; native context enum | default profiles, project agent object replacement, null fallback |
| `PermissionRulesSettings` | raw `Settings["permissionRules"]` object, not a separate Rust named type | concrete allow-map overlay assertions |
| `DefaultProjectTrust`, `TransportSetting` | native trust enum and `pi_ai::types::Transport` | trust/scoped read/write and transport migrations |
| `PackageSource` | native enum/name/filter struct | known resource arrays; original property order and unknown keys retained by ModelProperties |
| `SettingsScope`, `SettingsManagerCreateOptions`, `SettingsError` | native enum/options/error record | scope observations, trusted/untrusted reads and drained error scopes |
| `SettingsStorage`, `FileSettingsStorage`, `InMemorySettingsStorage` | native trait, file and memory backends | isolated file tests plus native in-memory/from-storage tests; lock retry policy source-inspected, not new timing proof |
| `SettingsManager.create/fromStorage/inMemory` | corresponding native constructors | file and memory tests |
| `reload`, `applyOverrides`, `flush`, `drainErrors` | corresponding native methods | differential reload/error recovery, overrides, post-flush files; FIFO queued snapshot, same-turn setter/external-write ordering regression |

## Getter/setter observations

All 70 frozen getters/is methods are observed in `snapshot`; all 53 setters have oracle dispatch. Scalar leaf getters are observed separately even when a composite getter errors. Scenarios exercise source setters; analytics-generated UUID is covered natively rather than equating random UUID bytes across runtimes. Fixture-only producer writes are explicitly separate from product setters.

| Frozen method | Rust method | Behavioral observation |
| --- | --- | --- |
| `getGlobalSettings` | `get_global_settings` | effective getter snapshot |
| `getProjectSettings` | `get_project_settings` | effective getter snapshot |
| `getMergedSettings` | `get_merged_settings` | effective getter snapshot |
| `getAgentProfile` | `get_agent_profile` | effective getter snapshot |
| `getPermissionPromptTool` | `get_permission_prompt_tool` | effective getter snapshot |
| `getSupervisorModel` | `get_supervisor_model` | merged settings snapshot and isolated override test |
| `getApprovalPolicy` | `get_approval_policy` | effective getter snapshot |
| `getApprovalPreset` | `get_approval_preset` | effective getter snapshot |
| `setApprovalPolicy` | `set_approval_policy` | API mutation then effective snapshot and persisted file comparison |
| `setApprovalPreset` | `set_approval_preset` | API mutation then effective snapshot and persisted file comparison |
| `getSandboxProfile` | `get_sandbox_profile` | effective getter snapshot; unset default is Workspace Write |
| `getConfiguredSandboxProfile` | `get_configured_sandbox_profile` | effective getter snapshot; unset default is Full Access |
| `getExplicitSandboxProfile` | `get_explicit_sandbox_profile` | effective getter snapshot |
| `getSessionSandboxProfile` | `get_session_sandbox_profile` | effective getter snapshot |
| `setSessionSandboxProfile` | `set_session_sandbox_profile` | API mutation then effective snapshot and persisted file comparison |
| `setSandboxProfile` | `set_sandbox_profile` | API mutation then effective snapshot and persisted file comparison |
| `isProjectTrusted` | `is_project_trusted` | effective getter snapshot |
| `setProjectTrusted` | `set_project_trusted` | API mutation then effective snapshot and persisted file comparison |
| `getLastChangelogVersion` | `get_last_changelog_version` | effective getter snapshot |
| `setLastChangelogVersion` | `set_last_changelog_version` | API mutation then effective snapshot and persisted file comparison |
| `getSessionDir` | `get_session_dir` | effective getter snapshot |
| `getDefaultProvider` | `get_default_provider` | effective getter snapshot |
| `getDefaultModel` | `get_default_model` | effective getter snapshot |
| `setDefaultProvider` | `set_default_provider` | API mutation then effective snapshot and persisted file comparison |
| `setDefaultModel` | `set_default_model` | API mutation then effective snapshot and persisted file comparison |
| `setDefaultModelAndProvider` | `set_default_model_and_provider` | API mutation then effective snapshot and persisted file comparison |
| `getSteeringMode` | `get_steering_mode` | effective getter snapshot |
| `setSteeringMode` | `set_steering_mode` | API mutation then effective snapshot and persisted file comparison |
| `getFollowUpMode` | `get_follow_up_mode` | effective getter snapshot |
| `setFollowUpMode` | `set_follow_up_mode` | API mutation then effective snapshot and persisted file comparison |
| `getThemeSetting` | `get_theme_setting` | effective getter snapshot |
| `getTheme` | `get_theme` | effective getter snapshot |
| `setTheme` | `set_theme` | API mutation then effective snapshot and persisted file comparison |
| `getDefaultThinkingLevel` | `get_default_thinking_level` | effective getter snapshot |
| `setDefaultThinkingLevel` | `set_default_thinking_level` | API mutation then effective snapshot and persisted file comparison |
| `getTransport` | `get_transport` | effective getter snapshot |
| `setTransport` | `set_transport` | API mutation then effective snapshot and persisted file comparison |
| `getCompactionEnabled` | `get_compaction_enabled` | effective getter snapshot |
| `getIdleCompactionEnabled` | `get_idle_compaction_enabled` | effective getter snapshot |
| `setCompactionEnabled` | `set_compaction_enabled` | API mutation then effective snapshot and persisted file comparison |
| `getCompactionReserveTokens` | `get_compaction_reserve_tokens` | effective getter snapshot |
| `getCompactionSettings` | `get_compaction_settings` | token threshold and message-count defaults; helper differential |

| `getBranchSummarySettings` | `get_branch_summary_settings` | effective getter snapshot |
| `getBranchSummarySkipPrompt` | `get_branch_summary_skip_prompt` | effective getter snapshot |
| `getRetryEnabled` | `get_retry_enabled` | effective getter snapshot |
| `setRetryEnabled` | `set_retry_enabled` | API mutation then effective snapshot and persisted file comparison |
| `getRetrySettings` | `get_retry_settings` | effective getter snapshot |
| `getHttpIdleTimeoutMs` | `get_http_idle_timeout_ms` | effective getter snapshot |
| `setHttpIdleTimeoutMs` | `set_http_idle_timeout_ms` | API mutation then effective snapshot and persisted file comparison |
| `getProviderRetrySettings` | `get_provider_retry_settings` | effective getter snapshot |
| `getWebSocketConnectTimeoutMs` | `get_websocket_connect_timeout_ms` | effective getter snapshot |
| `getHideThinkingBlock` | `get_hide_thinking_block` | effective getter snapshot |
| `getHideToolOutput` | `get_hide_tool_output` | effective getter snapshot |
| `setHideToolOutput` | `set_hide_tool_output` | API mutation then effective snapshot and persisted file comparison |
| `getHideCoordinationMessages` | `get_hide_coordination_messages` | effective getter snapshot |
| `setHideCoordinationMessages` | `set_hide_coordination_messages` | API mutation then effective snapshot and persisted file comparison |
| `getExternalEditorCommand` | `get_external_editor_command` | effective getter snapshot |
| `setHideThinkingBlock` | `set_hide_thinking_block` | API mutation then effective snapshot and persisted file comparison |
| `getShellPath` | `get_shell_path` | effective getter snapshot |
| `setShellPath` | `set_shell_path` | API mutation then effective snapshot and persisted file comparison |
| `getQuietStartup` | `get_quiet_startup` | effective getter snapshot |
| `setQuietStartup` | `set_quiet_startup` | API mutation then effective snapshot and persisted file comparison |
| `getDefaultProjectTrust` | `get_default_project_trust` | effective getter snapshot |
| `setDefaultProjectTrust` | `set_default_project_trust` | API mutation then effective snapshot and persisted file comparison |
| `getShellCommandPrefix` | `get_shell_command_prefix` | effective getter snapshot |
| `setShellCommandPrefix` | `set_shell_command_prefix` | API mutation then effective snapshot and persisted file comparison |
| `getNpmCommand` | `get_npm_command` | effective getter snapshot |
| `setNpmCommand` | `set_npm_command` | API mutation then effective snapshot and persisted file comparison |
| `getCollapseChangelog` | `get_collapse_changelog` | effective getter snapshot |
| `setCollapseChangelog` | `set_collapse_changelog` | API mutation then effective snapshot and persisted file comparison |
| `getEnableInstallTelemetry` | `get_enable_install_telemetry` | effective getter snapshot |
| `setEnableInstallTelemetry` | `set_enable_install_telemetry` | API mutation then effective snapshot and persisted file comparison |
| `getEnableAnalytics` | `get_enable_analytics` | effective getter snapshot |
| `getTrackingId` | `get_tracking_id` | effective getter snapshot |
| `setEnableAnalytics` | `set_enable_analytics` | API mutation then effective snapshot and persisted file comparison |
| `getPackages` | `get_packages` | effective getter snapshot |
| `setPackages` | `set_packages` | API mutation then effective snapshot and persisted file comparison |
| `setProjectPackages` | `set_project_packages` | API mutation then effective snapshot and persisted file comparison |
| `getExtensionPaths` | `get_extension_paths` | effective getter snapshot |
| `getDisabledExtensions` | `get_disabled_extensions` | effective getter snapshot |
| `setExtensionPaths` | `set_extension_paths` | API mutation then effective snapshot and persisted file comparison |
| `setProjectExtensionPaths` | `set_project_extension_paths` | API mutation then effective snapshot and persisted file comparison |
| `getSkillPaths` | `get_skill_paths` | effective getter snapshot |
| `setSkillPaths` | `set_skill_paths` | API mutation then effective snapshot and persisted file comparison |
| `setProjectSkillPaths` | `set_project_skill_paths` | API mutation then effective snapshot and persisted file comparison |
| `getPromptTemplatePaths` | `get_prompt_template_paths` | effective getter snapshot |
| `setPromptTemplatePaths` | `set_prompt_template_paths` | API mutation then effective snapshot and persisted file comparison |
| `setProjectPromptTemplatePaths` | `set_project_prompt_template_paths` | API mutation then effective snapshot and persisted file comparison |
| `getThemePaths` | `get_theme_paths` | effective getter snapshot |
| `setThemePaths` | `set_theme_paths` | API mutation then effective snapshot and persisted file comparison |
| `setProjectThemePaths` | `set_project_theme_paths` | API mutation then effective snapshot and persisted file comparison |
| `getEnableSkillCommands` | `get_enable_skill_commands` | effective getter snapshot |
| `setEnableSkillCommands` | `set_enable_skill_commands` | API mutation then effective snapshot and persisted file comparison |
| `getThinkingBudgets` | `get_thinking_budgets` | effective getter snapshot |
| `getShowImages` | `get_show_images` | effective getter snapshot |
| `setShowImages` | `set_show_images` | API mutation then effective snapshot and persisted file comparison |
| `getImageWidthCells` | `get_image_width_cells` | effective getter snapshot |
| `setImageWidthCells` | `set_image_width_cells` | API mutation then effective snapshot and persisted file comparison |
| `getClearOnShrink` | `get_clear_on_shrink` | effective getter snapshot |
| `setClearOnShrink` | `set_clear_on_shrink` | API mutation then effective snapshot and persisted file comparison |
| `getShowTerminalProgress` | `get_show_terminal_progress` | effective getter snapshot |
| `setShowTerminalProgress` | `set_show_terminal_progress` | API mutation then effective snapshot and persisted file comparison |
| `getImageAutoResize` | `get_image_auto_resize` | effective getter snapshot |
| `setImageAutoResize` | `set_image_auto_resize` | API mutation then effective snapshot and persisted file comparison |
| `getBlockImages` | `get_block_images` | effective getter snapshot |
| `setBlockImages` | `set_block_images` | API mutation then effective snapshot and persisted file comparison |
| `getEnabledModels` | `get_enabled_models` | effective getter snapshot |
| `setEnabledModels` | `set_enabled_models` | API mutation then effective snapshot and persisted file comparison |
| `getDoubleEscapeAction` | `get_double_escape_action` | effective getter snapshot |
| `setDoubleEscapeAction` | `set_double_escape_action` | API mutation then effective snapshot and persisted file comparison |
| `getTreeFilterMode` | `get_tree_filter_mode` | effective getter snapshot |
| `setTreeFilterMode` | `set_tree_filter_mode` | API mutation then effective snapshot and persisted file comparison |
| `getShowHardwareCursor` | `get_show_hardware_cursor` | effective getter snapshot |
| `setShowHardwareCursor` | `set_show_hardware_cursor` | API mutation then effective snapshot and persisted file comparison |
| `getEditorPaddingX` | `get_editor_padding_x` | effective getter snapshot |
| `setEditorPaddingX` | `set_editor_padding_x` | API mutation then effective snapshot and persisted file comparison |
| `getOutputPad` | `get_output_pad` | effective getter snapshot |
| `setOutputPad` | `set_output_pad` | API mutation then effective snapshot and persisted file comparison |
| `getAutocompleteMaxVisible` | `get_autocomplete_max_visible` | effective getter snapshot |
| `setAutocompleteMaxVisible` | `set_autocomplete_max_visible` | API mutation then effective snapshot and persisted file comparison |
| `getCodeBlockIndent` | `get_code_block_indent` | effective getter snapshot |
| `getWarnings` | `get_warnings` | effective getter snapshot |
| `setWarnings` | `set_warnings` | API mutation then effective snapshot and persisted file comparison |

## Branch matrix

| Contract | Test / exact evidence | Remaining boundary |
| --- | --- | --- |
| Recursive object overlay | `repinned_settings_merge_recursively_and_keep_runtime_overrides`; differential `recursive-overrides-survive-reload-and-save` | nested global/project/runtime values retain all children; arrays and null still replace |
| agents/retry.provider/permissionRules.allow | global/project concrete grandchildren; arrays/null/session overrides | invalid non-object JS runtime values outside declared types not universally modeled |
| Unknown properties + competing writes | `settings_manager_bidirectional_stale_writers_preserve_unknown_fields`: persistent TS/Rust managers, raw producer, both directions; overlapping process writes to distinct terminal children | after-flush observations do not prove automatic native event-loop drain |
| Unchanged migrations | differential `migrations`; native legacy preset/package cases | malformed JS-only values not exhaustive |
| Scope precedence/trust/errors | differential `project-trust`, `approval-sandbox`, `reload-errors-and-recovery`; native blocked writes | execution-time trust recheck and failed-task draining covered by queued-ordering scenarios |
| Defaults/new validation | differential `repin-validation-and-catalog`, native exact error tests | retry runtime policy not settings parity |
| Literal shellPath | native `shell_path_is_literal`, differential paths | no shell consumer claim |
| Idle/hide flags | new getters/setters, defaults and bidirectional effective flags | scheduler/transcript consumers TODO |

## Explicit boundaries / consumers TODO

- Settings module has no retry scheduling, automatic compaction triggering, idle scheduling, transcript suppression, or relay startup. Those consumers have separate traceability.
- Rust JSON boundary cannot represent `NaN`/infinities; direct JS-invalid runtime types and non-object root documents are not claimed equivalent. Typed core exclusion is tracked in project rules.
- Error scope/throw behavior is compared. Compaction token-setting errors use JavaScript String conversion; timeout errors now use lossless JavaScript String conversion (successor correction).
- RED same-turn setter/external-write/flush mismatch reproduced at e2d89154 + fixture correction (`red-queued-ordering.txt`). Setters now queue scoped snapshots; mutable `flush` drains FIFO and `reload` first flushes. Shared guard release now schedules an owned FIFO worker without a runtime dependency. AgentSession's persistent setters/accessor, interactive shared-lock consumers, and package-manager adapter use this boundary. Standalone mutable managers and raw mutex locks do not self-schedule; explicit `flush`/`reload` retain synchronous barrier behavior.
- Configured external editor is observed. Environment defaults are sandbox-isolated; broader host-locale/environment branches are not established by these fixtures.

## Shared-drain slice (2026-10-21)

`tests/settings_manager_drain.rs` exercises the production `SharedSettingsManager` plus `lock_settings_manager` boundary with instrumented real file storage and bounded channel completion, never sleep-only timing. Cases: guard release without flush/runtime plus owner-drop lifetime and fresh-manager reconstruction; global/project/global immutable FIFO snapshots and subsequent-burst scheduling; real storage failure recorded once while later scope continues; synchronous flush with no replay after scheduled owner exits; execution-time project trust rejection. Initial RED: four automatic cases fail (no scheduling); existing explicit flush case passes. Initial implementation GREEN: 5/5. Dropped-scheduling mutant fails on missing persistence; reversed-FIFO mutant fails on `second` instead of `first`. Both restored exactly. Commands/revisions and subsequent proof are recorded in `/tmp/pi-rust-repin-settings-drain/ledger.md`; no whole-module coverage promotion or final verification implied.

## Proof ledger

`/tmp/pi-rust-repin-settings/ledger.md`; RED artifacts `red-settings.txt`, `red-differential.txt`, `red-validation.txt`. Focused development tests only; no check/clippy/readability/final acceptance gate executed by this slice.

## Drain failure correction (2026-10-21)

- Frozen `enqueueWrite` lines 709–720 catch each task failure and continue; Rust `flush` now catches unwinds at that same per-snapshot boundary, records the original scoped panic, and continues without rollback/retry. `panicking_write_is_recorded_without_dropping_later_snapshots_or_latching_drain` injects a one-shot panic inside real file storage's lock, observes later project/global snapshots, drains one error, then persists/reconstructs another burst. RED at `dc0aea52` times out on the later project snapshot.
- `SettingsDrainGuard::drop` clears scheduling under the worker-held mutex, both normally and during unwind. `spawn_settings_drain` uses `Builder::spawn`; OS failure clears the reservation and records an explicit error against the first queued scope without taking snapshots. Thread creation failure is source-proven only: no spawner seam or host resource exhaustion. Queue remains available to a later shared guard release or explicit flush.
- Raw mutation audit: package-manager CLI trust setters and resource-loader trust changes only update/reload trust state, never queue saves. SDK session sandbox override is session-only. Resource-loader/AgentSession reload synchronously flushes earlier snapshots. SDK settings example's persistent setter immediately calls explicit flush under its raw guard. No audited caller needs rerouting. Shared persistent callers without an explicit barrier must still use the helper.

## Q18 package contract boundary (2026-10-22)

`PackageSource`, `PackageFilter` resource arrays/source, `get_npm_command`, and
package-owned settings snapshots now use `JsString`. `get_disabled_extensions`
was widened in the resource-loader slice. The settings JSON authority is still
scalar serde_json by explicit parent scope; a separately queued native-authority
slice must fix persisted raw-unit ingress. No parallel native cache is added.
`lossless_package_contracts` proves the intended in-memory source/pattern contract
when executable; currently written but coding-library compilation blocks runtime
proof. Snapshot arrays refuse malformed mixed-type fields wholesale; invalid JS
runtime types remain excluded, not partial-filter parity.

Successor GREEN at `4e68c35cc`: 30 settings native, six shared-drain and one lossless persistence tests; logs `/tmp/settings-models-settings-{native,drain,lossless}-green.log`. Workspace/all-targets check passes (`/tmp/settings-models-successor-check-2.log`). Coverage summary corrected from 641/8 to 642/7 after the initial inventory correctly rejected the stale displayed counts.

## Package-filter persistence correction (2026-10-25)

Native RED `/tmp/settings-models-package-filter-red.log` proves get_packages→set_packages previously dropped an unknown property and moved source before skills. The existing PackageFilter now reuses `pi_ai::types::ModelProperties` directly: its lossless JsObject extras and original key-order metadata are retained, while typed fields own known values. No new key-order authority or parallel known-value cache was introduced. Typed source edits update the original position; newly created known fields append. The old-only autoload field is now unknown retained JSON, not a native setting. Removing Eq from the package settings snapshot is mechanical fallout of retained arbitrary JSON.

One native round-trip test asserts exact file bytes before and after a typed source edit. The existing reciprocal stale-writer fixture now has skills-before-source plus an unknown property; TS writes and round-trips it, Rust reads and rewrites byte-identically, then TS reads/rewrites those native bytes. All five settings differentials pass (`/tmp/settings-models-settings-reciprocal-final.log`) and the native regression passes (`/tmp/settings-models-package-filter-green.log`).

## File decoding (compat re-audit 2026-10-26)

Source reads with `readFileSync(path, "utf-8")` (settings-manager.ts:282); native reads bytes and decodes with U+FFFD replacement of invalid sequences (same rule as Node), so a stray Latin-1 byte no longer drops the file. RED/GREEN: `lossless_settings::invalid_utf8_bytes_decode_like_node_without_dropping_the_scope` (/tmp/config-utf8-red*.log, /tmp/config-utf8-green.log).

## Re-pin 258073c32 settings delta

- `deepMergeSettings` now merges nested plain objects recursively. Runtime overrides remain the final layer after reload, project-trust changes, and saves; they do not enter persisted scope snapshots.
- `compaction.thresholdTokens` and `backgroundStartTokens` require positive integers. `keepRecentMessages` defaults to20; `thresholdPercent` is not interpreted and causes an initial scoped load error while remaining unknown persisted data.
- `supervisorModel` is exposed from merged settings. Sandbox reads honor runtime overrides; a higher-scope approval policy replaces an inherited preset that names a different policy. `setWarnings` merges supplied warning keys and marks only those children as modified.
- Added native persistence/behavior cases: `repinned_settings_merge_recursively_and_keep_runtime_overrides`, `removed_compaction_percentage_is_reported_on_load`, `higher_scope_approval_policy_replaces_a_conflicting_preset`, and `empty_and_non_object_settings_files_are_reported`.
- Updated reciprocal `differential_settings_manager` fixtures and TS oracle observations to cover the new compaction keys, nested values, supervisor model, retained legacy percentage data, and project/global file writes. `threshold_helper` now compares both token-count exports against the common pin.

## Re-pin 4d836f6c5 settings type

The frozen `Settings` interface adds optional `server.hub: string` and `server.hubCommand: string[]`. Rust keeps settings as an ordered lossless `JsObject`, so this type-only delta needs no new typed Rust fields. The reciprocal `settings_manager_bidirectional_stale_writers_preserve_unknown_fields` fixture verifies both values survive TypeScript and Rust reloads, unrelated writes, and saves; it passes 1/1 in `suite_core_2`.

## Re-pin 293fea626 — 20f811c34

TS deletes the `Settings.relay` declaration; the native lossless settings object has no typed relay accessor. Removal of the session/availability consumers eliminates its former runtime effect. The bidirectional stale-writer differential retains `relay` as unknown persisted data in both write directions along with `server.hub` and `server.hubCommand`. The Mermaid approved delta is unchanged.

Delta audit 2026-11-29: a save over a settings file that became empty reports invalid JSON and keeps the file (492b66d87). Proof: `save_keeps_a_settings_file_that_became_empty`.

Bug hunt 2026-11-29: a write always runs a recursive mkdir of the settings directory, like frozen `mkdirSync(dirname(path), {recursive})`. A `.pi` regular file reports `EEXIST: file already exists, mkdir ...`. Proof: `project_settings_directory_blocked_by_a_file_reports_the_node_mkdir_error`.
- Bug-hunt fix (w32): `get_session_dir` propagates the `normalizePath` error (e.g. `file://host/...` → ERR_INVALID_FILE_URL_HOST) instead of returning the raw value; main/export callers surface it. Test `session_dir_expands_tilde_but_shell_path_is_literal`.

## Re-pin `057ff305b` — ServerSettings type

The only changes are a type import and replacement of the inline `server` type by `ServerSettings`, which adds `workerExecutables`. Rust `Settings` is already a lossless `JsObject`; no runtime load, merge, write or encoding path changes. [Server-settings](server-settings.md) covers global selection and validation, not a new persistence writer.
