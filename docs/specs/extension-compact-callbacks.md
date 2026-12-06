# Extension compaction callbacks

The extension-context compaction binding dispatches completion and error callbacks.

## What it must do

- [x] Forward custom instructions to compaction and its successful result to `onComplete`.
- [x] Route a compaction or completion rejection to `onError`. Preserve Error branding/properties; convert non-Error throws with the shared JavaScript String authority into Error.
- [x] Let an `onError` throw escape to the existing uncaught callback boundary. Do not catch it as another completion failure.
- [x] Use existing `CallbackError` results for both callbacks; no panic carrier between callbacks.

## How it works

- [Agent-session traceability](../porting/traceability/agent-session.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/extensions/types.rs`: callback signatures.
- `crates/pi-coding-agent-core/src/core/agent_session.rs`: compact binding and callback dispatch.
- `crates/pi-coding-agent/examples/extensions/trigger_compact.rs`: completion/error notification consumer.

## Tests asserting this spec

- `tests/agent_session_compaction_extensions.rs::compact_callback_tests::extension_compact_forwards_instructions_and_result`: native SDK context, compaction hook and completion payload.
- `tests/agent_session_compaction_extensions.rs::compact_callback_tests::extension_compact_routes_completion_rejections_to_on_error` and `extension_compact_routes_compaction_rejection_to_on_error`: exact callback histories, including branded and non-Error rejections.
- `tests/agent_session_compaction_extensions.rs::compact_callback_tests::extension_compact_on_error_throw_escapes_to_uncaught_boundary`: invokes the ignored `compact_callback_escape_probe` in an isolated process and checks the error branding, properties and history at the uncaught observer.

## Known gaps (current cycle)

- None for the callback requirements above.

## Out of scope

- Other AgentSession behavior, provider compaction semantics, UI-notify/event-bus migration, and live services/providers.
