# Supervisor session inspection

Pinned source: `packages/coding-agent/src/supervisor/inspect-session.ts` at `4d836f6c5`. Native implementation: `crates/pi-coding-agent-tools/src/supervisor/inspect_session.rs`; local lookup: `crates/pi-coding-agent-storage/src/core/session_inspection.rs`.

| Source behavior | Native mapping and proof |
| --- | --- |
| `describeSession` and local `lookupSessionNames` | Storage filters metadata by the requested IDs. `suite_core_3::supervisor_inspect_session::local_description_*` covers the message tail, public narration, clipping, lossy decoding and invalid JSON. `session_inspection::memory_tests` measures peak RSS on a synthetic transcript. |
| `lookupRemoteSessionNames` | `lookup_remote_session_names` registers a temporary waiter, sends a name-only inspection request, filters the reply by host and requested IDs, ignores blank values, and cleans the waiter on completion. **VERIFIED:** `supervisor_mail::remote_session_name_lookup_filters_and_cleans_temporary_route` checks the mailbox, filtering, and route cleanup. |
| `inspectRemoteSession` | `inspect_remote_session` routes the request and waits for a reply. `remote_inspection_timeout_and_abort_return_pinned_errors` covers timeout and cancellation; `inspect_session_tool_dispatches_remote_host_requests_through_the_relay` covers remote dispatch. |

## Re-pin 4d836f6c5: signed public narration

Rust uses `pi_ai::is_server_narration_signature` to include public narration. `local_description_shows_public_narration_and_clips_tool_results` checks that private thinking is omitted.

## Re-pin 293fea626

- 9e6b9eacd: session inspection imports the shared pi-ai narration classifier; existing public/private inspection proof retains the same interface.
- 20f811c34: remote inspection timeout now says `No inspection reply from host <host>; is its pi server linked to the hub?`; bidirectional source/native inspection exchange uses the new role/peer relay objects with no inner hello.
