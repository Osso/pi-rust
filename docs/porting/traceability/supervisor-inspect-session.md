# Supervisor session inspection

Pinned source: `packages/coding-agent/src/supervisor/inspect-session.ts` at `4d836f6c5`. Native implementation: `crates/pi-coding-agent-tools/src/supervisor/inspect_session.rs`; local lookup: `crates/pi-coding-agent-storage/src/core/session_inspection.rs`.

| Source behavior | Native mapping and proof |
| --- | --- |
| `describeSession` and local `lookupSessionNames` | Storage reads only requested local session IDs for name lookup and returns the bounded transcript description. It includes signed public narration and omits private thinking. **VERIFIED:** `supervisor_inspect_session::local_session_descriptions_match_frozen_metadata_and_transcript_rules` compares source/native metadata, transcript tail, clipping, and error cases; host-relay store tests cover requested-name filtering. |
| `lookupRemoteSessionNames` | `lookup_remote_session_names` registers a temporary waiter, sends a name-only inspection request, filters the reply by host and requested IDs, ignores blank values, and cleans the waiter on completion. **VERIFIED:** `supervisor_mail::remote_session_name_lookup_filters_and_cleans_temporary_route` checks the mailbox, filtering, and route cleanup. |
| `inspectRemoteSession` | `inspect_remote_session` routes the request, waits for the reply, and returns the frozen timeout/cancellation errors. **VERIFIED:** `supervisor_inspect_session` passes 3/3, including bidirectional relay, timeout, and abort cases. |

## Re-pin 4d836f6c5: signed public narration

The source now includes thinking content only when `thinkingSignature` identifies server narration. Rust uses the shared `assistant_narration::is_server_narration_signature`; the local session-description differential compares frozen and native output containing both private and signed thinking, and asserts that only the narration is shown.

## Re-pin 293fea626

- 9e6b9eacd: session inspection imports the shared pi-ai narration classifier; existing public/private inspection proof retains the same interface.
- 20f811c34: remote inspection timeout now says `No inspection reply from host <host>; is its pi server linked to the hub?`; bidirectional source/native inspection exchange uses the new role/peer relay objects with no inner hello.
