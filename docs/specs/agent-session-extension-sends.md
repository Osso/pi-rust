# Agent-session extension sends

Frozen authority: `agent-session.ts:3100–3157,4331–4353` at `0da55c1d3`.

- [x] A custom send with omitted or false `triggerTurn` appends its state and persistence before the extension API returns when idle, unless delivery is `nextTurn`.
- [x] While streaming, omitted or true `triggerTurn` permits delivery as steering or follow-up. Explicit `false` defers the append until the turn boundary. Delivery as `nextTurn` takes precedence.
- [x] Pending user/custom sends continue asynchronously; rejected sends emit an ExtensionError with extensionPath `<runtime>` and event `send_user_message` or `send_message`.
- [x] Error text follows frozen Error.message/String handling. Stack omission retains the repository approval.

The two existing send adapters share the existing inline-poll dispatch and one private error-reporting helper. No new public API, carrier type, executor or dependency is introduced. The next-turn path remains synchronous.

Proof: native registered-extension tests assert immediate message/storage counts and an actual before-run rejection reaching the runtime error listener. See the [proof ledger](../porting/agent-session-repin-proof.md).
