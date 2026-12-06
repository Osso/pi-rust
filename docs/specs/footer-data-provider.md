# Footer data provider

The provider supplies branch, executable, extension status and displayed-session data. [Branch map](../porting/traceability/footer-data-provider.md).

## What it must do

- [x] Resolve regular/worktree/reftable metadata and executable names with exact Node path/text semantics, including raw UTF-16 and metadata-kind walk/stop rules. Native executable lookup uses the invocation path and `current_exe`, not the first user argument as a script path.
- [x] Use `git --no-optional-locks symbolic-ref --quiet --short HEAD`, stdout decoding/trim and a default 1 MiB limits; synchronous stderr is ignored, asynchronous stderr is bounded, and overflow uses SIGTERM after captured pipes close.
- [x] Preserve lazy caching, no-change suppression,500ms debounce, pending refresh coalescing and in-flight disposal/CWD behavior.
- [x] Use live branch-listener iteration and preserve original callback errors. Synchronous callers receive Result; actual scheduled-refresh process proof preserves raw TypeError/code and exit code 1.
- [x] Match HEAD/reftable setup failure,5s retry and disposal. Only WSL Windows-mounted HEAD files are polled; compare mtimeMs/ctimeMs/size with exact environment truthiness and case-insensitive mount prefix.
- [x] Keep ordered text/pure status callbacks evaluated on every read with the current override; omitted text does not remove the carrier.
- [x] Expose isolated live session reads through the [readonly session view](readonly-session-manager.md), retaining only its explicit goal mutators.
- [x] Preserve binary64 provider count, including fractional/negative/nonfinite/negative-zero values.

## How it works

- [Complete source/native branch map and accepted boundaries](../porting/traceability/footer-data-provider.md)
- [Readonly session map](../porting/traceability/readonly-session-manager.md)
- [Shared capture contract](child-process-capture.md)

## Implementation inventory

- `pi-coding-agent-tools/src/core/footer_data_provider.rs`: provider, System git/watch backends and footer runtime-failure handling.
- `crates/pi-coding-agent/tests/bin/footer_executable_name_probe.rs`: process-boundary executable-name probe.
- `pi-coding-agent-storage/src/core/readonly_session_manager.rs`: isolated live session view.
- Core/default/custom footer and interactive mode adapters: use readonly snapshots, f64 counts and callback Results.
- `pi-coding-agent-base/src/utils/child_process.rs`: explicit overflow signal and pipe destruction; existing callers retain SIGKILL.

## Tests asserting this spec

- Tools lib `core::footer_data_provider::{tests,tests_refresh,tests_runtime_watch}`: actual-source real watcher/poll/refresh/error/retry scenarios.
- `crates/pi-coding-agent/tests/footer_provider_boundaries.rs`: native metadata discovery, worktree decoding, live listeners, callback rejection, scheduled fatal exit and git process arguments/limits.
- `crates/pi-coding-agent/tests/footer_data_provider.rs`: branch watcher and `provider_count_preserves_binary64_values`.
- `child_process_kill_signal.rs`: explicit process signal behavior.
- `readonly_session_manager.rs`, `footer_data_provider.rs`, `raw_footer_statuses.rs`, `footer_callable_status.rs`, `default_footer_extension.rs`: read isolation, raw text and current render/extension consumers.
- `crates/pi-coding-agent/tests/default_footer_extension.rs`: `footer_renders_raw_session_and_selected_agent_names`, `footer_renders_cost_rounding_boundaries`.
- `crates/pi-coding-agent/tests/interactive_components_c.rs`: `footer_renders_token_and_cost_boundaries`, `footer_tracks_live_displayed_provider_credentials_and_model`, `footer_renders_context_thresholds_and_raw_name`, `footer_renders_exact_width_and_raw_status_boundaries`.

## Known gaps (current cycle)

- Accepted typed/pure-callback/type-projection boundaries are explicit in the branch map; historical checkpoint evidence is in the [checkpoint proof](../porting/footer-data-provider-proof.md).

## Out of scope

- Impure status callbacks mutating the map, arbitrary structural session-manager implementations and TS-only Pick enforcement use the explicitly approved boundaries in traceability.
- The frozen transient stale-CWD branch flash is preserved, not repaired by a delta.
- Live host repositories/state, Windows-only runtime branches, new dependencies and unapproved semantic deviations.
