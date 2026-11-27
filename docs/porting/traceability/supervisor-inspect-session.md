# Supervisor session inspection

Pinned source: `packages/coding-agent/src/supervisor/inspect-session.ts` at `e731bb033`. Native implementation: `crates/pi-coding-agent-tools/src/supervisor/inspect_session.rs`; local lookup: `crates/pi-coding-agent-storage/src/core/session_inspection.rs`.

| Source behavior | Native mapping and proof |
| --- | --- |
| `describeSession` and local `lookupSessionNames` | Storage reads only the requested local session IDs for name lookup and returns the bounded transcript description for inspection. **VERIFIED:** `supervisor_inspect_session::local_session_descriptions_match_frozen_metadata_and_transcript_rules` compares source/native metadata, transcript tail, clipping, and error cases; host-relay store tests cover requested-name filtering. |
| `lookupRemoteSessionNames` | `lookup_remote_session_names` registers a temporary waiter, sends a name-only inspection request, filters the reply by host and requested IDs, ignores blank values, and cleans the waiter on completion. **VERIFIED:** `supervisor_mail::remote_session_name_lookup_filters_and_cleans_temporary_route` checks the mailbox, filtering, and route cleanup. |
| `inspectRemoteSession` | `inspect_remote_session` routes the request, waits for the reply, and returns the frozen timeout/cancellation errors. **VERIFIED:** `supervisor_inspect_session` passes 3/3, including bidirectional relay, timeout, and abort cases. |
