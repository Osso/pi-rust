# runtime-mailbox-transcript.ts

Source: `packages/coding-agent/src/core/runtime-mailbox-transcript.ts` at 258073c32. Rust: `crates/pi-coding-agent-storage/src/core/runtime_mailbox_transcript.rs`.

| Export / branch | Rust mapping and proof |
|---|---|
| `RUNTIME_MAILBOX_ACCEPTANCE_CUSTOM_TYPE` | Same string; used to select custom acceptance entries. |
| `RuntimeMailboxAcceptanceCheck` | `RuntimeMailboxAcceptanceCheck` callback type in `session_control_db`; registration passes the loaded-entry predicate into dead-claim recovery. |
| `mailboxStoreRefsEqual(left, right)` | `mailbox_store_refs_equal(&JsValue, &JsValue)`: JS property access, null errors, strict primitive/reference equality and exact UTF-16 strings. `raw_ref_equality_uses_js_property_access_strict_equality_and_utf16` compares actual source and Rust. |
| `isMailboxStoreRefAccepted(entries, ref)` | `is_mailbox_store_ref_accepted(&[SessionEntry], &RuntimeMailboxStoreRef)`: check every loaded message entry and `runtime_mailbox_acceptance` custom entry, including inactive branches; missing/null refs act as empty, and matching stops at the first equal ref. `loaded_message_and_custom_entries_match_current_source_acceptance_check` compares source-created entries and unmatched refs in both entry forms. |
| Mailbox release | `release_unaccepted_runtime_mailbox_messages` uses `snapshot_mailbox_acceptance` over the raw receipt values in loaded entry order. `release_keeps_claims_accepted_by_loaded_in_memory_entries` first failed because Rust reread a missing transcript and returned the claim to `pending`; it now keeps the accepted claim. |
| Listener recovery | `AgentSession::register_runtime_mailbox_listeners` snapshots the same receipt values and passes the predicate through `RuntimeMailboxRegistrationOptions`; `recover_dead_runtime_mailbox_claims` applies it before deleting or requeueing each dead claim. On Linux, `listener_heartbeat_refreshes_without_copying_unrelated_history` checks that the heartbeat advances and peak RSS grows by less than 8 MiB with a large unrelated custom entry. `loaded_receipt_survives_later_transcript_corruption_during_recovery` checks that recovery uses the loaded receipt without rereading the changed file. |

## Current-pin audit

The 258073c32 module has four exports (constant, callback type, equality helper, and acceptance predicate) and no filesystem reads. Source 4f9e6f8a4 instead exported `readAcceptedRuntimeMailboxStoreRefs` and scanned complete JSONL records. That old Rust path and its file-scan-only tests were removed; session-file parsing remains the responsibility of `SessionManager`.

Runtime integration proof also runs through `agent_session_runtime_mailbox_delivery::intercept_acceptance_precedes_next_interceptor_and_only_unhandled_messages_prompt`, `repin_storage_mailbox_acceptance::reciprocal_marker_user_and_tool_result_acceptance_preserves_same_jsonl_and_claims`, and `repin_storage_mailbox_compat::source_and_native_mailbox_claims_accept_into_the_same_recipient_jsonl`. The source oracles now call `isMailboxStoreRefAccepted` on loaded entries.

Gap: a non-array `mailboxStoreRefs` value causes the source `.some` call to throw; Rust returns an explicit array-type error with different wording. Wrong-typed persisted shapes are outside the current parity bar. For raw message entries, receipt extraction requires a string ID, a string timestamp, and a message object. It does not project the message body. Raw `runtime_mailbox_acceptance` custom entries still go through `SessionEntry::known()`, which may reject malformed records. Snapshot collection does not validate reference values; each claim check stops at the first match or validation error. Filesystem read and JSONL parse errors are no longer branches of this module.
