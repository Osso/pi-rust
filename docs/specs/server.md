# Pi server

Pi server provides a local session host and an optional hub for remote machines. The Rust implementation lives in `crates/pi-coding-agent/src/cli/server_*.rs`.

See [Pi server device listener](server-device-listener.md) for signed HTTP access through a Cloudflare Tunnel.

## What it must do

### Process and wire format
- [x] Encode one JSON object per line and decode fragmented JSONL object frames.
- [x] Encode and decode representative IPC frames in both directions.
- [x] Ignore blank lines, accept CRLF, and report malformed or non-object frames.
- [x] Reject an incoming frame above 64 MiB with the frozen error text.
- [x] Resolve `$XDG_RUNTIME_DIR/pi/server.sock` and host identity from the configured environment.
- [x] Reject an output frame above 64 MiB with the frozen error text; include pending output bytes in the aggregate queue limit.
- [x] Fail with the frozen error when `XDG_RUNTIME_DIR` is missing or empty.
- [x] Create the socket directory with mode `0700`. Create the socket with mode `0600` even if the inherited umask removes owner permissions. Do not change the socket mode after binding.
- [x] Leave the daemon's umask unchanged throughout a successful or failed bind, including for concurrent file creation. Report bind startup failures without retrying with a shared umask.
- [x] Start listening on the newly bound socket before the bind worker reports success. Do not reopen or listen again on the socket during handoff.
- [x] Remove a stale socket on restart, refuse a live socket, and refuse to replace a regular file.
- [x] Support the local socket daemon and the `--stdio` / `--link` stream connectors; close the connector when either the socket closes or the client closes stdin or stdout.

### Native Windows spoke (2026-12-12)

- Native Windows targets headless workers. Interactive terminal startup reports that raw mode is unavailable. Worker children use Windows process handles for cancellation, not Unix signals. Files created in a private profile inherit directory permissions.
- [x] Run `pi server`, `pi server --stdio`, `pi server --link` and RPC workers natively without WSL. Connect to the hub through `server.hubCommand` using the same JSONL frames as Unix (`windows_subagent`).
- [ ] Handle console interrupt, break and close. Reject configured cross-user federation on Windows.
- Use Git for Windows `sh.exe ./deploy.sh C:/absolute/prefix` to build and install `bin/pi.exe`. This does not start a service or change the user profile.
- [x] Resolve relative Windows worker paths against the selected cwd. Accept either separator, preserve drive and UNC roots, and distinguish hard links by file identity (`windows_paths`).
- [x] Verify a routed tool worker and a remote subagent that returns a result to its parent. Use private test data and a separate hub, not the running user service (`windows_spoke`, `windows_subagent`).
- Windows workers reject file-secret prompts and shared Claude account state when Unix file protections are unavailable. A requested Bubblewrap profile must not run unconfined.
- On Windows, run local Bash and unnamed Pyrun calls in the foreground when Git Bash or a Pyrun JSONL runner is available. Keep permission and sandbox checks. Do not offer background handoff or promise restart survival. Persisted named Pyrun sessions and explicit detached evaluations must return errors.
- Windows file tools use native file handles. Detached payload launch must fail before execution when the runner cannot persist identity before releasing the payload.
- [x] Use a named pipe derived from `LOCALAPPDATA` instead of a filesystem socket. Reject duplicate listeners and carry bytes in both directions for the same user (`windows_pipe`); keep the JSONL protocol (`windows_subagent`).
- [ ] Limit pipe access to the owner, reject remote clients and use the same transport for Supervisor wake and the resident console. These cases lack Windows runtime proof.
- [ ] Reject `session_grants` on a non-Linux server. The grant daemons and attestation service are Linux-only.
- [x] Match a Windows worker by PID and process creation time. Keep `startTimeTicks` within the wire format’s safe integer range (microseconds since the Unix epoch). An exited process or a reused PID must not match (`windows_process`).

**Windows proof limits (2026-12-12).** `windows_spoke` exercises a routed tool worker. `windows_subagent` checks a child’s file write and its reply to the parent, and separately checks Git Bash and the unnamed Pyrun adapter. The adapter test uses a PowerShell JSONL fixture, not `pyrun-jsonl`. `windows_process` checks a real exit and a mismatched creation time, not forced PID reuse.

### Session attestation socket

