# Shared compaction formatting

`crates/pi-agent-core/src/harness/compaction/utils.rs` formats file lists and serializes user, assistant, and tool-result messages for coding-agent summaries and the handoff extension example. It also provides truncation and the failure reason for incomplete summaries. The [coding-agent compaction utilities specification](../../specs/coding-agent-compaction-utils.md) describes the product contract.
