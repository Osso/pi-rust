# `server-command.ts`

Approved TypeScript delta `9060f7fe16a6be6340ffe2ede1af021a632e0c9a` (common pin `57306b4d8` unchanged; Rust development merge `fbf879c9e`): accepting an answer or cancellation for a pending select, confirm, input or editor dialog publishes the ID-only `extension_ui_dismiss` on the worker's sequenced event stream. The frozen reference only removed it from future snapshots. Direct question handling is unchanged.

Re-pin `da40d2590`, `1297a20c6`: `start_session` resolves exactly `~` using the target host's home, stores the true-only `toolSession` flag, and returns its summary even though ordinary listing/update excludes it. Attach and stop also return the hidden worker's summary. `install_started_worker` excludes tool workers from restart ownership; the mixed native/frozen `tool_session_is_excluded_from_owned_session_restart` materializes both worker transcripts, compares the owned-session rows, restarts each daemon, requires the ordinary worker to reopen, and verifies the tool worker cannot attach. See `server_remote` and [server-worker](server-worker.md).

Approved deviation (2026-12-04): `start_session` records optional `toolOwner` for tool workers, and `hello` returns `toolOwnerAlive` only for a requested local identity with known liveness; frozen v1 forwarding preserves the extra field and frozen endpoints ignore it. See [server daemon](server-daemon.md).

Source: `packages/coding-agent/src/cli/server-command.ts` at pin `0da55c1d3`.

## Coverage matrix

| Frozen behavior | Rust mapping | Proof | Remaining |
| --- | --- | --- | --- |
| Worker, client, attachment, subscription and revision state | `cli::server_command` | Whole-module source audit; real worker lifecycle tests | None on Unix. Worker protocol details are also traced in [server-worker](server-worker.md). |
| Command dispatch, response envelope and local validation | `cli::server_command_handlers::{dispatch_command, handle_command, dispatch_local}` | `server_command.rs` compares unknown commands, unsupported versions, invalid start/attach/RPC requests, and session-admin responses with the pinned command oracle. The daemon process oracle compares hello and command responses. | None on Unix. |
| Session list, start, stop and delete | `handle_list_sessions`, `handle_start_session`, `handle_stop_session`, `handle_delete_session` | Frozen local/spoke list cases cover host tags, cached rows and `includeEnded`; command tests cover validation and failure responses; the real-worker daemon oracle compares start/stop summaries, deletion, revisions, removals and abrupt worker exit. Delete success and failure responses are compared with the pin. `worker_start_failure_and_daemon_shutdown_send_sigterm` observes SIGTERM after a malformed worker startup response; explicit stop still closes stdin. | None on Unix. |
| Per-session worker selection (post-pin) | `handle_start_session` and `reopen_owned_session` consult the startup map only after resolving the exact ended session. Both retain `verify_worker_start`. | [Worker selection proof](server-worker.md); `daemon_restore_rejects_a_worker_reporting_a_different_session_id` checks the mismatch warning, ownership removal and empty restore list after a real restart. | No protocol or ownership-file change. |
| Hub forwarding and subscriptions | `forward_to_spoke` | `remote_dispatch_forwards_only_when_the_spoke_is_online` compares forwarded frames, subscription changes and offline errors with the pinned command and hub oracles. | None. Hub lifecycle is traced in [server-hub](server-hub.md). |
| Attach, detach and session RPC | `handle_attach_session`, `handle_detach_session`, `handle_session_rpc`, `release_client` | Real worker process comparisons cover attach snapshots, exact RPC frames and response IDs, extension UI forwarding, detach/release, and every observer read-only command. `late_attaching_client_receives_pending_secret_dialog_and_answer_removes_it` compares the ordered pending-dialog snapshot with the frozen command oracle and checks response cleanup; the dismiss regression covers removal before a later attach. Existing command cases cover stale runtime, controller conflict, invalid mode and observer rejection. `parity_rpc_reports_missing_attachment_before_stale_runtime` checks the exact unattached-client failure against the pinned validation order. | None on Unix. |
| Direct and escalated questions; rename, archive, archived listing, and unarchive | `server_question_handlers`, `server_session_admin` | See [server-question-handlers](server-question-handlers.md) and [server-session-admin](server-session-admin.md). | Archived list/unarchive tests compare the pinned response and metadata; restore failure and the 500-row boundary are not separate tests. |
| Session move and target receive dispatch | `handle_move_session`, `handle_move_session_receive` | Reciprocal native/frozen server tests in `server_remote.rs` exercise source dispatch, target receive, hub forwarding, worker stop, full and tail transfers, folder preparation, and move-back replacement. See [hub requests](server-hub-requests.md) and [move source](server-move-source.md). | Exact failed-chunk/abort frame comparison is not isolated. |

