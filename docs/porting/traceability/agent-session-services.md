# agent-session-services.ts traceability

Frozen: `4f9e6f8a4`, `packages/coding-agent/src/core/agent-session-services.ts` (218 lines), audited whole module 2026-10-25.
Rust: `crates/pi-coding-agent-core/src/core/agent_session_services.rs`.

| Frozen exports / branches | Rust | Proof |
| --- | --- | --- |
| `AgentSessionRuntimeDiagnostic`, service and creation-option interfaces | matching structs; diagnostic `type` serialized explicitly | `agent_session_services`, `sdk`, main diagnostics serialization |
| `createAgentSessionServices`: cwd resolution; truthy agentDir/default; auth, settings then model creation | `create_agent_session_services` | `services_paths_and_flag_diagnostics_match_frozen` compares actual frozen results for empty, absent, explicit agentDir |
| Default loader option spread overridden by cwd/agentDir/settings; reload options | `build_resource_loader`, `reload_with_options` | `default_resource_loader_options_build_a_loader`; existing resource-loader reload tests |
| Pending provider registration, per-registration caught diagnostic, clear after loop | `register_pending_providers` | existing resource-loader/extension registration tests; no dedicated differential registration fixture |
| `ModelRegistry.getError()` diagnostic after provider registration, before extension-flag diagnostics | append one non-fatal `warning` with the `models.json error: ` prefix | VERIFIED (2026-11-26): `invalid_models_json_is_a_nonfatal_services_warning` passes 1/1 |
| `applyExtensionFlagValues`: absent map; last registered flag wins; boolean presence always true; string and missing-string values; ordered plural unknown diagnostics | `apply_extension_flag_values` | 3 prior behavioral tests; frozen differential includes false boolean, missing string value, two unknown flags and exact diagnostic order |
| `createAgentSessionFromServices`: all 23 forwarded fields including noSupervisor, noTools, excludeTools, permissionPromptTool, runtime role/capability and sessionStartEvent | `create_agent_session_from_services` | `sdk::services_and_from_services_create_a_working_session`; literal field-by-field audit |

## Re-pin fixes

Empty `agentDir` now selects `getAgentDir()` rather than resolving the empty path. Actual-frozen RED: `/tmp/repin-agent-session-services-red3.log` showed the private default agent dir versus process cwd mismatch. Settings are created before model registry, matching frozen initialization order.

## Pinned explicit-false extension flag (2026-11-23)

Frozen commit `2be9c78a3` keeps an SDK-supplied `false` for a boolean extension flag; non-boolean input follows the frozen `true` value. Rust previously forced every boolean flag to `true`. The actual-source differential `services_paths_and_flag_diagnostics_match_frozen` reproduces `true` versus `false` in `/tmp/pi-rust-repin2/session-runtime2/session-services-explicit-false-red.log` and passes 1/1 in `session-services-services_paths_and_flag_diagnostics_match_frozen-green.log`; the companion CLI/native case `extension_flags_are_applied_and_unknown_flags_reported` passes 1/1. Rust preserves `UnknownFlagValue::Boolean(value)` and keeps the `true` branch for string values. The frozen `Model<any>` to `Model<Api>` change is type-only; Rust already uses concrete model types.

## Re-pin e731bb033: models.json warning

Pinned `e731bb033` reads `ModelRegistry.getError()` after pending provider registration and appends one `warning` diagnostic; service creation continues without the invalid file's models. Rust now adds the same warning before extension-flag diagnostics. VERIFIED (2026-11-26): `invalid_models_json_is_a_nonfatal_services_warning` passes 1/1 and proves invalid models JSON does not stop service creation and produces one warning naming `providers.local.models.0.contextWindow`. VERIFIED: Rust CLI probes for print, JSON, RPC, and `--list-models` each emit exactly one `Warning: models.json error:` diagnostic; `list_models` no longer prints a second copy. Logs: `/tmp/pi-rust-repin3/core-session/models-json-{print,json,rpc,list-models}.log`.

## Rust-only seams and gaps

The existing injected `resource_loader`, `base_tools` and shared-channel delivery callback remain SDK/embedding seams; normal unset behavior follows frozen. No new API or dependency was added. Adversarial inputs, OS-fault shapes and Node runtime oddities are excluded by the repository parity bar. UTF-16 flag names/values remain governed by the existing extension/CLI carriers; this module adds no scalar projection.
