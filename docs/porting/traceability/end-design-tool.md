# End-design tool — frozen 258073c32

Source: `packages/coding-agent/extensions/agents-core/src/end-design-tool.ts`; registration: `child-tools.ts`; native implementation: `agents_core/end_design_tool.rs`, appended to child options in `session_factories.rs`.

| Frozen behavior | Native path | Behavioral proof |
| --- | --- | --- |
| Register only for a nonempty `implementAs`, after the other child-only tools | `resolve_child_agent_profile` reads the configured profile value; `create_child_tool_definitions` appends the tool after `create_child_tools` | `end_design_registration_is_conditional_and_matches_the_frozen_tool_contract` |
| Expose the `end_design` name, label, description, prompt guideline, no-approval metadata, and closed `handoff` schema | `create_end_design_tool_definition`, `end_design_schema` | The registration test checks metadata, required field, minimum length, non-whitespace pattern, field description, and closed-object schema |
| Resolve the implementation profile's exact model and report missing profile model or unresolved reference | `end_design` uses `get_agent_profile` and `find_exact_model_reference_match` | `end_design_reports_missing_and_unknown_profile_models_exactly` |
| Reject an already-current model; otherwise set it, apply an optional profile effort, and report the handoff for the next request | `end_design` calls the live extension context model and thinking-level APIs | `end_design_switches_to_the_implementation_model_for_next_requests_and_rejects_repeat` observes model and effort on all three faux-provider requests; it checks the success result and repeat-call error |
| Report the source API-key error when the target cannot be selected | `end_design` propagates the session setter error and maps an explicit `false` result to the same message | `end_design_reports_the_exact_missing_api_key_error` selects a catalog model with no configured auth and makes no provider request |

Proof:
- `cargo test -p pi-coding-agent --test agents_core_session_factories end_design`: 4 passed, 0 failed.
- `cargo clippy -p pi-coding-agent-extensions -p pi-coding-agent --all-targets --all-features -- -D warnings` and `cargo check -p pi-coding-agent-extensions`: passed.
- `cargo fmt --all --check`, source inventory (846 files; 485 done, 23 gap, 11 partial, 327 todo), and `git show --check`: passed.

Tests use an in-memory faux provider or a local model registry; no live provider or user state is used. The source tool has no persistence or IPC behavior, so no bidirectional state proof is required. Logs are under `/tmp/pi-rust-repin2/ext-a/end-design-*.log`.

The complete `child-tools.ts` row remains partial until tools3 merges `search_parent_session_history`. This trace covers only the end-design tool and its child registration.