- [x] On Linux, bind the abstract Unix stream socket `@pi-attest-<uid>` independently of `server.sock`. If the name is unavailable, report the bind error and leave attestation unavailable. Serve one JSON line per connection, with a 4 KiB request limit and a two-second deadline. A slow or malformed client does not delay other clients.
- [x] Verify process identities with `/proc/<pid>/stat` start times and parent links, against worker identities captured at spawn and recorded background runner identities for server-managed sessions. Read session labels and lifecycle state from the control DB. See [Session grants — Identity](session-grants.md#identity-pi-rust) for the wire format and tests.

### Federation socket

- [x] Optionally bind a separate `0660` socket for mailbox-only cross-user federation in a provisioned shared-group directory. Authenticate with kernel peer credentials and an explicit allowlist; never dispatch normal server commands on that socket. See [Server federation](server-federation.md).

### Protocol and sessions
- [x] Require protocol version 1 in `hello`; return the frozen host, home, instance, feature, and question-store fields.
- [x] Handle session start, stop and attach. Detach returns `{detached:true}`.
- [x] Set and list the per-session computer use flag (`set_computer_use`, `list_computer_use`, `computerUse` in `list_sessions`). See [Computer use](computer-use.md).
- [x] Route `fork_session {sessionId, entryId}` and `clone_session {sessionId}` with the same optional `hostId` as other session administration commands. Read the persisted source without modifying it, including when a worker owns it. Fork before the selected user entry and return `{session, text}`; clone at the persisted leaf and return `{session}`. Both create a new transcript with the session-manager branch writer and start and register a new worker in the source cwd. Missing required strings return `invalid_request`; unknown sessions or entries return `not_found`. Inner identity-changing RPCs remain rejected.
- [x] Route `import_session {path, cwd?}` with optional `hostId`. Require an absolute `.jsonl` path on the destination machine, copy the transcript with the runtime import filename and copy rules, and resume a separate server worker in the supplied cwd or the header cwd. Preserve the source and return `{session}`. Reject absent or relative paths, invalid session files, and session IDs already listed on that machine with `invalid_request`, nonexistent files with `not_found`, and inner `import_session` RPCs with `identity_change_rejected`.
- [x] Verify worker and attachment cleanup across client disconnect, worker exit, and daemon shutdown. A controller that disconnects without detaching releases control, while a live controller makes a second one fail with `controller_busy`. A worker killed outside the daemon lists as `ended`, its attachment is released (`not_attached`), and it resumes on a new runtime that earlier attachments do not reach until they attach again. `server_daemon::owned_restore::abrupt_controller_disconnect_releases_control_and_killed_worker_resumes` covers both. SIGTERM shutdown is covered by
  `server_daemon::owned_restore::daemon_sigterm_preserves_running_pyrun_and_reopens_interrupted_session`.
- [x] Install the SIGTERM and SIGINT handlers before binding any socket, so a signal that arrives as soon as the socket appears still shuts the daemon down cleanly (exit 0, socket removed) instead of killing it (`server_daemon::shutdown_relay::daemon_handles_sigterm_sent_as_soon_as_its_socket_appears`).
- [x] Tool-owner stop finishes before daemon shutdown.
  `server_daemon::crash_restart::native_gap_tool_owner_stop_finishes_before_daemon_shutdown`.
- [x] Record owned sessions and cwd in `server-sessions.json`. For project files, forgetting a record removes it from automatic restore by marking it `stopped`, retaining its file, name and directory for manual resume. For ordinary sessions, reopen those still ended on server startup, continue interrupted turns, and forget sessions explicitly stopped or that exit normally. Invalid owned-session files warn and act as empty until the next change.
- [x] When an owned session's worker exits with a failure status or a signal while the server still owns it, log its pid, exit status and the last 4 KB of its stderr to the daemon's stderr, then reopen it after 1 s, or 4 s after a second crash. A third crash within 10 minutes logs that the session is not restarted and forgets it from `server-sessions.json`. Workers ended by daemon shutdown are not restarted. `server_daemon::crash_restart::crashed_session_workers_are_logged_restarted_and_then_given_up` covers this.
- [x] Restore up to four owned sessions concurrently. Do not wait for an earlier slow handshake before starting the next session when another slot is free. Keep ownership records for successfully registered or already managed sessions and remove failed unregistered sessions.
- [x] Resolve the default worker executable path once at daemon startup. If the executable is replaced while the daemon runs, new default workers launch the replacement at the same path.
- [x] At daemon startup, read `server.workerExecutables` only from global settings. If present, it must be an object with absolute path strings as values. Match keys literally; do not normalize IDs or check files at startup. Reject malformed settings before listening, including a global settings file that is not valid JSON (`pi server: global settings: <parse error>`, exit 1).
- [x] For an existing, ended non-project session, `start_session` and daemon restore launch the executable mapped to its exact session ID. New sessions and unmapped IDs use the normal launcher. Do not accept an executable from a client frame or project settings, interpret a shell command, or retry with another executable. Set `argv[0]` to `pi-rpc` for mapped native workers and for default workers of the dedicated `pi-rust` binary (including launches through `libexec/pi-rust/pi`). Preserve the executable path as `argv[0]` for canonical unmapped `pi` workers. A shebang interpreter or wrapper can replace `argv[0]` when it starts another process. Keep the normal RPC arguments and verify the session ID reported by the worker.
- [x] For a mapped POSIX worker that is absent (`ENOENT`), cannot execute (`EACCES`), or has no executable format (`ENOEXEC`), match the shipped compiled Bun server's `start_session` response and owned-session restore warning exactly. Do not substitute the POSIX Node wrapper child's `execve` stderr or synthesize a stack. This selection applies only to those mapped launch failures; it does not change the normal launcher. [Exact frames and warnings](../../crates/pi-coding-agent/tests/support/mapped-launch-bun.json).
- [x] Project workers appear after `get_state` validates their identity and file. Once an ordinary resumed worker is reserved, list its requested session ID with `owner: "server"` and `attachment: "rpc"` while it loads, before its first `get_state` reply. Still require the actual reported session ID to match; reject mismatches, terminate the worker, and remove the failed restore reservation.
- [x] (2026-12-11) A restore that fails after the daemon has signalled shutdown keeps the session's owned-sessions record, so the next start restores it; the daemon logs `keeping session <id> for the next start: <error>`. A systemd control-group stop sent SIGTERM to the restoring worker, and that failure made the next daemon forget the session (incident 2026-12-11 15:01, agent-server). Restore failures before shutdown still remove the record. Test: `server_daemon::owned_restore::daemon_stopped_during_restore_keeps_the_session_for_the_next_start`.
- [x] A new session started by `start_session` is never listed as `owner: "external"`. While its worker starts, before `get_state` reports its session ID, listings and updates omit the directory entry whose PID is that worker's. Once the worker is installed, the daemon publishes an update with `owner: "server"`, `attachment: "rpc"` and its `runtimeInstanceId`. `server_worker::a_starting_worker_session_is_hidden_until_its_session_id_is_known`.
- [x] Attachments include RPC state, messages, agents, pending dialogs and runtime identity. The `get_messages` reply fixes the event sequence watermark and pending dialogs. Replay starts with the next event, even when it arrives in the same pipe write as the reply (`attach_replays_events_in_the_same_pipe_write_after_the_messages_reply`, 2026-12-12).
- [x] (2026-12-12) An observer's `get_messages` must match the snapshot if the session has not changed. Echo the command ID in the nested RPC reply if supplied. Otherwise omit it. For a tool result with 262,144 numeric values, `large_message_replies_bound_daemon_peak_memory_on_attach_and_rpc` limits Linux daemon peak RSS growth to less than 32 MiB from before attachment through both replies.
- [x] Forward `message_update` events to server clients at most once per 100 ms per session (10/s), latest first, and without `assistantMessageEvent.partial`; keep the other `assistantMessageEvent` fields. Send a held update before the next event of that session (`message_end`, `tool_execution_start`, `agent_end`, ...) and when its interval ends, so order and the final message are exact. `--mode rpc`, print mode and the TUI are unchanged. Reason: incident 2026-12-10, where a ~6,000-delta reply sent the full message twice per delta and overflowed the 64 MiB hub-link output queue. `server_worker::tests::a_long_streamed_reply_reaches_server_clients_as_bounded_updates_ending_in_the_final_message`, `server_worker::tests::a_held_message_update_is_sent_before_the_next_event_and_when_its_interval_ends`.
- [x] `server_worker::tests::holding_a_large_tool_update_bounds_peak_memory` limits peak RSS growth to less than 32 MiB for 131,072 argument values, from parsing through delivery to one client's in-process queue on Linux. It checks the delta, count, last value and omitted `partial`.
- [x] A buffering client receives no live events. After the snapshot, replay the same sequenced frames as live clients, starting at `firstSequence` (`live_and_buffered_clients_receive_the_same_ordered_events_after_the_watermark`).
- [x] When the controller answers or cancels a pending dialog, notify attached observers with a sequenced `extension_ui_dismiss` containing only its type and ID. Do not include the answer or change session control.
- [x] When a worker exits with commands pending, answer each with `{type:"response", command:<its command>, success:false, error}`, where `error` is the worker's stderr, or `RPC worker exited` when the worker wrote none (`server_worker::tests::a_silently_exiting_worker_fails_the_pending_command_with_its_own_name`).
- [x] Include open `select`, `confirm`, `input`, and `editor` requests in late-attach snapshots until response, dismissal, or worker exit; keep `questions` in `list_questions`.
- [x] Observers can use only read-only RPC commands; all nine read-only commands (including `get_fork_messages`) succeed, `set_model` fails `read_only`, and the four identity changes fail `identity_change_rejected` before the read-only check.
- [x] Publish session and question revisions.
- [x] For ordinary sessions, include optional main-thread `model` as `"<provider>/<modelId>"` in `list_sessions` and `session_updated`, after `sessionPath` and before `agents` and `supervisor`. Use the existing resumable metadata (non-archived, nonresident main sessions with messages), omit the field when its model ID is absent or empty, and never substitute an agent snapshot model. A stored ID without a provider renders `"undefined/<modelId>"`. Linked hubs retain the field and its order.
- [x] A direct summary lookup matches only the exact active session ID. It includes tool and child sessions and does not reconcile unrelated sessions. For duplicate paths, use the newest directory row and the last eligible resume row in query order.
- [x] Live server-owned summaries include `turn: { busy, since }` between `runtimeInstanceId` and `sessionPath`, with `busy` first and `since` second. Initialize `busy: false` and set `since` to the worker startup time. Change the state and UTC millisecond ISO timestamp only on `agent_start` (busy) or `agent_settled` (idle) when `busy` changes. `agent_end`, repeated starts/settles, and queued goal continuations do not reset that timestamp. Heartbeat `status` and `lastActiveAt` are independent.
- [x] Omit `turn` from all external and ended summaries, including the empty-session stop fallback. Explicit lists and direct start/attach replies use the same turn projection. The existing `session_updated` publisher detects changes in the summary, and linked hubs preserve the field and its order; no new RPC event, revision rule, or protocol version is introduced.
- [x] Include nonterminal agents with activity and optional model in summaries of live sessions, and mark the configured Supervisor with `supervisor:true`. Limit `session_updated` emissions to one per session every two seconds without delaying removals or explicit lists.
- [x] Repeated polls must not reread completed, failed or aborted agent payloads on live session paths. Preserve creation order, omit invalid JSON and records without a lifecycle, and drop an agent from the next poll when it finishes. Existing v15 databases must gain the same behavior on open (2026-12-12, `server_daemon::slow_update_poll::active_agent_polls_do_not_reread_terminal_history`).

### Shared project models

- [x] All project workers use the same host `proxy` catalog and login. Publish model metadata and an inference socket in the private server runtime directory. Mount the model runtime directory read-only for every project. Resolve the login on the host at request time, including after rotation. Never copy credentials, provider headers, other providers or the host settings file into a project. Only forward model inference POSTs to the configured proxy. Leave ordinary sessions unchanged.

### Managed daemon shutdown

- [x] On Linux daemon stop, close stdin for each managed project RPC worker instead of sending it `SIGTERM`. Wait for the worker to exit cleanly before the daemon exits, so the worker retires its listener before the next daemon restores the session. The daemon still sends `SIGTERM` to ordinary workers.
- [ ] The host systemd service must set `KillMode=mixed` so the initial `SIGTERM` goes only to the daemon. The daemon controls worker shutdown.

### Managed project selection

- [ ] Include the main-thread model reported by the worker and summaries of its active (nonterminal) subagents in live managed project session entries in `list_sessions` and `session_updated`. Clients do not need to attach to the session to receive either field. Expose only the public subagent summary fields, including activity and an optional model, not the private agent payload. Leave stopped managed project session summaries unchanged.

- [x] On Linux, when `deploy.sh` atomically replaces the host executable, running managed project workers retain their registered identity until the server restarts. During that interval, host-to-managed and managed-to-host mail delivery, managed preferences and model catalog access, and Supervisor routing continue to work without restarting or re-registering the workers.

- [x] On a Linux server with the managed pilot enabled, a local fresh main `start_session` can select a registered `projectId` instead of `cwd`. Launch in `/home/osso/<projectId>/src` through the project launcher. Only the launcher resolves the registered account. Return `projectId` on managed session summaries and preserve it on automatic restore. Reject session files outside the selected project. Do not infer membership from ordinary host paths.

- [x] `preview_project_move` identifies the selected live main by session and runtime ID. Show the directory, destination and affected sessions before moving anything. Only local managed Linux servers may preview. Select an ordinary running main in a real directory below `~/Projects` or `~/.worktrees`. Include listed sessions in nested directories and preserve their relative paths. Exclude Syncthing, external writers, busy sessions, compaction, background jobs and active children. A new project uses `src`; an existing project uses a separate directory named after the source.

- [x] `project_move` requires the same inputs and `planId` from preview. Recheck eligibility and affected runtimes. Return `stale_plan` if the plan changed. Stage full histories including descendants outside the checkout. Transfer the directory without merging, transfer histories under the project account, archive host main sessions, then reopen previously running sessions only. Report partial failures without replaying writes.
- [x] On same-host project move or restore, transfer the prior archived computer use flag to the validated managed session path and matching session ID in the host control DB. See [Computer use](computer-use.md#flag-storage).

### Managed project preferences

- On Linux with the managed pilot enabled, publish selected model, display, queue and transport preferences and typed child-agent profiles at daemon start. The launcher mounts `preferences.json` read-only. Managed workers require it at startup and apply it over private settings without changing the private file. Never publish host grants, server configuration, authentication, approval policy or the control database.
- The launcher mounts the shared skills, prompts and rules read-only at the normal agent paths and their canonical paths. Preserve normal main and child rule scopes.

### Managed project messages

- A registered host main can send local main-to-main text to a running managed main by session ID. Authenticate the sender against its registered worker PID and the host UID. Check the daemon's live managed directory before applying host archive rules. The managed worker must acknowledge enqueue in its private mailbox. Do not convert the message to a user prompt or require a controller. Reject direct client calls to the internal delivery command.
- The host `list_sessions` tool reports running managed mains as eligible to receive, even if the host has an archived pre-move record with the same ID. Do not list stopped managed sessions as live or route to them through the managed route.

- Managed workers use only their RPC pipes. On stdout they send `{type:"worker_request",id:<uuid>,method,payload}` (1 MiB maximum including LF). The daemon replies on stdin with `{type:"worker_response",id,success,data?,error?}`. It can send `{type:"worker_event",channel,frame}` to a channel subscriber. Route both during startup and normal operation. EOF closes subscriptions and cancels pending requests. Never publish worker requests as session events or accept them from ordinary workers. Attached clients cannot inject replies, events or mail.
- [x] The daemon sends `bind_computer_use` at startup to managed project workers and remote children. Both can request `computer_use` privately. This is the only worker request available to remote children. Reject client attempts to bind the pipe. Use the registered worker and validated managed session identity to resolve live effective permission for the managed main and its local subagents at every depth before each Bash or Pyrun launch. See [Computer use](computer-use.md#tool-processes).
- `mailbox_list {}` returns an array of live main directory entries across projects and the host. Use the daemon registry and host PIDs, not worker-side PID checks. Exclude tool workers, Supervisor and incomplete registrations.
- `mailbox_send {recipientSessionId,body,threadId?,toHost?}` takes the sender identity and project from the registered worker on that pipe. For a managed recipient, use `receive_project_mail` and wait for private mailbox enqueue. For a host recipient, require a live main listener and enqueue with `project-mail:<project>`. Refuse unavailable recipients with `Recipient main is not running`. Allow only ordinary text, not files or privileged message types.
- For another host on the same hub, `toHost` queues mail in the daemon's [host relay](host-relay.md), not the private worker database. No worker-supplied sender host or federation address is accepted. Incoming main-to-main relay text uses the registered project worker's private mailbox, including after a managed move.
- `mailbox.sock` accepts only host `action:list` and `action:send`. It no longer accepts project-originated mail. The worker needs no hub settings or host database access.

### Managed worker hub relay

- Managed remote tools and children use the same pipe. `hub_open {}` returns `{channel}`; `hub_frame {channel,frame}` sends one hub frame and returns its protocol response over `worker_event {channel,frame}`; `hub_close {channel}` ends the channel. The daemon uses the ordinary server command path, including spoke forwarding and the target-side computer use checks for remote tools and children. Hub frames reach the worker in daemon emission order. The worker needs no `server.hub` setting, hub socket, or grant store. Pipe close or `hub_close` deregisters the hub client and releases its attachments.
- Keep channels bound to the worker that opened them. Except for `hello` and local `list_machines`, allowed frames must name a remote `hostId`: `start_session` for a tool or a fresh child, and `attach_session`, `session_rpc`, `stop_session`, and `detach_session` only for sessions started on that channel. Keep the existing restrictions on private RPCs.
- [x] Allow local `list_machines` on the channel so the child dispatcher can subscribe to `machine_updated` for its link. Do not forward `list_machines` to another host.
- For a remote tool start, the daemon continues to overwrite the `caller` host and session with its own host and the registered worker's session ID, and to inject `toolOwner` from the worker's host-side process identity. For either start, the daemon removes any worker-supplied `grant` and injects only the held grant for the registered worker's session and target host, if one exists. Do not forward a worker-supplied `toolOwner` or issue a new grant.
- [x] For a fresh remote child `start_session`, require `parent: {hostId, sessionId, agentId}` with nonempty strings without `/`. The parent host must match the daemon host, and the parent session must match the registered worker on the pipe. Reject a child request that includes `caller`, `toolSession`, or `resumeSessionId`.
- [x] Through the same channel, attach to the new child, send one `prompt` via `session_rpc`, wait for `agent_settled`, and return the child's reply to the parent from the `get_messages` RPC response.

### Managed project Supervisor relay

- [ ] On Linux, when the managed project pilot is enabled, the host daemon exposes `supervisor.sock` in the existing read-only `project-models` mount. The relay is available independently of proxy configuration.
- [ ] Use kernel peer credentials to match the caller's UID to the project in `/etc/pi-projects/projects`. Accept a request only if its session is registered with the daemon as a managed session for that same project.
- [x] Route only goal reviews, advisory requests and questions through the host's Supervisor settings and control DB. Register a temporary host mailbox for each request before submission. Preserve the project session ID, return the decision to the requesting connection and retire the listener after the wait. Do not forward approval requests or mount the host settings or control DB in the project.
- [ ] If the project client disconnects while a request is pending, cancel that request on the host. See [Supervisor client](supervisor-client.md#linux-managed-projects) for client routing.

### Project quotas

- [x] `create_project` uses the same local hub restrictions, limit fields and effective read-back as `set_project_quota`. The host allocates the account and creates an empty `src` directory. Never retry creation automatically.

- [x] On a Linux server with the managed pilot enabled, accept `list_project_quotas` and `set_project_quota` over the local server connection without attaching a session. Reject hub-link clients and foreign host targets before forwarding or invoking the helper.
- [x] `set_project_quota` takes a mapped `projectId` (lowercase ASCII letters, digits and non-leading hyphens), `diskMaxBytes`, `memoryHighBytes` and `memoryMaxBytes`. Byte counts must be integers from 1 through 9,007,199,254,740,991. RAM limits also accept explicit `null` for unlimited. The host validates the requested limits. Ignore extra fields; the caller cannot select the UID, directory or executable.
- [x] `list_project_quotas` and `set_project_quota` return the host helper's current `projects` list, not the requested limits. Rows contain `projectId`, `uid`, `diskUsedBytes`, `diskMaxBytes`, `memoryCurrentBytes`, `memoryWorkingBytes`, `memoryHighBytes` and `memoryMaxBytes`. Unlimited limits read as `null`. Working memory is an estimate; current memory includes cache. Report refusals and read-back failures without retrying writes.
- [x] Quota lists and write read-backs include the host helper's current `accountQuotas` array alongside the unchanged `projects` array. Account rows contain `user`, `uid`, `diskUsedBytes` and `diskMaxBytes`. Report the effective limits, not the requested values.
- [x] Accept `set_account_quota` only on the local Linux pilot connection, without requiring a session. Reject hub-link clients and foreign host targets before forwarding or invoking the helper. Require `user` to be exactly `allison` and `diskMaxBytes` to be an integer from 1 through 9,007,199,254,740,991. The caller cannot select the UID or set memory or inode limits.
- [x] Reject a limit that leaves less than 5 GB (5,000,000,000 bytes) above current disk use. Set both the soft and hard disk limits to `diskMaxBytes` and leave inode limits unchanged. Report refusals and read-back failures without retrying writes.

### File Manager pilot

- [x] Enable the pilot on one Linux server only when its trusted global settings set `server.fileManagerPilot` to `true`. The pilot is off by default. Project settings and request fields cannot enable it. Leave existing sessions and sessions outside the managed directory unchanged.
- [x] For a fresh `start_session` with cwd `/home/osso/file-manager` or a descendant, launch `sudo -n /usr/local/libexec/pi-project-launch file-manager <relative-path> -- --mode rpc [--name <name>]`. Pass `.` for the root and a path relative to the root for a descendant. Pass arguments separately. Do not change to the requested cwd on the host. The launcher resolves and validates symlinks.
- [x] Support `list_sessions`, `attach_session`, and `stop_session` for pilot RPC sessions. Do not create a host control DB session row. See [managed project messages](#managed-project-messages) for the host tool directory and delivery rules.
- [x] Persist pilot restore records outside the host control DB. On hub restart or pilot worker crash, automatically reopen the same session ID and transcript in the same project directory through the fixed File Manager launcher. Verify that the worker reports the original session ID. Only the hub can initiate automatic restore. Do not use the ordinary worker launcher as a fallback.
- [x] Apply the ordinary owned-worker crash policy: retry after 1 s for the first crash and 4 s for the second, and give up on the third crash within 10 minutes.
- [x] If an automatic restart after a managed worker crash fails, retain the project record as stopped so the daemon does not restore it automatically on startup. After the launch failure is resolved, `start_session` with the saved `resumeSessionId` and matching cwd must reopen the same session ID and transcript in a new runtime instance.
- [x] A successful `stop_session` marks the project record stopped. List it as ended and do not launch it on hub restart. Resume by the saved session ID and matching cwd, never by a caller-supplied file. `restart_session` preserves the same file and ID.
- [x] Reject unknown resume IDs, fork, clone, tool-session starts and child-session starts for the pilot.
- [x] Reject imports into the pilot root, whether the cwd comes from the request or the session header. Ordinary persisted sessions still restore.

### Questions and hub

- [x] `answer_question` accepts [answer images](ask-questions.md) for live and inbox questions. Require each image to match both a question and an answer key. Reject invalid attachments with `invalid_answer` and conflicting retries with `already_resolved`.
- [x] List each server-session `ask_questions` call only by its dialog ID while its worker shows the dialog. Update its review from `supervisor` to `escalated` when the Supervisor escalates it. List every stored question past Supervisor review (TUI requests marked `inbox: true` and RPC requests alike) unless a running worker on any connected machine still shows it as a dialog with the same session and tool call ID. When the dialog disappears or its spoke inventory becomes stale, restore the stored question to the list and publish the update. After a worker restart, the stored question stays answerable, and its answer reaches the session through the reply route. `server_question_utils::escalated_rpc_questions_reach_the_inbox_once_their_dialog_is_gone`; `server_daemon::hub_links::hub_lists_escalated_question_once_while_spoke_dialog_is_live` (user report 2026-12-09).
- [x] A question posted to the Supervisor has `review:"supervisor"` in the originating session's direct entry. Only `none` and `escalated` are user inbox entries; answering through `session_rpc` removes the direct entry and publishes the change.
- [x] Accept safe retries of identical direct answers and reject conflicting answers.
- [x] Cancel unanswered questions when their worker ends.
- [x] Route commands and events between hub clients and linked spokes.
- [x] Report each machine's `home` in `hello`, `list_machines`, and `machine_updated`; a spoke includes its home in `link_hello`, and the hub keeps that value while the spoke is offline.
- [ ] In `list_machines` and `machine_updated`, the hub's own machine record may include `disk: {totalBytes, availableBytes}`. Use `statvfs` on the filesystem that contains the hub's home directory. `totalBytes` is the total capacity in bytes; `availableBytes` is the number of bytes available to non-root users. These values do not report project or account quotas. Omit `disk` if the sample is unavailable and from all spoke records.
- [x] `list_directory { hostId?, path }` lists one absolute directory level on the selected machine, includes hidden entries, sorts by UTF-16 code units, follows directory symlinks, and returns at most 500 entries. Missing paths use `not_found`; non-directories use `not_a_directory`; relative paths use `invalid_request`.
- [x] On Linux, report whole-percent CPU and memory load in machine entries, send spoke `link_load` frames on link acceptance and every five seconds, and omit load for offline spokes.
- [x] Detect a dead hub link. A spoke sends `heartbeatMs` in `link_hello`; a hub that receives it echoes `heartbeatMs` in `link_hello_ack`. With the field negotiated, each end sends `link_ping` every 5 s and closes the link after 20 s with no bytes from the peer. The hub then marks the spoke offline; the spoke ends its connector (SIGTERM, then SIGKILL after 5 s) and relinks with its usual backoff. Peers that do not send the field keep the old behavior (incident 2026-12-10 11:53–12:37: a half-open aso link stayed unnoticed for 44 minutes). Test: `server_remote::spoke_relink::a_silent_hub_link_is_closed_and_relinked`.
- [x] `pi control send --pid` and `pi control restart --session-id` reach a session that `pi server` runs through the local daemon socket, not SIGHUP (an RPC worker treats SIGHUP as shutdown: the message stayed queued, the worker died, and each restart counted as a crash until the daemon dropped the session; QA r109 a40040, user-approved 2026-12-09). `send_session_message {sessionId, message}` prompts the owned worker with the message as a follow-up; `restart_session {sessionId}` stops the worker cleanly and reopens its session, which is not a crash. Both answer `not_managed` for sessions the daemon does not own (and tool sessions); `pi control` then keeps the old queue-and-signal path, as it does when no daemon listens. Tests: `server_remote::control_commands::control_send_prompts_a_server_session_through_the_daemon`, `server_remote::control_commands::control_restart_reopens_a_server_session_without_counting_a_crash`.
- [x] Remote child workers start, attach, accept one prompt, report `agent_settled`, and stop when complete. Parent restart reattaches a live worker without sending a second prompt.
- [x] A local grant cleanup error must be reported but must not prevent stopping the completed child by its runtime ID or removing its restore record (2026-12-12, `server_remote::spoke_relink::a_completed_child_stops_even_when_local_grant_cleanup_fails`).
- [x] A relinked spoke has forgotten the hub's attachments, so a remote child's events stop. The dispatcher subscribes its hub connection to `machine_updated` with `list_machines` after it attaches. When the child's host goes `offline` and then `online`, the dispatcher reattaches before its next `session_rpc` and ends its wait for `agent_settled`. It then reads `get_state`: while `isStreaming` it waits again, otherwise it reads `get_messages`. A child that settled while unlinked therefore completes instead of staying running (incident 2026-12-10). Test: `server_remote::spoke_relink::a_remote_child_that_settles_while_its_spoke_is_unlinked_still_reports_its_reply`.
- [x] A remote child keeps running when its spoke daemon restarts: the spoke restores the child's worker, and the parent reattaches after the spoke relinks and receives the reply. Test: `server_remote::spoke_relink::a_remote_child_survives_a_restart_of_its_spoke_daemon`.
- [x] A hub daemon restart closes the parent's hub connection and drops its attachments. The dispatcher does not fail the child: it opens a new connection over the same route, subscribes to `machine_updated`, and reattaches the same child session, then reads `get_state` as after a relink. It retries with capped, jittered exponential backoff (250 ms to 5 s) while the hub connection is closed or cannot open, or the hub reports the host `machine_offline`, for at most 5 minutes; other errors fail the child. A connection the parent closed itself is not reopened (incident 2026-12-10 17:53, hub restart failed two `host=aso` children). Test: `server_remote::hub_restart::a_remote_child_survives_a_restart_of_the_hub_daemon`.
- [x] Remote child `start_session` accepts optional `rootRef: "<host>/<session>"` alongside `parent: {hostId, sessionId, agentId}`. The dispatcher sends its stored root, and the target persists it before exposing the new worker. Older dispatch frames without `rootRef` use the direct parent. Resumed workers keep their stored root. Tests: `session_attestation::dispatch_root_is_persisted_across_two_generations_and_legacy_sender`, `remote_child_grants::remote_child_grants_follow_exact_delivery_and_revocation_lifecycle`.
- [x] Remote tool workers use `start_session` with `toolSession: true`, control attachment and `session_rpc` `call_tool`. Cache them by caller session/agent, host and cwd. Main shutdown or an aborted/failed remote request closes them. They do not appear in ordinary session summaries or updates, and are not reopened after a daemon restart. Start, attach and stop replies retain their worker summaries; cwd `~` resolves to the target's home.
- [x] (2026-12-10) The daemon starts a tool worker with `--tool-session` and persists `tool_session = 1` on its control-DB `session_metadata` row when it registers the worker. The worker's own metadata writes keep the marker. A stopped or ended tool session therefore stays out of `list_sessions`, also after a daemon restart. A `--tool-session` worker ignores mailbox and shared-channel wakes (inbound runtime coordination is off), so a detached-job notification or channel post never starts a model turn; `call_tool` still runs tools. It keeps its mailbox listener, heartbeat and SIGUSR2 handler, so while it runs it reports `running`, the empty-session sweep keeps its row, and a wake signal cannot terminate it (QA r133). Tests: `server_daemon::tool_sessions::a_stopped_tool_session_stays_out_of_listings_after_a_daemon_restart`, `server_daemon::tool_sessions::a_tool_session_worker_ignores_mailbox_and_channel_wakes`, `server_daemon::tool_sessions::a_running_tool_session_stays_live_and_keeps_its_row_when_another_worker_starts`.
- [x] (2026-12-10, user-approved) A remote tool `start_session` sends `caller: {hostId, sessionId, agentId}` for the calling agent (`agentId` `main` for the main agent). The target accepts `caller` only with `toolSession: true` and the `parent` rules (non-empty strings without `/`); otherwise it returns `invalid_request`. It persists the caller as `pi-host://<host>/<session>/<agent>` in the nullable `session_metadata.tool_caller` column when it registers the worker. Older targets ignore the field; older control DBs gain the column when they open. A detached job of that tool session mails its terminal notice to the caller (see [host relay](host-relay.md)) (QA r133 finding C). Test: `server_daemon::tool_sessions::a_tool_session_stores_its_caller_and_refuses_a_malformed_one`.
- [x] A cached tool worker survives a relink of its spoke, but the spoke has forgotten the hub's attachment. When `call_tool` fails with `not_attached`, attach once more and retry the call. A failed attach or retry closes and evicts the cached worker like other failed requests (incident 2026-12-10). Test: `server_remote::spoke_relink::a_remote_tool_call_after_the_spoke_relinks_reattaches_its_cached_worker`.
- [x] A cached tool worker is stopped at most once: when an aborted call and main-session shutdown both close it, the second closer waits for the first `stop_session` instead of sending another (which failed with `not_managed` or a closed hub and printed two `Failed to stop remote tool session` lines; QA r134 #4, 2026-12-10). Test: `remote_tool_close::shutdown_during_an_aborted_remote_call_stops_the_worker_once`.
- [x] A host restart ends its cached tool workers, so that reattach fails with `not_attachable` or `not_running` and the tool never ran. The call then runs once on a new tool worker instead of failing (incident 2026-12-10, aso restart). Other failures stay failures. Test: `server_remote::tool_session_grants::a_tool_call_after_the_host_lost_its_worker_runs_once_on_a_new_worker`.
- [x] Tool workers with a reported `toolOwner: {hostId, process: {pid, startTimeTicks}}` are stopped by the daemon when the owner has exited (including PID reuse). Check local process identity and, for other hosts, route a version-1 `hello` with `toolOwner` through the configured hub to the owner's server; only an explicit `toolOwnerAlive: false` permits cleanup. Socket closure, an unreachable host, or a peer that does not report liveness leaves the worker running. Legacy starts without owner metadata remain unchanged. In-place `exec` that retains the PID and start time is not distinguishable from a live owner.
- [x] `server.allowRemoteExecution` defaults to true. When false on a spoke, a hub-link `start_session` with `toolSession: true` or a `parent` field requires a grant that matches an issued record. Otherwise return `remote_execution_refused` with `<hostId> refuses remote tools and sub-agents (server.allowRemoteExecution is false)`. Local tool sessions and normal remote sessions do not require a grant.
- [x] When `allowRemoteExecution` is false, recheck the issued record before each new non-read-only hub-link `session_rpc` on a tool worker. Revocation blocks those RPCs, not reads or work already dispatched. With general execution allowed, revocation still removes desktop input.
- [x] To decide whether to grant computer use on each remote `call_tool` (including cached workers) or tool-process launch by an autonomous remote child, check the target's explicit issued grant against the recorded caller or parent. Send `check_remote_computer_use` with originating host/session, grant digest and `grantorHostId` matching the registered spoke. The running origin must hold the matching grant and have live effective [computer use](computer-use.md) permission. Neither condition alone is sufficient. General remote execution permission does not grant computer use. Do not persist a copy of the origin flag on the target or trust a client-supplied permission flag.
- [x] For a fresh remote tool start, include the held `grant` for the caller session and target host. Omit the field if there is no held value. Reusing an attachment does not read the held store or resend a grant.
- [x] Keep last-known spoke snapshots while offline, mark their entries stale, and request a refresh after reconnection.
- [x] Reject invalid and duplicate live host links, retry outbound links, and fail forwarded requests when a spoke disconnects.

### Subscription logins

All five commands accept optional `hostId` and use the ordinary hub routing and response envelope. No open session is required. `provider` names a login; the outer frame `id` remains the request correlation ID.

- [x] `list_logins` returns `{logins:[{id,name,loggedIn,expires}]}`. List configured Claude bridge accounts first (agent-directory `claude-bridge.json`, `provider.accountProfiles`, or `default`), then OAuth providers in registry order. Omit bridge accounts when `claude-bridge` is disabled in global settings or models.json. Omit OAuth providers disabled in models.json. `loggedIn` reflects an OAuth entry in the user's auth.json; `expires` is the stored millisecond expiry, or null. Never return tokens.
- [x] `start_login {provider}` starts an asynchronous OAuth flow and returns `{loginId,url,instructions}` (instructions may be null) or `{loginId,userCode,verificationUri}`. An unknown or disabled provider returns `unknown_login`. Starting another login for that provider cancels the first. Pending logins expire and stop after ten minutes.
- [x] `finish_login {loginId,code}` submits a pasted code or redirect URL and awaits the flow. If the browser callback already completed, use that result instead. On success persist the credential and return `{id,loggedIn:true,expires}`. Return `login_failed` with the flow error on failure or `unknown_login` for an unknown or expired login.
- [x] `cancel_login {loginId}` stops the pending flow and returns success.
- [x] `logout {provider}` removes the provider's credential from auth.json and returns `{id,loggedIn:false}`. Only providers visible in `list_logins` are valid.

### Local grant administration
- [x] `list_remote_grants` returns `{ grants: [{ hostId, sessionId, createdAt }] }` from the grantor's [issued store](server-remote-grant-storage.md). Include duplicate entries and return an empty array when there are no records. Do not return tokens, hashes, or extra record fields.
- [x] `revoke_remote_execution` requires nonempty string `hostId` and `sessionId` without trimming either. Reject invalid input with `invalid_request` and `revoke_remote_execution needs hostId and sessionId`. Remove all grants for that exact pair and return `{}` even when the pair does not exist.
- [x] Run local grant administration commands on the local connection before host routing. `hostId` is the grantee, not a destination. On a hub link, return `not_allowed` and `<command> requires a local connection to the grantor` before validation or storage access. On a spoke `link_request`, return `not_allowed` and `A spoke link cannot send <command>` in the `link_reply` envelope.
- [x] Report corrupt issued records as `server_error` without the record's path or contents.

### Grant issuance and delivery
- [x] `grant_remote_execution` requires nonempty string `hostId` and `sessionId`. Reject the local host and require a configured hub before issuance.
- [x] Deliver `store_remote_grant` through the hub. On a spoke's `link_request`, require `grantorHostId` to match the registered link host before routing. The recipient requires string `sessionId`, `grantorHostId`, and a nonempty string `token`.
- [x] Store the token only for a session in the recipient's managed-worker map. The recipient returns `{}` after storage. The operator receives `{}` only after the recipient acknowledges success. Do not include a token or its hash in either success response.
- [x] After a failed delivery, remove only the new issuance before replying. Keep earlier issuances and return the delivery error. For `not_managed`, the message is `Session <sessionId> on <hostId> is not a running server worker. Start it first.`

## How it works
- [Server wire trace](../porting/traceability/server-wire.md)
- [Server launch trace](../porting/traceability/server-launch.md)
- [Server worker trace](../porting/traceability/server-worker.md)
- [Server hub trace](../porting/traceability/server-hub.md)
- [Server list-directory trace](../porting/traceability/server-list-directory.md)
- [Server load trace](../porting/traceability/server-load.md)
- [Server command trace](../porting/traceability/server-command.md)
- [Server question-handler trace](../porting/traceability/server-question-handlers.md)
- [Server session-admin trace](../porting/traceability/server-session-admin.md)
- [Shared held and issued grant formats](server-remote-grant-storage.md)
- [Local grant command trace](../porting/traceability/server-remote-grant-commands.md)
- [Remote tool sender trace](../porting/traceability/remote-host.md)
- [Remote child grant lifecycle and inheritance](agents-core-runtime.md#remote-child-grants-77cc3aa79)
- [Server restore trace](../porting/traceability/server-restore.md)
- [Server question utilities trace](../porting/traceability/server-question-utils.md)
- [Server daemon trace](../porting/traceability/server-daemon.md)

## Implementation inventory
- `crates/pi-coding-agent-base/src/server_wire.rs`: shared JSONL framing, host ID, and socket path.
- `crates/pi-coding-agent/src/cli/server_launch.rs`: worker arguments and stale-socket handling.
- `crates/pi-coding-agent/src/cli/server_hub.rs`: spoke snapshots, request routing, machine metadata/load, and hub events.
- `crates/pi-coding-agent/src/cli/server_list_directory.rs`: local and remote directory listing.
- `crates/pi-coding-agent/src/cli/server_load.rs` and `crates/pi-js-compat/src/node_os.rs`: host load sampling.
- `crates/pi-coding-agent/src/cli/server_command.rs` and `crates/pi-coding-agent/src/cli/server_command_handlers.rs`: protocol state, command dispatch, hub forwarding, session lifecycle, attachments, and RPC policy.
- `crates/pi-coding-agent/src/cli/server_daemon.rs`: socket daemon and stream connectors.
- `crates/pi-coding-agent/src/cli/server_worker.rs`: RPC worker lifecycle and session summaries.
- `crates/pi-coding-agent/src/cli/server_spoke_link.rs`: outbound hub link and reconnection.
- `crates/pi-coding-agent/src/cli/server_question_utils.rs`: host selection, question-store access, and question summaries.
- `crates/pi-coding-agent/src/cli/server_question_handlers.rs`: answer validation and delivery.
- `crates/pi-coding-agent/src/cli/server_session_admin.rs`: session rename and archive commands.
- `crates/pi-coding-agent/src/cli/server_remote_grant_commands.rs`: local grant administration, issuance, acknowledgment, and managed-session storage.
- `crates/pi-coding-agent-storage/src/core/server_remote_grants.rs`: shared held and issued grant store; `crates/pi-coding-agent/src/cli/server_remote_grants.rs` re-exports it.
- `crates/pi-coding-agent/src/cli/server_hub_requests.rs`: hub request correlation and spoke link origin checks.
- `crates/pi-coding-agent-tools/src/core/remote_host.rs`: remote tool starts and cached attachments.

## Tests asserting this spec
- `crates/pi-coding-agent/tests/server_protocol.rs`
- `crates/pi-coding-agent/tests/server_daemon.rs`
- `crates/pi-coding-agent/tests/server_daemon/file_manager_pilot.rs` — File Manager pilot launch and session lifecycle; `host_tools_list_and_message_a_running_project_main` checks eligible listing, unchanged mail text at the fixture worker, and removal from the live list after stop.
- `crates/pi-coding-agent/tests/server_daemon/file_manager_pilot.rs::project_selection_launches_in_the_registered_checkout_and_survives_restart` — verifies that the fixture worker retires its listener after stdin EOF and exits before the daemon stops. The next daemon restores the same project session.
- `crates/pi-coding-agent/tests/server_daemon/file_manager_pilot.rs::failed_managed_crash_restart_keeps_the_session_resumable` — forces the restart to fail, then checks that explicit resume opens the same session ID and transcript path in a new runtime instance.
- `crates/pi-coding-agent/src/cli/server_daemon/socket_tests.rs` — Linux process checks of socket creation metadata, listen readiness before handoff, and an unchanged daemon umask during and after successful and failed binds, without a client connection.
- `crates/pi-coding-agent/tests/server_command.rs`
- `crates/pi-coding-agent/tests/server_worker.rs`
- `crates/pi-coding-agent/tests/bin/server_worker_lifecycle.rs`
- `crates/pi-coding-agent/tests/server_daemon/hub_links.rs::hub_reports_machine_home_and_routes_directory_listing_to_spoke` and `hub_acknowledges_one_link_and_rejects_a_live_duplicate_host`
- `crates/pi-coding-agent/tests/server_load.rs`
- `crates/pi-coding-agent/tests/server_question_utils.rs`
- `crates/pi-coding-agent/tests/server_worker.rs::turn_activity_delta_only_changes_on_busy_transitions`.
- `server_worker::worker_replies_resolve_only_matching_string_ids_without_forwarding_events` — out-of-order replies resolve by exact string ID. Missing, numeric, unknown and repeated IDs do not resolve another request or consume a session event sequence.
- `crates/pi-coding-agent/tests/server_daemon/rpc_control.rs::native_gap_observer_rpc_policy` — nine reads without command IDs and eight denied observer commands.
- `crates/pi-coding-agent/tests/server_daemon/questions.rs::native_gap_worker_exit_cancels_pending_question` — a pending question becomes cancelled when its worker dies.
- `crates/pi-coding-agent/tests/server_daemon/hub_links.rs::native_gap_remote_execution_defaults_to_allow_and_requires_issued_grant_when_disabled` — admission default, refusal, grants and exceptions.
- `crates/pi-coding-agent/tests/server_daemon/hub_links.rs::native_gap_remote_tool_revocation_denies_new_writes_not_dispatched_work` — revocation refuses new writes without cancelling dispatched work or preventing reads.
- `crates/pi-coding-agent/tests/server_remote/tool_session_grants.rs::native_gap_remote_tool_sender_grant_only_on_fresh_start` — exact grant presence and omission on an inert peer, including a corrupt held map on reuse.
- `crates/pi-coding-agent/tests/server_remote/grant_command_native.rs::native_grant_list_and_revoke_exact_pairs` — empty and duplicate metadata lists, exact pair revocation and no private fields.
- `crates/pi-coding-agent/tests/server_remote/grant_command_native.rs::native_grant_admin_rejects_invalid_fields_and_corrupt_records` — input validation and sanitized storage errors.
- `crates/pi-coding-agent/tests/server_remote/grant_command_native.rs::native_grant_admin_denied_on_both_link_origins` — denial before routing, validation or store access.
- `crates/pi-coding-agent/tests/server_remote/grant_command_native.rs::native_grant_issuance_requires_remote_host_and_hub` — local-host and missing-hub errors with no persisted issuance.
- `crates/pi-coding-agent/tests/server_remote/grant_command_native.rs::native_grant_delivery_through_hub_checks_origin` — registered origin enforcement, forwarding and reply correlation.
- `crates/pi-coding-agent/tests/server_remote/grant_command_native.rs::native_grant_recipient_requires_managed_session_and_valid_fields` — recipient validation and held-store state.
- `crates/pi-coding-agent/tests/server_remote/grant_command_native.rs::native_grant_operator_waits_for_acknowledgement` — recipient storage and acknowledgment precede the empty operator response.
- `crates/pi-coding-agent/tests/server_remote/grant_command_native.rs::native_grant_delivery_failure_rolls_back_only_new_record` — exact denial and preservation of preceding issuance.
- `crates/pi-coding-agent/tests/server_daemon/session_admin.rs::native_gap_session_admin_updates_listing_and_disk` — list, rename, archive, delete and restore outputs and persisted state.
- `crates/pi-coding-agent/tests/server_daemon/session_admin.rs::native_gap_session_command_invalid_requests_and_runtime_errors` — explicit session command errors for invalid inputs, missing/running sessions and stale runtime identity.

## Known gaps (current cycle)
- Linux procfs load sampling is not implemented on non-Linux platforms.
- [x] Every error code the server command handlers return has a test, including storage and worker failures: `delete_failed`/`archive_failed` (sessions directory not writable), `unsupported_version`, `unknown_command`, `not_hub`, `not_a_directory` (`server_daemon::session_admin::native_gap_protocol_routing_and_delete_failure_errors`), `machine_offline` (`server_daemon::session_admin::hub_reports_an_unknown_machine_as_offline`), `invalid_answer` and answers to a cancelled question (`native_gap_worker_exit_cancels_pending_question`), `already_resolved` for a direct question answered with different values (`actual_ask_questions_dialog_marks_review_and_session_answers_remove_the_entry`), `rename_failed` when the worker's control-database write fails (`server_daemon::owned_restore::running_worker_storage_failure_reports_rename_failed`), and a pending command at worker exit (`server_worker::tests::a_silently_exiting_worker_fails_the_pending_command_with_its_own_name`).

## Out of scope
- SQLite implementation details in `sqlite.ts`; tracked in the misc lane.
- `pi server --help`; the frozen server contract does not support it.

Server frame boundaries are LF only; U+2028 and U+2029 can occur in JSON strings and must remain intact in worker snapshots and events. Long frames are read in time linear in their length.

Hub-link relay frames belong to no client. Each accepted link starts its relay; on `link_hello_ack` the spoke starts its end. Closing the link stops its relay. See [host relay](host-relay.md).
