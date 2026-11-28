# `core/assistant-narration.ts`

Authority: the eight-line helper at 293fea626; signature decoding moved to [pi-ai narration](narration.md). Rust: `crates/pi-coding-agent-data/src/core/assistant_narration.rs`. [Contract](../../specs/assistant-narration.md).

| Export / branch | Native representation | Proof |
|---|---|---|
| `getAssistantContentText`: text or public thinking, other thinking/tool call | `get_assistant_content_text` and raw custom-message projection | print mode and component rendering differentials; `repin5_tree_default_filter_shows_signed_public_narration`, `repin5_messages_last_includes_signed_narration_not_private_thinking` |

Existing print, copy answer, duplicate-turn fingerprint, end_turn, child response and summary consumers use the same helper. Interactive component and mode, bridge conversion and supervisor inspection now import shared classification from pi-ai or use equivalent public text projection.
