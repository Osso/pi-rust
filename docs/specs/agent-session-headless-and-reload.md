# Agent-session headless startup and reload

Frozen authority: `agent-session.ts:280–298,980–986,5192–5197,5584–5588,5617–5629` at `4f9e6f8a4`.

- [x] The configured headless auto-detach delay is parsed as a positive safe integer using JavaScript number syntax. Standalone runtimes do not create a detach registry.
- [x] When a release path is configured, binding writes `<path>.ready` with exact bytes `ready` and waits for `<path>` before emitting session_start.
- [x] Reload does not arm a new idle-compaction timer; startup binding and completed turns retain their source scheduling behavior.
- [x] Reload copies existing flag values into the new extension runtime before runner construction, retaining their insertion order.
- [x] Reload rechecks `code-index` availability; newly available default tools activate only when initial selection allows them, disabled tools stay disabled, and removed tools leave the registry and active set.
- [x] Reload rereads `models.json`; when the selected provider/model remains available, it replaces the model metadata and clamps the current thinking level to the refreshed model. If the model is absent, it remains selected with its prior metadata.
- [ ] When no explicit model is set, restore the persisted session model first, then the active transcript's latest `model_change` or assistant-message model.
- [ ] If a recorded model is unavailable or its provider has no configured auth, keep the session without a model and report the reason. Do not substitute another model. When no transcript model exists, follow the continuing-session rules in [model resolution](model-resolver.md).

An absent environment option keeps the source default; an empty release path is an explicit error. Existing numeric-extreme and OS-fault exclusions remain applicable. No new carrier type, public API or dependency is introduced; reload uses the existing ordered FlagValue map instead of an unused JSON projection.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/sdk.rs`
- `crates/pi-coding-agent/tests/differential_model_resolver.rs`
- `crates/pi-coding-agent/tests/agent_session.rs`

Proof: three native RED/GREEN tests cover real child-process release/ready ordering, a configured 20ms auto-detach, and flags surviving a fresh runtime. The controlled-PATH child probe `session_updates_code_index_tools_when_executable_availability_changes` passes 1/1 and checks tool registration/activation on install, disabled-tool preservation, and removal. Two ignored child probes are explicitly executed by the parent tests. See the [proof ledger](../porting/agent-session-repin-proof.md).
