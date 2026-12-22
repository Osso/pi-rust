# Idle session unload and wake

User decisions (2026-12-19): pi-server unloads an idle main session after 5 minutes, wakes it when a message arrives, and keeps Supervisor session `b9cc7a05-681d-41e3-9db0-ec786f65be76` loaded unless its per-session keep-open setting is off.

## Requirements

### Idle unload
- [x] A server-owned main session worker is idle when it has no running turn, no pending RPC command, no pending dialog or question, no running or detached sub-agent, foreman or background job, no active `/goal` (not completed and not paused), no active `/loop` entry for the session, no pending `wait_agent`, and no attached client.
- [x] For a managed worker, the daemon applies `goal` status updates after the initial `get_state` snapshot, even without a client. Starting or resuming a goal blocks unload. Completing, clearing or pausing it permits a new idle timer if no other blocker remains.
- [x] The daemon checks for an active loop through the private `get_loop_active` worker query. The worker uses the same current-branch loop entry that it uses to restore a loop. This check does not require host access to a project transcript. If the query cannot return a result, the daemon defers idle unload.
- [x] An attached client (Desktop/TUI observer or controller, or a hub client holding an attachment) keeps the session loaded. Detaching starts the idle timer.
- [x] After 5 minutes continuously idle, the daemon starts the unload attempt. After any [warm idle compaction](idle-compaction.md) attempt and final checks, it stops the worker through `end_worker` and publishes session updates. It keeps all transcript data, job and mailbox rows, and the session remains resumable (`ended`).
- [x] Run warm idle compaction outside the daemon activity lock. Other workers can still unload and wake. Before stopping the worker, recheck its identity and the idle blockers available to the daemon. The worker's active-loop query runs before the compaction attempt.
- [x] Automatic unload skips sub-agent sessions, tool sessions, archived sessions, sessions still starting, and sessions with Keep open enabled.
- [x] A test-only environment variable `PI_SERVER_IDLE_UNLOAD_MS` overrides the idle timeout in milliseconds; the default is 300000.

### Manual unload and explicit stop
- [x] `unload_session {sessionId, runtimeInstanceId}` unloads a server-owned main session without waiting for the idle timer. Apply the automatic idle blockers, including deliverable mail, except that attached clients and Keep open do not block a manual request. Do not change the saved Keep open setting.
- [x] On success, return `{session}` with `status: "ended"` and `unloaded: true`, and publish the updated summary. The session has the same wake behavior as an automatically unloaded session. If another unload attempt for that worker is already running, wait for it: return its success, or run the checks again if it did not unload. Return `busy` if an idle blocker remains and `stale_runtime` if the runtime ID does not match or the runtime changes before unload.
- [x] `stop_session {sessionId}` explicitly stops an unloaded session. Clear `unloaded` and return the ended summary without starting a worker; messages no longer wake it. Stopping a running session still requires its matching `runtimeInstanceId`.

### Keep-open setting
- [x] `keep_open` uses the shared per-session capability storage table `session_keep_open (session_path PRIMARY KEY, session_id, updated_at)`: a row means on, disabling deletes the row. It is additive and does not bump the schema version. Identity, relocation, removal, sub-agent, fork and managed-project rules match the other capability tables.
- [x] `{"type":"set_keep_open","sessionId":"…","enabled":true|false}` and `{"type":"list_keep_open"}` follow the `set_computer_use`/`list_computer_use` command rules: local only, listed sessions only, boolean `enabled`, `session_updated` publication, restart persistence. `list_sessions` summaries carry `keepOpen: true` when the session's own row exists and omit the field otherwise.
- [x] The default is off for all sessions. The configured Supervisor session is set on for each host where it exists; a one-time seed keeps it on across restarts and respects a later explicit disable.
- [x] `list_sessions` summaries carry `unloaded: true` when the session's last stop reason is idle unload. The marker is derived from the persisted stop-reason table, cleared on explicit stop, archive or delete, and cleared when a worker runs the session again. It is omitted otherwise.

