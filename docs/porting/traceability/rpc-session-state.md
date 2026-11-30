# RPC session state

Frozen authority: `packages/coding-agent/src/modes/rpc/rpc-session-state.ts` at `0da55c1d3` (delta `180e365a9`).

| Source behavior | Rust mapping | Test |
|---|---|---|
| `findMissingModel` and `readModelError` — model restoration error remains until selection replaces the placeholder | `RpcState::model_error` reads the current runtime's fallback reason and checks `AgentSession::has_model` | `rpc_missing_transcript_model_error_and_recovery_match_frozen` |
| `readRpcSessionState` — omit `model` when a restoration error is active; write `modelError` before the remaining state fields | `session_state`, `RpcSessionState` | Same RPC process differential; `serializes_session_state_in_ts_field_order_and_omits_undefined_fields` |

Owned-model boundary: a configured model that deliberately duplicates the internal `unknown/unknown/unknown` placeholder identity is outside realistic model selection; Rust uses the existing placeholder predicate rather than JS reference identity. The runtime owns the fallback reason and replaces it during session replacement. [RPC mode](rpc-mode.md) maps the prompt guard and binding flow. VERIFIED (2026-11-30): the actual-pin process differential and real CLI test pass, including selection, prompting after selection, and replacement-session state. RPC process filter 58/58; session-state type tests 16/16. Logs are listed in the RPC mode and type traces.