**Source audit:** every export and branch in the pinned module maps to Rust behavior or a test above. The move/archive slice has no observed behavior discrepancy. The approved Windows socket gap is recorded in [server-daemon](server-daemon.md); `sqlite.ts` belongs to another lane.

**VERIFIED (after master merge):** `server_command` passes 19/19, including `extension_ui_response`, escalated/cancelled answers, and the `answer-retry` path.

## Re-pin 293fea626 — server restoration

`194742613` remembers registered workers, removes normal-exit/stopped workers, and restores the previously owned ended sessions; `30241e444` skips client-reopened or reserved IDs, retaining the record when a concurrent client already has ownership. `47edaf1ed` reports a restore-loop failure rather than letting it escape. See [server restoration](server-restore.md) for the persistence proof.

Approved deviation (2026-12-03): restore runs up to four independent worker handshakes at once instead of the frozen sequential loop; manifest records and warnings follow completion order, with the same ownership and failure-cleanup rules (`daemon_regression_restore_workers_overlap_with_bounded_readiness`).

`d13323338` (successor to `bf0730a4e`) assigns the requested ID before the worker reservation is visible. `reserve_starting_worker` now performs this assignment, without changing `verify_worker_start`'s actual `get_state` validation or installation and cleanup. See the [real daemon restart regressions](server-restore.md).

`164a0b228` uses unbounded `get_state` only for worker registration. `c0b408438` removes an answered direct question from the worker's pending map and immediately publishes after successfully writing `extension_ui_response`; the frozen handler differential checks the forwarded response, removal and publish count. `293fea626` adds the Supervisor review marker to direct questions. Re-pin `eab275385` includes pending dialogs in the attach snapshot at the `get_messages` watermark and removes them after a successful response write. VERIFIED (2026-11-30): `server_command` 19/19, `server_daemon` 23/23, and the frozen command oracle's late-attach pending-dialog comparisons pass (`/tmp/pi-rust-repin6/session/final-server-command-worker-daemon.log`).

## Re-pin `50383689c` — remote sub-agent sessions

`start_session` validates an optional `parent: {hostId, sessionId, agentId}` after cwd validation. Each field must be a nonempty string without `/`; malformed parents fail with the frozen `invalid_request` message. A parent applies only to a new session. New remote workers receive `--subagent-of pi-host://<hostId>/<sessionId>/<agentId>`; the target session is hidden from ordinary listing, but direct ID summary lookup supports resume, attach, stop, and restoration. This lane changes only these hunks; other upstream server-command deltas keep this coverage row `todo`.

Proof: `server_command` compares malformed-parent and parent-plus-resume errors with the pinned source. `server_remote` exercises both frozen/native cross-host directions and direct ID resume/stop; `server_worker` compares hidden and direct summaries.

## Re-pin `0da55c1d3` — home, directory listing, and remote execution

- `handleHello` reports `home` from `pi_js_compat::node_os::homedir`; the frozen daemon hello comparison checks the exact response.
- `list_directory` dispatches to `cli::server_list_directory::list_directory`; its command test compares complete local responses and filesystem errors with the pinned command oracle. The daemon process test covers hub-to-spoke forwarding and the returned `hostId`.
- `server.allowRemoteExecution` is read by `server_daemon::load_server_settings` with the frozen `!== false` default, then stored in `ServerState`. `handle_start_session` refuses only hub-link tool sessions and requests with a `parent` field. The native command differential compares the exact refusal frames; `server_remote::server_allow_remote_execution_refusal_interoperates_in_both_directions` exercises the real process boundary with a native/frozen hub and spoke pair, normal remote sessions, and local tool sessions.

## Command dispatch at client close

