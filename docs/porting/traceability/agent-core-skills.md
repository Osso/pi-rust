# Shared skill ignore rules

`crates/pi-agent-core/src/harness/skills.rs` provides `IgnoreMatcher` and `prefix_ignore_pattern` for coding-agent skill discovery and the package manager. Prefixing preserves anchoring, negation, leading escapes, and literal prefix glob characters. The coding agent owns discovery and loading; see `crates/pi-coding-agent/tests/skills.rs` and `crates/pi-agent-core/tests/public_entrypoints.rs`.
