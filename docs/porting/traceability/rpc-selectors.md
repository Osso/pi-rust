# RPC selector traceability

Frozen source: `packages/coding-agent/src/modes/rpc/rpc-selectors.ts` at `4d836f6c5` in [source-lock.json](../source-lock.json). RPC command-context actions bind the selectors in `rpc_mode.rs`; native flows are in `rpc_mode/selectors.rs`.

## Selector flows

| Export | Frozen behavior | Native behavior and proof |
|---|---|---|
| `selectApprovalPreset` | Ask for global/project scope, then a preset with the current label marked. Cancel at either dialog without saving. On save, send an info notification; on save failure, send the error notification. | Native sends the same select requests and persists through `SettingsManager`. `rpc_approval_selector_saves_preset_from_client_dialogs` selects global/Auto Approve, checks the info notification, and compares the persisted settings values. |
| `selectSandboxProfile` | Ask for global/project/session scope; session scope adds “Inherit global/project”. Mark the active value, save the selection, and notify. | Native builds the same options and updates session/settings state. `rpc_sandbox_selector_saves_session_profile_from_client_dialogs` selects a session profile on a persisted transcript and compares the notification behavior. |

## Sandbox profile status

The native selector updates `bwrap` status and sends an info notification. See the [RPC selector contract](../../specs/rpc-mode.md) and `rpc_mode_wire_a::part_2::rpc_sandbox_selector_inherit_reports_the_cleared_session_profile`.

**VERIFIED (pinned source):** cancellation before either selection returns without a write. The native selector uses owned dialog results and does not keep the settings lock across the second asynchronous dialog.
