# Channel post tool

Match `packages/coding-agent/src/core/tools/channel-post.ts` at immutable `258073c32`.

- Sequential main-session tool with exact action-required schema, description and six prompt guidelines. The prompt must not advise using `broadcast` for urgent targeted wakeups.
- Any agent ID (an empty one included) or the required-agent-ID flag marks a child runtime and rejects before database/message validation (`ExtensionContext::is_child_agent_runtime`, fail-closed; user decision 2026-12-07).
- Require a nonempty control database path before trimming the message. Trim native UTF-16 with JavaScript whitespace rules; reject an empty result.
- Persist the full trimmed message and sender identity without creating or advancing the sender cursor. Unread peer messages remain pending; drains suppress self-echo. Post errors propagate; no automatic retry.
- Return posted message ID in text and details. Ignore unused abort/update arguments, matching source.
- Render call title and joined text-only result output. Preserve Text reuse and frozen native TypeError for incompatible retained components.

Node `node:sqlite` rejecting lastInsertRowid above2^53 is an approved runtime-binding gap (main ruling2026-10-24 under2026-10-23 policy), not an added native rowid restriction. Shared DB helpers remain unchanged.

[Traceability](../porting/traceability/channel-post.md) maps proof and exclusions.
