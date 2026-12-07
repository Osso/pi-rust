# Runtime rule scopes

Runtime rule scopes select the `rules/` directories loaded for a session. The frozen source is `packages/coding-agent/src/core/rules-scope.ts`; see the [scope trace](../porting/traceability/rules-scope.md).

## What it must do

- [x] Load shared top-level rule files in every scope.
- [x] Load `rules/main` for Main, `rules/sub-agent` for SubAgent, and both `rules/main` then `rules/supervisor` for Supervisor; Shared adds no scoped directory.
- [x] Select Supervisor for the main session only when `settings.supervisor.sessionId` matches its session ID; otherwise select Main.
- [x] Keep Child and Observer roles in SubAgent and Shared scopes, even when the session ID matches the configured Supervisor.
- [x] A CLI session created with `--subagent-of`, or that transcript reopened later, uses SubAgent scope even when its ID matches the configured Supervisor. Test: `main_process::cli_subagent_session_loads_sub_agent_rules_even_with_the_supervisor_id`.
- [x] Keep Architect sessions in Main scope; do not restore the removed Architect-only scope.

## How it works

- [Runtime scope mapping and proof](../porting/traceability/rules-scope.md)

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/rules_scope.rs` — scope literals and directory mapping.
- `crates/pi-coding-agent-tools/src/core/resource_loader/reload.rs` and `resource_loader/context_files.rs` — shared and scoped rule loading.
- `crates/pi-coding-agent-core/src/core/sdk.rs` — runtime-role and Supervisor-session selection.
- `crates/pi-coding-agent/src/main_runner.rs` — main CLI startup scope selection.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/resource_loader.rs`: `rules_load_in_sorted_order_and_respect_scope`, `matching_supervisor_session_id_selects_and_loads_supervisor_scope`.
- `crates/pi-coding-agent-core/src/core/sdk.rs`: `runtime_roles_override_matching_supervisor_session_scope`.
- `crates/pi-coding-agent/tests/main_process.rs`: `configured_supervisor_session_loads_supervisor_rules_in_main_process`.
- `crates/pi-coding-agent/tests/architect.rs`: `architect_service_uses_the_default_main_rules_scope`.

## Known gaps (current cycle)

None for runtime rule-scope selection.

## Out of scope

- Other resource-loader and SDK re-pin deltas remain tracked in their own coverage rows.
