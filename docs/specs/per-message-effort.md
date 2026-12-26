# Per-message effort

A changed thinking level must not drop the Anthropic prompt cache.

## What it must do

- [x] For a model with `compat.supportsPerMessageEffort`, an Anthropic Messages request with adaptive thinking keeps the top-level `output_config.effort` of the oldest reply in the context. A later level is sent as `{"role":"system","content":[],"output_config":{"effort":"..."}}` directly before the user input that it applies to.
- [x] The message keeps its position in all later requests, also after a restart. Each reply stores the effort in effect in `requestHashes.effort`; the request builder derives the top-level value and all changes from these values. The transcript has no separate entry for a change.
- [x] The beta header `mid-conversation-output-config-2026-07-01` is sent only when the messages contain a change.
- [x] A change starts at the next user message. During a tool loop the earlier level stays in effect, because the provider does not count a turn with only tool results as new input. The level that Pi displays is the selected one.
- [x] After a compaction the oldest kept reply gives the top-level value; without a kept reply it is the selected level.
- [x] Models without the flag get the selected level at the top level, which can drop the cache. Requests with thinking off contain no effort.
- [x] The catalog sets the flag for the `anthropic` provider and the models that [Anthropic documents](https://platform.claude.com/docs/en/build-with-claude/effort-per-message). A custom model in `models.json`, for example a proxy alias, needs the flag in its `compat`; without support the provider answers 400.

## Where the selected level is stored

The control database holds the selected level of a session (`set_session_thinking_level`). A missing `thinking_level_change` entry in the transcript is normal; only the agent harness writes that entry.

## Implementation inventory

- `crates/pi-ai/src/api/anthropic_messages/effort.rs`

## Tests asserting this spec

- `crates/pi-ai/tests/anthropic_messages/effort.rs`
- `crates/pi-ai/tests/model_catalog_generator_artifacts/metadata.rs`

## Known limits

- The first level change in a session whose replies were all made before this feature can drop the cache once.
- A proxy route that falls back to another provider can ignore the message and use the top-level value.

## Out of scope

Thinking off/on changes `thinking.type`, which always invalidates the cached messages.
