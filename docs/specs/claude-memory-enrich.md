# Claude memory excerpts

`claude-memory enrich` finds excerpts of old sessions for a prompt. Pi adds them as a hidden message.

- [x] Add excerpts only to prompts that a person or a client sends. Skip messages from other agents and goal continuations (`source: extension`). Reason (2026-12-27): in the transcripts of this project 205 of 480 excerpts, 651,000 characters, went with agent messages. In one main session 3 of 181 excerpts were followed by a tool call that names a shown session.
- [x] Add no excerpts in sub-agents. Reason (2026-12-28): in the transcripts of this project, 15 days, 307 excerpts, 978,000 characters, went to sub-agents; two of those sessions later named a shown session, both the same one. A `fresh` sub-agent must start without old session text.
- [x] Use a message, not the system prompt: a changed system prompt drops the prompt cache.
- [x] Run one search at a time, for at most 75 s. A failure adds no excerpts and does not stop the prompt.
- [x] Mask secret values; see [secret filter](secret-filter.md).

## Tests
- `crates/pi-coding-agent/tests/claude_memory_enrich_lifecycle.rs`