### Wake on message
- [x] Only unexpired mail for the main that its inbox can deliver prevents unload or triggers a wake. Mail for a child or an unsupported project payload stays in storage without keeping the main loaded.
- [x] A pending local runtime-mailbox message (`send_agent_message`, including from another session) starts an idle-unloaded resumable main session on the daemon and is delivered by its normal startup mailbox drain. An explicitly stopped or otherwise ended session does not wake.
- [x] An authenticated host main can use `send_agent_message` with the recipient's session ID to send local text through `mailbox.sock` to a running or idle-unloaded project main. The daemon stores the message in the durable host queue before it reports success. Success confirms that the daemon queued the message. It does not wait for a live RPC to the recipient or confirm delivery. Pending mail wakes an idle-unloaded project main, and its startup inbox delivers the original text with the host sender's session ID. This route does not wake explicitly stopped or otherwise ended sessions.
- [x] Cross-host and federated relay mail to a known idle-unloaded resumable main session is stored pending without a `unknown_session` or not-running notice; the daemon starts the session and the normal drain delivers the mail. Unknown, archived, explicitly stopped or otherwise ended sessions keep the existing refusal or notice.
- [x] `send_session_message` to an idle-unloaded resumable main session starts it through the same server-internal resume path, then prompts it as a follow-up. Unknown, explicitly stopped or non-main sessions keep `not_managed`.
- [x] A pending Supervisor request wakes the configured Supervisor session when no worker runs it, so the resident Supervisor request path works while the Supervisor is down.
- [x] The wake path never calls the client-facing `start_session`/`resume_session` control surface, so senders need no `server_control` capability. The existing stop+resume path is used, including for project records marked `stopped:true` (wake looks them up through the saved project record).
- [x] A woken session rebuilds the same recorded system prompt and tool definitions, so the provider cache prefix is byte-identical to the pre-unload request.

### Scheduled self-resume
- [x] Offer the `schedule_resume {at, prompt}` model tool only to a registered main session. It schedules only that session on its host daemon. It does not offer Desktop scheduling or use model polling while waiting.
- [x] Require `at` to be an RFC3339 timestamp strictly in the future with `Z` or an explicit numeric UTC offset. Reject a timestamp without an offset. Require a nonblank `prompt` and save it as the follow-up. A successful call replaces the session's previous pending deadline and prompt; an invalid call leaves them unchanged.
- [x] After the current turn ends, release the worker without waiting for the ordinary five-minute idle timeout. As with manual unload, an attached client and Keep open do not block release; do not change the saved Keep open setting. An active goal also does not block scheduled release. All other idle-unload blockers still apply. The wake time limits [warm compaction](idle-compaction.md) before release. Defer automatic goal continuation while the session waits without pausing, clearing, or completing the approved goal.
- [x] The host daemon persists the absolute deadline and saved prompt independently of the worker. When the deadline is due, consume the schedule by enqueueing one self-addressed main mailbox message with the saved prompt. Do the same for an overdue deadline found on daemon restart. Use normal mailbox delivery and wake under the session's existing permissions. This is a one-message contract, not an exactly-once guarantee for external side effects.
- [x] If an incoming message eligible under the normal main-session wake rules arrives before the deadline, cancel the schedule and handle that message through the normal delivery and wake path. Do not send the canceled follow-up. The `schedule_resume` result tells the model that a message cancels the schedule and that it must schedule again if it still needs the follow-up. An explicit stop, archive, or delete also cancels the pending schedule; none of these actions triggers a scheduled wake.

## Tests
- `crates/pi-coding-agent/tests/server_daemon/idle_unload.rs`: unload after idle, wake by `send_session_message` with identical system prompt and tools, no unload during a turn, attached client or active sub-agent, keep-open prevention and RPC, Supervisor default keep-open, `unloaded` marker and its clear paths, no wake for an explicitly ended session, pending Supervisor request wake, local `send_agent_message` wake, and cross-host `send_agent_message` wake.
- `idle_unload::repeated_manual_unload_joins_the_attempt_that_is_writing_a_summary`: both requests succeed with one summary request.
- `idle_unload::active_loop_prevents_idle_unload`: an active loop prevents idle unload.
- `file_manager_pilot::idle_project_private_transcript_respects_worker_loop`: the daemon respects the worker's loop state without host access to the project transcript.
- `file_manager_pilot::idle_project_session_unloads_without_host_metadata_and_wakes`: a restored busy project settles, unloads despite unrelated host mail, stays unloaded and wakes on a prompt.
- `file_manager_pilot::host_tools_list_and_message_a_running_project_main`: host mail reports success while the running recipient's RPC is blocked. The recipient receives the mail after the block clears.
- `file_manager_pilot::idle_project_marker_survives_daemon_restart`: the idle-unloaded project's `unloaded: true` marker remains visible after a daemon restart.
- `file_manager_pilot::host_main_mailbox_socket_wakes_idle_unloaded_project_main`: a host main sends by session ID to an idle-unloaded managed main. The tool reports success, and the woken main receives the text and the host sender's session ID.
- Storage flag coverage is in `session_control_db::session_flags`.
- `server_daemon::{idle_unload,file_manager_pilot}::scheduled_resume` covers ordinary and managed release, deadline delivery, daemon downtime, early input (including steering mail), goal identity, explicit stop, client refusal and invalid replacements. `session_control_db::scheduled_resume_tests` checks transactional dispatch, rollback, replacement, relocation and cleanup.
