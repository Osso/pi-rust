# rules-scope.ts → core::rules_scope

Frozen `258073c32` source: `packages/coding-agent/src/core/rules-scope.ts` (20 lines). Native mapping: `crates/pi-coding-agent-tools/src/core/rules_scope.rs`; consumers are the resource loader, SDK, and main startup.

## Exported contract

| Frozen symbol | Native mapping | Proof |
| --- | --- | --- |
| `RulesScope` | `RulesScope` | `resource_loader::rules_load_in_sorted_order_and_respect_scope` |
| `RULES_SCOPE_DIRECTORIES` | `RULES_SCOPE_DIRECTORIES`, indexed by `RulesScope` | Exact shared/Main/SubAgent/Supervisor directory fixtures |
| `mainSessionRulesScope` | `sdk::main_session_rules_scope` | Matching and non-matching session IDs; full CLI provider-request test |

## Behavior

- Every scope loads top-level shared rule files.
- Shared adds no scoped directory; Main adds `main`; SubAgent adds `sub-agent`; Supervisor adds `main` followed by `supervisor`.
- `sdk::rules_scope_for_runtime_role` gives Child/SubAgent and Observer/Shared precedence over Supervisor session settings. Other roles use Main unless `settings.supervisor.sessionId` matches the current session ID.
- Main CLI startup passes the selected scope to its default resource loader. The process test captures the provider request and checks shared, Main, and Supervisor markers while excluding the SubAgent marker.
- Architect has no dedicated scope in this pin; its service uses Main, covered by `architect_service_uses_the_default_main_rules_scope`.

## Proof

- VERIFIED: `cargo test -p pi-coding-agent --test suite_core_4 resource_loader::` — 32 passed; log: `/tmp/pi-rust-repin2/session-rt5/resource-loader-suite-core-4.log`.
- `cargo test -p pi-coding-agent-core --lib rules_scope_tests::` — 1 passed.
- `cargo test -p pi-coding-agent --test suite_core_3 main_process::configured_supervisor_session_loads_supervisor_rules_in_main_process` — 1 passed with a private local mock provider.
- The main startup test uses an isolated fixture and a configured session ID; no live provider or user state is used.