Both the [daemon](server-daemon.md#final-frames-at-eof--0da55c1d3) and [spoke link](server-spoke-link.md) start commands inline. Host forwarding, attach registration, and RPC validation therefore precede a later EOF or `client_closed`. The rest of a command can finish independently of the transport.

## Re-pin `d13323338` — restore ownership

`registerStartedWorker` assigns the known resume ID before inserting the startup reservation. Integrated Rust `58f3eb9f4` (merge `51b20f0d7`) ports the assignment. The real daemon restart regression holds the worker in model loading and observes `owner: "server"` and `attachment: "rpc"` before the first `get_state` reply, then verifies continuation. The separate actual-worker mismatch test exercises the validation and failed-restore removal path. See [server restore proof](server-restore.md) and [integrated closure](../repin-d13323338-proof.md#integrated-changed-module-closure).

## Test files

- `crates/pi-coding-agent/tests/server_command.rs` — frozen command, response and persistence comparisons.
- `crates/pi-coding-agent/tests/bin/server_worker_lifecycle.rs` — real `pi` server and worker process comparisons, including the full observer RPC allowlist and lifecycle events.
- `crates/pi-coding-agent/tests/server_hub.rs` — frozen hub routing and snapshot behavior.

## Approved `b06cd0ccc` — main model summary

The added optional `ServerSessionSummary.model` field is represented in the existing ordered `JsObject`, not a new nullable DTO. `handle_list_sessions` returns the worker projection unchanged; both real mixed hub/spoke directions preserve the new field and omission. [Worker projection](server-worker.md) and [delta proof](../deltas/session-summary-model.json).

## Approved `4f65f9034` — turn activity

The optional `turn` field uses the same ordered summary object for lists, start and attach replies. `respond_stopped_session` also drops `turn` with `runtimeInstanceId` when an empty session leaves the directory and the response must use its last summary. Both live mixed-process tests in `server_remote/turn_activity.rs` compare summaries and verify the empty worker's metadata row is gone, its stop reply omits both fields, and its record is absent from the list. Remote grants and socket behavior are outside this delta. [Proof](../deltas/turn-activity.json).

## Approved `77cc3aa79` — remote grant receiver

Local list/revoke dispatch and link denials are covered by the [admin trace](server-remote-grant-commands.md).

The `server_worker_lifecycle` target lists `grant_worker_checks` as a separate test. Run it with `cargo nextest run --offline --locked -p pi-coding-agent --test server_worker_lifecycle -- --exact grant_worker_checks`. The `server_worker_lifecycle` test does not repeat the grant checks.

| Upstream receiver behavior | Rust mapping and proof |
| --- | --- |
| Hub-link `start_session` with `toolSession: true` or a `parent` requires a grant when remote execution is disabled. | `read_start_grant_hash` checks the nonempty bearer token in the issued store before start validation. Both runtimes admit valid tool and child starts with inert workers. Absent, unissued, empty, and wrong-type grants return the exact `remote_execution_refused` reply. Local, ordinary, and policy-allowed starts do not require a grant. |
| Revoking an issued record refuses new starts and new writes to the tool worker it admitted. | `Worker.remote_tool_grant_hash` records only the digest; `authorize_attached_rpc` checks that it still exists after the attachment, runtime ID, identity, and observer checks. Exact-pair revocation leaves grants with only one matching field intact. |
| Read-only RPCs and work already dispatched are not revoked. | The existing read allowlist is shared with observer policy. The fixture holds an inert RPC after worker receipt, revokes its grant, checks the next write is refused, then releases the first RPC and compares its reply and a later read. Non-tool workers, local RPCs, and non-RPC commands keep their existing paths. |

The pinned frame carries a bearer token, not a verified source host or session. The pair in the [issued record](server-remote-grants.md) scopes revocation; `parent` describes child linkage and does not authenticate its author. The receiver does not infer an identity or add wire fields. Token validity here is existence of the issued digest record, as in the pinned source, not a second parse of its metadata. [Delta proof](../deltas/remote-grant-worker-checks.json).

## Approved `77cc3aa79` — local grant administration and delivery

`handle_command` dispatches local list/revoke/issue before host routing. `dispatch_local` receives `store_remote_grant` after host routing. See the [grant command trace and wire proof](server-remote-grant-commands.md). The delivery slice did not change admission or cached RPC authorization; those behaviors have [separate receiver proof](#approved-77cc3aa79--remote-grant-receiver).

## Re-pin `057ff305b` — worker executable selection

Integrated `f00c7672c`: validated resume IDs select the map for start and owned-session restore; fresh starts and unknown IDs retain admission/default behavior. Existing real daemon tests cover selection, restart, mismatch and ignored wire overrides. `daemon_mapped_worker_executables_do_not_retry_with_shell_or_default_launcher` checks the exact shipped `start_session` failure frames, restore warnings and forgotten owned records. [Approved Node difference](../repin-057ff305b-proof.md#mapped-launch-discrepancy).

## Source discrepancy — resuming a session that has no transcript file

Observed live on `04d14d172` (bug hunt round 8, disposable daemon). The steps: start a session, send no prompt, kill its worker with SIGKILL, then `start_session` with `resumeSessionId`. The summary keeps the metadata `sessionPath`, so `server-command.ts:241-250` admits the resume. Because no file exists there, the worker creates a new session. The ID check at `server-command.ts:269-270` rejects the result with `server_error` "Resumed worker opened <new>, expected <requested>". The `not_found` "Saved session was not found" error is not used. Rust has the same behavior (`server_command_handlers.rs`). Classified as a frozen source bug with no change: the error is explicit, no data is lost, and a session with a transcript resumes correctly.
