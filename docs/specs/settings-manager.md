# Settings manager

## Contract

Frozen source: `e731bb033`, `core/settings-manager.ts` and `core/compaction-threshold.ts`; re-pin `4d836f6c5` adds the `server.hub` and `server.hubCommand` setting types.

- Effective settings overlay global, trusted project, then runtime overrides. Plain objects merge recursively; arrays and null replace; absent values do not overwrite. `applyOverrides` remains effective after reloads and saves but does not persist its own values.
- The startup settings that choose the session directory honor a project trust that is already decided (`--approve`/`--no-approve`, else the saved decision): an untrusted project's `sessionDir` does not redirect sessions. An unknown project still uses project settings until the trust prompt (`main_process::untrusted_project_session_dir_does_not_redirect_the_session`).
- `server` has optional `hub` string, `hubCommand` string-array, and `allowRemoteExecution` boolean fields. The settings manager preserves this object with other settings; server behavior is defined in [Pi server](server.md).
- Queue scoped immutable write snapshots in source order; flush/reload settle earlier writes. Reread the scope under lock, including when another writer creates a previously absent file before lock acquisition. Overwrite only modified root fields or marked immediate children, and preserve unknown root/nested values and independent writes. Recheck project trust when executing a queued task; record each failed task once and continue later tasks. Source automatic task draining is required, not an approved synchronous-write deviation. Native shared mutations use `lock_settings_manager` / `SettingsManagerGuard`: release the mutex before scheduling one owned worker for pending snapshots, without requiring a Tokio runtime. The worker retains the shared manager until drained and resets scheduling on exit, including unwind. Each queued task catches backend unwinds as a scoped settings error and continues later snapshots, without retry or rollback. Worker creation is fallible: failure records an explicit error against the earliest queued scope, clears scheduling, and leaves snapshots queued for a later release/flush; guard destruction must not panic on OS spawn failure. `flush` remains a synchronous barrier under that same mutex; standalone borrowed managers still require explicit flush. Raw `Arc<Mutex<_>>::lock` is not the shared mutation API. Process exit still requires an explicit barrier; detached work cannot outlive the process. Existing queue/websocket/skills/approval/retry migrations remain unchanged.
- Steering defaults to `all`. Retry base/cap default to 30000/300000 ms; each present value must be a safe integer in `[0,2147483647]`, cap at least base. Invalid values produce getter errors, not defaults.
- Compaction uses optional positive-integer `thresholdTokens`, optional positive-integer `backgroundStartTokens` (default 70% of the context window), and `keepRecentMessages` (default 20). The removed `thresholdPercent` key remains unknown JSON and produces a scoped load error that names `thresholdTokens` whenever that scope is successfully loaded, including initial load, reload, and loading project settings after trust becomes true. Idle compaction defaults true. Both transcript-hide flags default false. Shell paths are returned literally; session directories retain source normalization.
- `getSupervisorModel` returns the merged `supervisorModel`. A higher-scope approval policy overrides an inherited preset with a different policy. Without any `approvalPolicy`, the effective policy is the configured preset's policy, so a settings file that names only `never-ask-deny` blocks calls instead of letting them run unreviewed (bug fix 2026-12-08; `settings_manager::approval_policy_follows_a_preset_saved_without_a_policy`, `agent_session::approval_preset_without_a_policy_applies_the_preset_policy`). Sandbox-profile reads honor runtime overrides; `getConfiguredSandboxProfile` defaults to `full-access`, while `getSandboxProfile` defaults to `workspace-write` when no profile is explicit. `setWarnings` merges supplied keys and persists only those keys.
- Agent-profile reads clone configured JSON without whole-profile validation; built-ins apply only when the configured entry is absent or null. Consumers project fields only when accessed. A truthy non-string model fails at model matching with `modelReference.trim is not a function`; unrelated malformed tools must not erase a valid configured context.
- `markdown.mermaid` selects `off`, `final`, or `streaming`; missing or unrecognized values read as `streaming`. The setter writes the global immediate child and preserves other markdown fields; trusted project settings override it.
- Settings presence does not implement retry timing, compaction triggering/scheduling, display suppression, or relay startup. Those behaviors belong to their separate module contracts.

## Staged exclusions

The old-only cache settings APIs and typed package autoload field have been removed. Legacy JSON keys remain ordinary unknown data. PackageFilter reuses the existing lossless ModelProperties extras/key-order authority; typed edits replace known values in place. No old-only interpretation or parallel property-order carrier remains.

## Proof

- [x] `/reload` in the TUI and the RPC `reload` command report settings load errors as `(reload, <scope> settings) <message>` warnings, in the chat and on stderr (`reload_shows_settings_file_errors`, `rpc_reload_reports_settings_file_errors_on_stderr`).
- The file-creation race test `file_settings_storage_reloads_a_file_created_before_lock_acquisition` exercises the real file backend and verifies that the concurrent writer's theme survives with the local model update.
- `sdk_settings_overrides_survive_resource_reload_and_unrelated_save` exercises a real `DefaultResourceLoader` reload and confirms runtime overrides remain effective but do not persist.
- `removed_compaction_percentage_is_reported_when_trusted_and_on_reload` asserts exact error text and scope order for project trust and reload. The frozen settings-manager differential covers those paths and the `full-access` configured-profile default.

## Successor error parity (2026-10-25)

- [x] A directory at settings.json reports the Node read error during load and queued save; later scope writes continue.
- [x] Invalid timeout text uses JS String rather than JSON serialization; implemented in `settings_manager/runtime_settings.rs`; native regression is `crates/pi-coding-agent/tests/settings_manager.rs`.

- [x] Package filter get/set round-trips preserve unknown properties and original key order. Typed edits replace known fields in place. Existing reciprocal TS/Rust persistence proof includes this case.

The removed `relay` property has no runtime consumer. As with any unknown persisted property, settings storage and unrelated writes preserve its value. `server.hub` and `server.hubCommand` configure the server link.
