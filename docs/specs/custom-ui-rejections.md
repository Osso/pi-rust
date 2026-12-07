# Custom UI rejection transport

## What it must do

- [x] `ExtensionUiContext::custom` returns existing `CallbackError` rejections without replacing native Error branding/properties or arbitrary thrown JSON values.
- [x] Question jobs and pending receivers retain that rejection; blocking exported `createAskQuestionsToolDefinition().execute` propagates it unchanged through `HandlerError`.
- [x] One question execution helper serves both the exported definition and the Rust `ContextTool` adapter. The latter projects runtime error text using frozen `packages/agent-core/src/agent-loop.ts:845-850`: Error.message, otherwise String(value).
- [x] The definition-to-agent execution wrapper uses the same projection. Existing Error text remains unchanged; no shared `ToolError` widening is permitted.
- [x] Queued question failures use Error.message or String(value), matching frozen ask-questions.ts:192-197; notification failures retain their separate outer catch.

## How it works

The existing `CallbackError` crosses UI and queue boundaries. The exported factory bypasses the message-only ContextTool adapter. Text projection occurs only in the runtime adapters; there is no new carrier, panic propagation or uncaught-process authority.

[Question map](../porting/traceability/ask-questions.md), [extension types](../porting/traceability/extensions-types.md), [runtime wrapper](../porting/traceability/tool-definition-wrapper.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/extensions/types.rs`: custom rejection contract.
- `crates/pi-coding-agent-tools/src/core/tools/ask_questions.rs`: direct factory; `ask_questions/queue.rs`: queue; `ask_questions/execution.rs`: shared execution helper.
- `crates/pi-coding-agent-tools/src/core/tools/tool_definition_wrapper.rs`: one execute-rejection projection and its shared helper.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs`: matching custom response channel; other custom hosts/callers receive mechanical adaptation only.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/question_custom_rejections.rs::custom_rejection_survives_factory_and_agent_loop` — raw D800 string, TypeError/code/raw message, null, boolean, number, message-lookalike object, missing-context TypeError and failed coercion. Asserts direct rejection identity/properties, exact ContextTool text, and real agent-loop result content.
- `crates/pi-coding-agent/tests/ask_questions_tool.rs::failed_panel_does_not_strand_later_requests` — queued failure text and successful settlement of the following panel.
- `crates/pi-coding-agent/tests/fallible_notifications.rs::question_notification_failures_do_not_cancel_panel_settlement` — notification failures do not cancel panel settlement.

## Historical evidence

- Actual behavioral RED: `question-custom-rejection-red.log`; CallbackError interface RED: `question-custom-callback-api-red.log`. A final direct-factory guard audit exposed Error versus frozen TypeError for missing context: `question-missing-context-brand-red.log`; only that owned guard's existing NativeNodeError constructor changes.
- `question-custom-queue-consumers-green.log`: 15 tests plus explicitly exercised child helper, retaining panel histories, validation/metadata/guards and real durable queue recovery/error boundaries.
- Consumer verification exposed a pre-existing summarize fixture mismatch on exact parent `4c28cdf4` as well as this branch (`summarize-parent-4c28cdf4-baseline.log`): native faux registration omitted the API explicitly set by oracle `extension-examples-i-session-oracle.ts:11`. The corrected fixture uses existing `compat::register_faux_provider` at the same API-stream boundary as the oracle, after native registry setup, and unregisters after each fixture. Static built-in gpt-5.2 and AuthStorage are unchanged; no coding-agent ProviderConfig registration or fake API credentials remain. The intermediate no-api_key ProviderConfig attempt was rejected by the valid production validator and was removed, along with obsolete fixture auth/provider wrappers. No summarize/model-registry production or shared helper changes.

## Approved gap: rejection value whose own toString throws

Decision: 2026-10-24 ingress (c). Native `ToolError` cannot carry a loop-fatal outcome. Its adapter returns an explicit ToolError with the conversion TypeError's exact message; it must not silently substitute the original message or exit the process.

The actual unmodified-source probe invokes real `Agent.prompt()` with `{toString:null}` rejected by question UI. Prompt resolves, process exits 0, streaming stops, an assistant error says `Cannot convert object to primitive value`, and no tool-result message exists. Source catch: `agent.ts:498-544`; artifact `question-custom-coercion-source-probe.log`. The native adapter preserves the direct thrown object and exact TypeError text but emits one tool-result message instead of that loop-fatal assistant outcome. `custom_rejection_survives_factory_and_agent_loop` asserts the native preserved object, conversion error and one tool result; the historical source comparison was removed in 5885d8c56.

## Out of scope

Other UI API/factory error contracts, shared ToolError representation, provider behavior, DB semantics, unrelated wrapper changes, deployment and live state. Final all-consumer/static gates pass after the round-2 merge: [whole-question checkpoint](../porting/question-tools-proof.md).
