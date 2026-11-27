# End-turn public text — re-pin map

Source: `packages/coding-agent/src/core/end-turn-public-text.ts` at `e731bb033`.
Rust: `crates/pi-coding-agent-tools/src/core/end_turn_public_text.rs`.
Tests: `crates/pi-coding-agent/tests/end_turn_tool.rs` and `agents_core_session_factories.rs`.

| Source behavior | Rust item | Proof |
| --- | --- | --- |
| Find the latest user-role prompt and return only subsequent message entries | `find_messages_after_latest_user_prompt` | A previous visible answer does not satisfy a newer prompt; no-prompt history skips the main check. |
| Detect nonblank public assistant text | `has_public_assistant_text` with `assistant_narration::get_assistant_content_text` | Private thinking is rejected; ordinary text and signed public narration pass. |
| Child report uses the same prompt boundary and public-text definition | `child_report::has_current_task_report` | Child guard rejects inherited/stale reports and accepts a linked successful `contact_parent` delivery without assistant prose. |

## Re-pin proof (2026-11-26)

VERIFIED: `cargo test -p pi-coding-agent --test suite_tools end_turn_tool::` passes 9/9. `cargo test -p pi-coding-agent --test agents_core_session_factories child_end_turn_` passes 2/2. These tests exercise main-scope rejection, signed narration, no-prompt history, a textless continuation after visible text, and child-scope parent delivery. Logs: `/tmp/pi-rust-repin3/cli-ext/end-turn-target-final2.log` and `/tmp/pi-rust-repin3/cli-ext/end-turn-child-target-final2.log`.
