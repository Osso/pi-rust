# agent-session-commands.ts traceability

Frozen source: `packages/coding-agent/src/core/agent-session-commands.ts` at pin `258073c32` (95 lines).

Rust:
- `crates/pi-coding-agent-core/src/core/agent_session.rs`
- `crates/pi-coding-agent-tools/src/core/extensions/types.rs`
- `crates/pi-coding-agent-storage/src/core/session_control_db/sessions.rs`

## Whole-module audit

| Frozen export or branch | Rust behavior | Proof |
|---|---|---|
| `recordHandledSlashCommandHistory` | `AgentSession::record_handled_slash_command_history` writes the original command text; it logs the storage error and continues. | `model_command_targets_the_viewed_session` reads the persisted command; `failed_command_history_persistence_does_not_fail_the_command` installs a SQLite failure trigger and verifies the command still changes the model. Its `--nocapture` run records the stderr message. |
| `bindSessionMutationTargetResolver` | `bind_agent_session_mutation_target_resolver` stores the resolver on the session that owns command contexts. | `resolve_selected_session_mutation_target_reports_source_errors`; `resolve_selected_session_mutation_target_requires_a_live_mutable_session`. |
| `createInternalCommands` — empty, available, scoped, missing, and unauthenticated model paths | `AgentSession::create_internal_commands` trims input, uses scoped models when present and available models otherwise, resolves exact references, and preserves the frozen errors. | `internal_model_command_keeps_empty_and_missing_model_behavior`; `internal_model_command_reports_missing_api_key_for_scoped_model`; `model_command_targets_the_viewed_session`. |
| `createViewedSessionCommandContext` — target access and owning-context fallback | `create_command_context_for` adds the viewed-session resolver only for main-session `/model` and `/effort` commands. `ExtensionContext` resolves the target for each accessed property or setter and falls back to its owning handlers when no target exists. | `viewed_context_shadows_model_and_thinking_accessors`; `model_command_targets_the_viewed_session`. |
| Viewed `setModel` completion | The source awaits the target's `Promise<void>` and returns `true`. Rust's `SessionMutationTarget` callback also carries a boolean for native callers, so `ExtensionCommandContext::set_model` awaits it and returns `true` only on resolution; errors still propagate. The override is limited to command contexts. | `viewed_model_command_ignores_target_setter_boolean_like_frozen` failed before the command-context override and passes after it. |

The audit covered every export and branch in the 95-line source module. The viewed setter correction changes no `ExtensionContext` behavior outside command handlers and adds no dependency.

## Current proof

`cargo test -p pi-coding-agent --test agent_session_mutation_target -- --nocapture` passes all eight tests. Scoped Clippy passes for `pi-coding-agent-tools`, `pi-coding-agent-core`, and the `agent_session_mutation_target` test target. `cargo fmt --all -- --check` passes. The lane-level integration gate remains with the parent.
