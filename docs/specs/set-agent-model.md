# Set agent model

Source: `packages/coding-agent/extensions/agents-core/src/agent-model-tool.ts` at `4f9e6f8a4c0065d81b10e7177b28d5082f0bc30d`.

- Register `set_agent_model` without approval. Require string `agentId`; allow only optional string `provider`, `modelId`, and effort field `thinkingLevel` (`off|minimal|low|medium|high|xhigh|max|ultra`); reject additional properties.
- [x] A main session can change any agent of its tree. A [foreman](foreman.md) can change only its direct children; other child agents do not have the tool (`set_agent_model::a_foreman_changes_the_model_of_its_own_child_only`, 2026-12-25).
- Trim provider/model using JavaScript whitespace. Two blank/missing values request no model change. A single nonblank value fails before resolving the agent. Require at least a model pair or effort.
- Resolve the explicit agent ID through the runtime's live child sessions. Reject absent agents, background agents, inactive lifecycle, missing live sessions and sessions without mutation support, in that order. Never select/view another agent.
- A child spawned with `host` runs in a worker on that host. Send the change to that worker's own session over the existing hub attachment (RPC `set_model`, then `set_thinking_level`), and report the effective values from its `get_state`. The worker's model registry and clamping apply. Its store record has no model, so nothing is published locally.
- A model or effort change by an agent, Pyrun (`pi.models.set`) or RPC (`set_model`, `cycle_model`, `set_thinking_level`, `cycle_thinking_level`) applies only to its session. Only a choice in the terminal (selector, `/model`, cycle keys, settings, login) also becomes the default of new sessions (2026-12-28: an RPC change on aso had moved the host default to a paid model).
- A sub-agent session never writes the global default model or effort. This includes a worker started for another host's parent, which is a sub-agent by its transcript.
- Find the requested model in the live target registry. Model selection accepts optional effort in the same operation; effort-only uses the live effort setter. Clamp to actual model capabilities. Return effective target values, omitting provider/modelId if the target has no model.
- Keep the current request and its cancellation token unchanged; apply effective values to the next request. Publish effective model/effort before mutation through the existing store ownership/revision API. Rejected publication must leave live values unchanged. Child changes must not overwrite parent/global defaults.

No legacy waivers renewed. Native extensions remain Rust-native under the project extension policy. Typed core APIs exclude invalid JavaScript runtime types; JSON tool arguments remain schema-validated.

Integration: bounded tool work through `58301d0a` merged via `128df8af`. Shared-validator optional-null and union-order repairs are integrated by `8d9bb557` (through `f86144ba`). Independent bounded proof at `8d9bb557` passes all nine model-tool and five viewed-target tests; model clippy remains blocked by six control-library diagnostics. This is not whole agent-session parity. Proof and exact pending boundaries: [traceability](../porting/traceability/agent-model-tool.md).
