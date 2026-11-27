# RPC session-list traceability

Frozen source: `packages/coding-agent/src/modes/rpc/rpc-sessions.ts` at `4d836f6c5` in [source-lock.json](../source-lock.json). Native implementation: `rpc_mode/sessions.rs`, dispatched by `rpc_mode/input.rs`.

## `list_sessions`

- Default scope and `scope: "cwd"` list sessions for the current project. `scope: "all"` lists sessions across projects. The control database path is supplied only when the runtime has an agent directory; the custom session directory is supplied to the all-project listing only when it differs from the default.
- Each summary contains exactly `path`, `id`, `cwd`, optional `name`, ISO `modified`, `messageCount`, and `firstMessage`.
- The response keeps the command name and returns `{sessions}` under `data`.

**VERIFIED (Node v26.11.1 + Rust):** `rpc_info_commands_match_frozen_wire_data` compares both default/cwd and all-project responses. It normalizes only the generated session path and modified time; all other response bytes match.
