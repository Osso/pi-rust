# `coding-agent/src/core/multi-agent-types.ts`

**Rust:** `crates/pi-coding-agent-storage/src/core/multi_agent_store.rs` and `crates/pi-coding-agent-extensions/src/bundled_extensions/agents_core/`  
**Pinned source:** `258073c32`  
**Status:** done

The type declarations were extracted by `931beffb1`; `df4a747ef` adds the literal-true `exploreConsultation` marker. The Rust store uses typed records for known fields and lossless `JsObject` extras for fields consumed by other runtime layers.

| TypeScript declaration | Rust mapping |
|---|---|
| `AgentLifecycleState`, `TerminalAgentLifecycleState`, `SteeringCheckpoint`, `MailboxMessageKind`, `MailboxMessageStatus` | `AgentLifecycle`, `TerminalAgentLifecycle`, `SteeringCheckpoint`, `MailboxMessageKindValue`, `MailboxMessageStatusValue` |
| `AgentActivity`, `AgentCurrentActivity`, `AgentCurrentActivityOwner`, `AgentFileReference`, `AgentResult`, `AgentWorkerAdapter`, `AgentTranscriptMetadata`, `AgentEventStreamMetadata` | Same-named Rust record/enum; `AgentWorkerAdapter.adapter` is `AgentWorkerAdapterKind`. |
| `AgentNode`, `AgentSnapshot`, `AgentWorktree`, `AgentModel`, `AgentAccount`, `AgentPermission`, `AgentSlot`, `AgentError` | `AgentNode`/`AgentSnapshot` and matching records. Root fields not modeled as dedicated fields remain in `AgentNode.extra`; nested spread-copy extras and key order are documented in [snapshot traceability](multi-agent-snapshots.md). |
| `SpawnAgentInput`, `SpawnChildAgentInput`, `AttachSessionAgentInput` | `SpawnAgent`, `PrepareChildCommandInput`, and attachment input records; child/attach inputs are composed at their call boundary. |
| `AgentMailboxMessage`, `SendSteeringInput`, `ContactParentInput`, `SendMailboxMessageInput`, `PendingLifecycleNotification` | Matching Rust records, with explicit serialization for persisted camelCase fields; `AgentMailboxMessage.from_user` and `SendSteeringInput.from_user` map the optional `fromUser` field. |
| `AgentLifecycleNotificationInput` | `record_lifecycle_notification(agent, body, file_refs, thread_id)` receives the same fields as separate Rust arguments; Rust has no standalone record. |
| `AgentLifecycleNotificationLifecycle`, `LIFECYCLE_NOTIFICATION_LIFECYCLES` | `LifecycleNotificationLifecycle`; the ordered completed/failed/waiting-for-input set is used by pending-notification selection. |
| `ParentContactResult`, `MailboxMessageCommandResult`, `AgentMetadataCommandResult`, `AgentTranscriptCommandResult`, `AgentViewSelectionResult`, `ActiveAgentTargetSelectionResult` | Matching Rust result enums serialized to the same `{ ok, error, ... }` shapes and field names. The frozen operation differential compares parsed outputs. |
| `AgentCommandResult`, `SpawnChildAgentResult` | Exported TypeScript-only unions; `AgentCommandResult` types the store's stale-revision helper, and `SpawnChildAgentResult` has no in-repo consumer at this pin. Rust uses type-specific result enums or `Result` errors, not a unified alias. |
| `MultiAgentStoreOptions`, listener types, projection records | `MultiAgentStoreOptions`, `subscribe_*` closure types, and same-named slot/row/projection records. |
| `COMPLETION_NOTIFICATION_THREAD_PREFIX`, `FAILED_NOTIFICATION_THREAD_PREFIX`, `WAITING_FOR_INPUT_NOTIFICATION_THREAD_PREFIX`, `MAIN_THREAD_AGENT_ID`, `TERMINAL_STATES` | Matching Rust constants/helpers, including `is_terminal_lifecycle`. |

`exploreConsultation` and `suppressTerminalNotification` are preserved in `AgentNode.extra`, not as dedicated Rust struct fields. The wait path reads `exploreConsultation` with JavaScript truthiness and excludes matching agents from tracked/pending wait sets. `repin_multi_agent_store::attached_parent_contact_and_explore_marker_roundtrip_both_ways` proves the marker survives both source→Rust and Rust→source persistence; `wait_runtime` tests cover active and terminal consultation filtering.

Cross-lane scope: parent confirms ext-a owns and has landed the full explore-consultation admission/recovery/restart e2e. Storage5 closes this type/store row with marker persistence and wait behavior; it does not duplicate ext-a's runtime test.

The current-pin frozen operation differential passes 1/1; the store suite passes 31/31; the marker roundtrip passes 1/1; wait tests pass 2/2.

## Re-pin 78cef9927

`AgentMailboxMessage.from_user` serializes in the frozen property position after `fromAgentId`; `SendSteeringInput.from_user` preserves the optional input type. `prepare_steering_message_for_lifecycle_coordinator` intentionally does not copy this field, matching the frozen store-wire oracle. The user-origin marker is persisted by `commit_multi_agent_steering_mutation`; reciprocal raw-byte proof is recorded in [session-control-db steering](session-control-db.md#multi-agent-steering-mutation).
