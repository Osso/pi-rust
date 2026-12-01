# `coding-agent/src/core/multi-agent-snapshots.ts`

**Rust:** `crates/pi-coding-agent-storage/src/core/multi_agent_store.rs`  
**Pinned source:** `258073c32`  
**Status:** done

Approved deviation (2026-12-01, pin `0da55c1d3`): native agent snapshots in session JSONL tool-result details use one fixed key order (`id` first), not separate spawn and attachment orders. Values remain exact. The enclosing details object and the order of TS-written snapshots are unchanged.

The module was extracted from `multi-agent-store.ts` by `7c164d0f0`. Its behavior is implemented by the store's `AgentNode` copy/serde boundary and the shared file-reference validator.

| Source operation | Rust mapping | Evidence |
|---|---|---|
| `copyAgent` | `AgentNode` clone plus `agent_node_json` serialization/copy path | `repin_storage_copy_validation` 4/4; `repin_multi_agent_store::shallow_copy_nested_extras_roundtrip_through_frozen_control_db` 1/1. |
| `copyMessage` | `copy_mailbox_message` / canonical mailbox serializer | `repin_storage_store_wire` 4/4, including exact JSON ordering. |
| `copyAccount`, `copyWorker`, `copyTranscript`, `copyEventStream`, `copyWorktree`, `copyResult`, `copyOptional` | Field-specific `AgentNode`/record copy and validation | Actual-source path/copy matrix in `repin_storage_copy_validation`; fixed-copy constructors retain the TypeScript field set. |
| `copyFileRefs`, `validateFileRefs`, `validateOptionalPath`, `validateAbsolutePath` | `validate_file_references`, `validate_optional_path`, `validate_absolute_path` | Actual-source error/result and state-unchanged cases in `repin_storage_copy_validation`; persistence/wire suite. |

A pinned-source differential exposed a real mismatch: TypeScript `copyAgent` begins with `{ ...agent }`, then shallow-copies `error`, `currentActivity`, `lastActivity`, `model`, `permission`, `slot` and `worktree`. Rust's typed records initially discarded unknown properties nested in those seven records.

RED: `/tmp/pi-rust-repin2/storage5/snapshot-unknown-nested-fields-red.log` shows the frozen source retaining the nested property while native Rust omitted it. Rust now captures these unknown properties in `AgentNode.copy_extras`, merges them back during serialization, and restores the original object-path key order. Replacing one of these metadata fields removes its old copied extras. This preserves the source's shallow-copy behavior without changing the fixed TypeScript reconstructions of `account`, `result`, `worker`, `transcript`, `eventStream` or file references.

Path validation follows frozen evaluation order. Optional transcript/worker paths are checked only when present; event-stream/worktree paths must be absolute; file references are rebuilt as `{ path, label }`, reject non-object entries and invalid paths/labels, and drop unrelated keys. Errors occur before publication or state changes in the tested failure cases.

Persistence proof is bidirectional and byte-exact: the frozen TypeScript writer creates nested extras that Rust reads, then Rust writes them for the frozen TypeScript reader. `repin_multi_agent_store::shallow_copy_nested_extras_roundtrip_through_frozen_control_db` passes 1/1. The copy-validation suite passes 4/4 and the store wire suite passes 4/4. No known copy or validation delta remains for ordinary JSON inputs.

## Re-pin 293fea626 (`eee8af1b5`)

`AgentTranscriptMetadata` includes optional `host` after `sessionId`; a remote worker has no local path. Snapshot copies keep nonempty host IDs, omit empty ones, and preserve the existing path guard. `shallow_copy_nested_extras_roundtrip_through_frozen_control_db` now includes a pathless remote transcript in both directions and compares the persisted raw row bytes. The native reader failed its host assertion before the delta.
