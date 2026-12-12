# Pyrun extension — frozen `258073c32`

Re-pin `293fea626` (`0cc3331b7`, `da40d2590`): tool metadata exposes `host` and optional remote `cwd`, with forwarding before local runner selection. Only the installed extension routes; RPC direct evaluation has no detached owner and stays foreground even with a persisted store. The shared host cache ignores per-call prepareExecution IDs. `server_remote` checks direct and model-turn context reuse in actual worker processes; `pyrun_registration` compares frozen metadata. Both mixed-language directions, 20 extension tests and nine registration tests pass after integration. See [remote-host](remote-host.md).

Source: `packages/coding-agent/extensions/pyrun/src/`. Native mapping:
`crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/`.
Registered as `<first-party:pyrun>` through the native extension API.

## detached-bridge

| Export / branch | Proof |
| --- | --- |
| enqueue request, persist message/body/routing/field order | `pyrun_bridge_persisted_request_matches_frozen_bytes`: actual frozen/native SQLite writers, exact stored bytes after correlated random-ID/time normalization |
| parse request; required protocol/command/method/requestId/toolCallId/identity/replyTo | frozen parses native body and native reads frozen parsed result; native durable round trip rejects empty/non-string toolCallId |
| validate sender, running agent, supervisor/owner and process PID/start ticks | real runner-process bridge test validates current ownership and rejects stale process identity |
| enqueue result/null/undefined/error response | three frozen/native exact SQLite response byte cases, including arbitrary JSON with a lone UTF-16 unit |

Approved behavior difference: `index.rs::handle_detached_pyrun_bridge_request`
consumes a previously queued request without dispatch or response when the recorded
job is `Completed`, `Aborted`, or `Failed` and the owner and runner identity match.
Other nonrunning jobs, missing records and mismatched identities remain errors.
Pinned TypeScript throws for the matching terminal-job case. This changes request
handling, not the wire format. Proof: `agent_session_runtime_mailbox_delivery.rs`
`detached_pyrun_bridge_consumes_own_request_aborted_before_delivery` (real mailbox
drain; aborted request accepted without dispatch/response, next live request served
once, no retry) and `detached_pyrun_bridge_rejects_mismatched_ownership_even_after_abort`.

RED/GREEN fixed `createdAt`'s position in persisted message objects. A legacy
manifest lacking toolCallId still omits it; the bridge parser rejects that request
as frozen does. Wrong-typed/exotic identity shapes and random/SQLite OS-fault shapes
are gaps under the repository parity policy; they are not new semantic approvals.

Re-pin `258073c32`: `detached-bridge.ts` treats the parsed JSON as `unknown` and
checks that it is a non-null, non-array object before reading fields. Rust's
lossless JSON-to-request decode already rejects null, arrays, primitives and
incomplete objects; `round_trips_a_durable_request_and_exact_identity_response`
now checks those top-level shapes. The frozen request/response byte oracle requires
Node 26.11.1 and is `UNVERIFIED-host` here (Node 26.13.0).

## detached-output

`PyrunArtifactWriter` now owns runner progress and terminal writes. It writes an
append-only head up to 25 MiB, then retains an ordered bounded tail within 50 MiB.
Settlement reserves terminal bytes and the 256-byte marker budget, drops oldest
whole records, writes exact omitted counters and marker text, then appends the tail
and mandatory terminal data. Terminal data wins even above the cap.

`pyrun_capped_artifacts_match_frozen_bytes_and_preserve_live_offsets` compares exact
SHA256, byte lengths and unchanged live prefixes for small output, 56 MiB progress
and a 51 MiB terminal record. OS write-fault shapes and numeric extremes are gaps
under the repository policy.

## detached-progress

`is_console_progress_update` and `ArtifactProgressAccumulator` preserve sparse
updates, first-stream selection, stream-change flush, the 100-record dense
threshold across reads, final-update fields, first-pending timer, non-console/
terminal/truncation flush, last result and close-without-flush. The observer owns
one accumulator across polls and closes it on every return.

`pyrun_progress_batches_across_reads_and_flushes_like_frozen` compares six actual
frozen/native scenarios, including 60+60 console records, stream/status changes,
truncation, terminal, timed flush and cancellation. Synchronous callback failures
propagate; detached timer callback failures use the shared uncaught authority.

Re-pin `258073c32`: the TypeScript delta only reorders imports and formats the
constructor; no runtime behavior changed. The differential oracle requires Node
26.11.1 and is `UNVERIFIED-host` here (Node 26.13.0).
Runtime callback/timer races are a repository-policy gap.

## detached-evaluation-artifacts — re-pin `258073c32`

The pinned commit `ebe1b16c8` extracts the artifact watcher and JSONL readers from
`detached-evaluation.ts`. Comparing the pre-extraction and current helper bodies
shows only export visibility and formatting changes. The Rust equivalent remains
inline in `detached_evaluation.rs`: `JsonLineCursor`, `read_json_line_chunk`,
`read_new_json_lines`, `consume_json_line_bytes`, and the watcher/Notify/fallback
loop in `observe_detachable_pyrun_evaluation`. No separate Rust module or durable
schema was needed.

The extension-crate fragmented-line test covers retained fragments and lossless
JSON parsing. `detached_pyrun_evaluation::live_artifact_reader_drains_a_record_larger_than_one_mebibyte`
compares the actual Rust live-reader result with the pinned `readNewArtifactRecords`
output for the same JSONL file and verifies unread-byte status across bounded reads.
The 17-test detached-evaluation group also covers live watcher wake and detach paths.
Proof: `/tmp/pi-rust-repin2/ext-b/pyrun-detached-evaluation-tests.log`.

## detached-evaluation

| Surface | Proof |
| --- | --- |
| artifact paths, canonical parameters, manifest/tool-call correlation, collisions | native real-artifact tests and lossless parameter regressions |
| complete-line replay, terminal/error/lost runtime, multiple terminal rejection, truncation skip | replay tests, `repin_replays_capped_artifacts_without_treating_truncation_as_terminal` |
| `0da55c1d3`: Synthesized terminal error details serialize as `error`, `type`, `console`. Lost-runner details serialize as `error`, `executed`, `type`, `console`, `outputPath`. Raw runner results keep their original key order. | `replays_a_complete_terminal_error_with_preceding_console_output` and `ignores_an_incomplete_trailing_record_when_reporting_a_lost_runtime` compare the complete serialized details after durable artifact replay. |
| cancelling/legacy cancelling settlement and missing activation snapshot | three real control-DB settlement tests |
| restored/live `.runner-error`, trimming/empty default, failure marker, child termination | `repin_restored_runner_error_writes_failure_before_lost_runtime`, `repin_observed_runner_error_wakes_and_keeps_the_original_diagnostic` |
| 1 MiB bounded seek/read cursor, partial fragments, unread-byte status and immediate drain | `fragmented_artifact_lines_keep_unpaired_units`; live >1 MiB source-oracle test; foreground runner observation |
| watcher activity, one-second fallback, three-second liveness; progress lifecycle | real foreground resume/detach/abort tests plus accumulator differential |
| initial launch, script/manifest writes, compiled current-executable dispatch, foreground completion | harness-free `pyrun_detached_lifecycle`, beginning with no artifact directory |
| fresh detach, real ownership/activation, one terminal result, finalization and runner exit | same harness-free executable; checks completed revision 2 and registry cleanup |
| concurrent detach (auto-detach timer plus explicit detach) registers once | `detach_state_fn` holds the ownership slot across check and register; `js_value_tests::concurrent_detach_calls_register_the_job_once` fails without it with `Could not own detached pyrun job: agent_exists` (`0d604779d`). Gap (OS fault): frozen stores ownership before the activation write and keeps it when the write fails; Rust stores it only after a successful write. Both KILL the runner and return false. |
| foreground bridge claim/reply and detached lifetime | real runner bridge/process tests; activated detachment stops handling tool-call abort |
| named proxy selection, manifest cwd/socket and fresh unnamed launch | `pyrun_detached_lifecycle` runs real named/unnamed detached evaluations through production dispatch |
| restored-call identity ignores only volatile `params.pi` | native restore tests preserve collision rejection for every other parameter |
| foreground bridge requests do not block observation; abandoned waits stop | real bridge tests plus the pinned evaluation-settled polling boundary |

The old untested-initial-launch gap is closed. The test executable uses production
internal-runner dispatch; no alternate launch seam, host provider or user state is
used. Its runner is released only after observation/detachment, not after a guessed
sleep. Activation-write failure injection, watcher/stdio OS-fault shapes and
runtime scheduling races remain gaps under the repository policy; no new native
failure-injection API was added.

Re-pin `e731bb033`: commits `db3cc5876`, `6e01d873a`, `9896dc862`, `f6a242203`,
`910da3f8c` and `84cee2faf` preserve streamed console in final/error results,
reconstruct it during durable replay unless a canonical result follows truncation,
reject an already-aborted call before runner launch, share the named-session proxy,
and create the reported output file before returning a detached reference or
settling cancellation. Proof: `streamed_console_is_preserved_in_final_results_and_runner_errors`,
`replays_a_complete_terminal_result_without_launching_replacement_code`,
`replays_a_complete_terminal_error_with_preceding_console_output`,
`repin_replays_capped_artifacts_without_treating_truncation_as_terminal`,
`does_not_launch_a_runner_for_an_already_aborted_durable_evaluation`, the
cancelling-settlement tests, and `pyrun_detached_lifecycle`.

### Restore replay (`5136fba31`)

Since `0b2710cc3`, replay reads to the first EOF it encounters, not to the file
length at open. It reads one newline-terminated JSONL record at a time and does
not wait for more data at EOF. It skips empty lines, replaces invalid UTF-8
before parsing, and ignores an unfinished final line. It keeps bounded console
text (300 lines and 1 MiB), the first terminal record, one reusable line buffer,
and flags for truncation and duplicate terminals. A truncation marker
suppresses the replayed console override only for a `result` terminal.

A JSON parse error on any complete line takes precedence over terminal validation,
even if the line follows a duplicate terminal. After the scan, an invalid first
`result` payload takes precedence over the duplicate-terminal error. If there is
no terminal, the `.runner-error` check still precedes the lost-runner check.

- `replay_bounds_peak_memory_across_many_progress_records` checks Linux `VmHWM`
  growth below 12 MiB for 256 progress records of about 48 KiB each. It also
  checks result `42` and the last console text with an unfinished line at EOF.
- `replay_reads_a_terminal_appended_while_processing_progress` calls the artifact
  reader directly. The callback appends a complete result while it processes the
  first record. The test asserts that the reader visits two records and that the
  second has result value `91`. It does not start a runner or test restart recovery.
- `complete_artifact_records_replace_invalid_utf8` checks UTF-8 replacement and
  omission of an unfinished line. `rejects_multiple_terminal_records` checks
  duplicate rejection. `malformed_complete_line_takes_precedence_over_duplicate_terminals`
  checks a parse error after a second terminal.
- Memory no longer grows with the number of retained records. The line buffer
  can still grow to the longest line read, including an unfinished tail. The
  reader parses each complete line in full and keeps the first terminal payload
  in full. The Linux fixture does not establish a general peak-memory limit.

## eval-tool

`console_history_keeps_the_last_lines_and_counts_empty_entries` checks the 300-line limit with and without a final LF. An empty history entry consumes one line; the LF that ends a nonempty entry does not consume another line.

Re-pin `e731bb033`: `3b4fdc59a` builds final console history from the bounded text
already sent as progress; `db3cc5876` includes streamed text when the runner exits
without a result; `f6a242203` applies the same contract to durable results. The
native reporter accumulates the same capped console text, replaces the final
console only when streamed text exists, and includes that text before runner
errors. `pyrun_extension::streamed_console_is_preserved_in_final_results_and_runner_errors`
and the detached replay tests pass.

## detached-runner

Manifest version 4, optional `sessionSocketPath`, canonical checksum/JS number
formatting, activation atomic write/read and invalid-manifest errors are compared
bidirectionally with frozen in `differential_pyrun_detached`. Re-pin commit
`9896dc862` adds the named session cwd to the detached client request; Rust reads it
from the launch manifest's runner options. `pyrun_detached_lifecycle` proves the
real named launch uses the session cwd. Invocation modes and launch errors retain
their existing focused tests. The compiled entry uses the production internal mode.

Runner settlement races evaluation with the frozen one-second control poll,
loads activation, claims response/status/cancel commands, correlates bridge
requests, writes capped output and finalizes once. Claim/status failures propagate,
empty response errors follow frozen falsiness, and a failed terminal commit uses
the source error tag rather than Rust enum debug text.

Eight real process cases cover exact output/revision, valid/stale bridge ownership,
two outstanding status requests, cancellation adoption, independent worker launch,
`pi` dispatch, runner-error artifact and missing-agent finalization. Test ownership
names the actual child PID; each child has a private process group and a bounded
result wait. Fresh-launch foreground/detached tests also prove process exit.

`.runner-error` omits Node stack text as approved. Windows-only invocation and
unusual filesystem/process faults are repository-policy gaps. The standalone
source entry's missing-path diagnostic is represented by the compiled internal
entry's own frozen diagnostic, as mapped in `internal-runner`.

## runner

| Export / branch | Proof |
| --- | --- |
| command/legacy environment resolution and JSON string-array arguments | native resolution tests; command-only registration does not parse arguments |
| resolved option persistence; unset properties omitted | actual frozen resolver differential |
| spawn, inherited/isolated/current overlay environment, explicit overrides | actual TS/native child environment differential |
| process generation reuse, FIFO JSONL, final result tags and progress | real canonical Pyrun differential; scripted runner tests |
| runner cwd, serialized startup and one in-flight request per generation | queue/cwd behavioral test exercises both cwd values and FIFO progress order |
| omitted versus explicit-null values and final-result key order | `pi_request_undefined_and_null_results_match_typescript_wire_format`; bidirectional `runnerWire` oracle cases |
| two outstanding requests and callback failure isolation | actual frozen/native queued-request RED/GREEN; first rejects and second completes |
| stdin/parse/abort rejection and generation exit rejection | request IDs model source object identity; abort/parse/spawn/stderr tests; `rejects_large_request_when_runner_exits_before_reading_stdin` closes the early-exit/EPIPE boundary |
| pi_request handled null versus unhandled undefined | existing exact `{\"result\":null}` versus `{}` wire tests |
| detached group / inherited group disposal and abort | real TS/native private parent/grandchild process-group differential; detached runner supplies its own PID |

Node microtask interleaving between independent producers, Windows taskkill,
exotic stdio/proc fault shapes and sorted native environment enumeration are
repository-policy gaps. Native progress snapshots and owned return values follow
the standing approvals.

## session-proxy

One private Unix-socket proxy is keyed by persisted session path and runner
command/arguments; the environment, name and cwd are not part of that key. The
proxy hosts one Python interpreter per `session_id` and request cwd. Each client
request carries cwd. Concurrent ensures share one startup; readiness is proven by
a real connection before the socket path is returned.

Re-pin `e731bb033`: `9896dc862` groups named sessions under one proxy and expires
idle Python interpreters independently; `c6432ef6c` launches the proxy outside the
Pi process tree and checks its reported PID during startup. Idle interpreters stop
when their owner is gone, and the proxy removes its socket/log when no Python or
connection remains.

| Contract | Proof |
| --- | --- |
| one proxy for multiple names; separate Python `ctx` per name and cwd; cwd comes from each request | `one_proxy_hosts_named_sessions_and_separate_cwd_contexts` |
| proxy is outside its owner's process tree | Linux process-parent assertion in `one_proxy_hosts_named_sessions_and_separate_cwd_contexts` |
| unnamed calls stay fresh and use another Python PID | named/unnamed sequence in `pyrun_detached_lifecycle` |
| detached named evaluation relays a Pi bridge request and reply | final named call in `pyrun_detached_lifecycle` |
| busy rejection and socket-disconnect cancellation | `busy_named_session_rejects_immediately_and_disconnect_cancels_python` |
| progress and Pi bridge relay, including null/undefined replies | `named_session_relays_progress_and_pi_bridge_replies`; runner wire tests |
| idle cleanup, empty-context restart, and proxy exit after owner shutdown | `idle_named_session_exits_and_restarts_with_empty_context`; `proxy_exits_after_its_owner_is_gone_and_python_is_idle` |
| owner transfer survives the original owner's exit | `a_new_owner_takes_over_a_named_session_before_the_old_owner_is_reaped` |
| pre-abort does not connect; concurrent ensures share startup | `pre_aborted_named_session_does_not_connect`; `concurrent_ensures_share_one_proxy_start` |
| socket basename matches frozen SHA-256 key construction | bidirectional `runnerWire` oracle and real proxy startup |
| approved Rust-only fix 2026-12-05: an owner in a systemd user service starts the proxy through `runner_invocation_outside_service` (`systemd-run --user --scope`, as the detached runners do); frozen `session-proxy.ts:116` leaves it in the service cgroup, so each `pi-server` restart (`KillMode=control-group`) killed every proxy and failed running named evaluations with `Pyrun session proxy closed the connection` (3 production jobs, 2026-12-04/05) | live user-manager proof `named_context_and_running_evaluation_survive_owner_service_stop` (ignored in the sandbox, which has no user bus; run the `suite_extensions` binary with `--ignored --exact`): a transient service sets a named context, the service is stopped during a running evaluation, the evaluation returns the kept context. Without the fix it fails at the stop. |

### Restart proof boundaries (2026-12-12)

| Boundary | Evidence | Limit |
| --- | --- | --- |
| Daemon SIGTERM | `server_daemon::owned_restore::daemon_sigterm_preserves_running_pyrun_and_reopens_interrupted_session` checks an unnamed local evaluation's completion marker and a new worker runtime. | The fixture signals the daemon, not the whole systemd control group. It does not assert a launch count. |
| Local child recovery | `main_process::child_pyrun_recovery::rpc_reopen_recovers_a_child_foreground_pyrun_result_once` checks a single launch and one result before the next model request. | Only a matching [durable local launch](../../specs/pyrun-sessions.md#detached-evaluation). This is not generic tool replay. |
| Named context | `direct_rpc_pyrun_calls_follow_session_id_rules` observes a third call in the same context after `restart_self`. The user-service test above sends the second request from a surviving process **before** stopping the service. | A separate scope protects against service control-group termination. It does not prevent the proxy from expiring idle interpreters when the old owner exits. |

The proxy is dispatched before the CLI Tokio runtime is built because it creates
its own runtime. Library callers use the asynchronous entry point. The transport
is Unix-only; Windows named pipes are outside this slice.

## index

Whole-module comparison covers renderers, schemas, preparation, all parameter
normalizers, session ID/name/path matching, scoped models/model selection, tool/
command dispatch, compaction, restart, enqueue, custom handlers, executor caching,
sandbox selection, background routing, mailbox handling and shutdown.

Re-pin `e731bb033` updates the `session_id` schema and prompt guideline: use it
only when a later call must reuse `ctx`; do not use it as a call label because
named Python processes can remain alive for up to an hour. The pinned
`registers pyrun_eval` test now checks the exact schema description and guidance.

`pyrun_registration` proves exact frozen prompt definition, including the fresh
unnamed versus persistent named `ctx` guidance, missing/present command
registration, delayed argument parsing, non-persisted foreground execution,
standalone/active-tool guards, custom prompt overrides (including empty values),
custom handler disposal, metadata-only session names in a nondefault context DB,
empty-string rendering and queued/inherited runner behavior. Existing
`pyrun_extension` tests cover dispatcher outputs and validation failures.

Mailbox handling parses and validates ownership before dispatch, forwards the
original toolCallId/signal and persists result/undefined or exact error text.
Real process bridge tests prove the underlying routing and ownership boundary.
`PyrunPiRequestHandler` carries the source callable plus optional dispose property;
shutdown disposes the runner before handlers, with errors propagated.

The `!ctx.switchSession` branch is **frozen-unreachable with the frozen runner**:
`runner.ts:946–949` always installs the wrapper and print/RPC/interactive hosts bind
it. Main confirmed this classification; no Option/availability API or gap was
added. Native context APIs remain unchanged.

Typed APIs exclude adversarial/wrong-typed shapes; native extensions and sandbox
workers retain the standing approved deviations. No old-only prompt guideline or
uncapped/batch-per-read path remains.

## Supporting modules and proof ledger

`eval-tool.ts` and `detached-runner-entry.ts` were not assigned for a new whole-row
audit; their existing native/differential coverage is retained. Callable footer
status failures continue through the shared CallbackError carrier.

| Proof scope | Saved evidence |
| --- | --- |
| 23 core-1 + 5 core-2 + 20 extension Pyrun tests | `/tmp/bundled3-pyrun-integration2.log` |
| named-session lifecycle, FIFO/cwd and JSON wire behavior after re-pin | `/tmp/pi-rust-repin2/ext-b/pyrun-focused-final.log` |
| real named/unnamed detached launch after re-pin | `/tmp/pi-rust-repin2/ext-b/pyrun-named-lifecycle.log` |
| bidirectional version-4 manifest, runner wire and socket key | `/tmp/pi-rust-repin2/ext-b/pyrun-final-differential.log` |
| real `pyrun-jsonl` differential | `/tmp/pi-rust-repin2/ext-b/pyrun-final-real-runner-differential.log` |
| installed Pyrun launcher starts inside the test sandbox | `/tmp/pi-rust-repin2/ext-b/pyrun-sandbox-launcher-test.log` |
| strict Clippy for touched crates | `/tmp/pi-rust-repin2/ext-b/pyrun-final-clippy-no-deps.log` |
| frozen oracle TypeScript check | `/tmp/pi-rust-repin2/ext-b/pyrun-oracle-typecheck.log` |
| real runner, canonical runtime and registration integration | `/tmp/bundled3-pyrun-process-integration2.log` |
| final eight runner cases and fresh foreground/detached launch | `/tmp/bundled3-runner-final.log` |
| exact SQLite bridge request and three responses | `/tmp/bundled3-pyrun-bridge-both.log` |
| latest environment RED/GREEN | `/tmp/bundled3-pyrun-env-{red,green}.log` |
| workspace all-target compile after final production edit | `/tmp/bundled3-workspace-check-last.log` |
| fourteen strict frozen-source fixtures, approved ES2024 noEmit scope | `oracle/bundled-ext-goal-pyrun-typecheck.mjs`; `/tmp/bundled3-oracle-typecheck-final.log` |

The first integration run exposed fixture ordering/ownership failures; it was not
reported as passing. Its hung test groups were cancelled and verified exited.
The corrected fixtures retain every original output/revision/completion assertion.
No full workspace test suite, live provider, push or deployment was run.

## UTF-8 artifact decoding (2026-10-26)

| Common-pin source | Contract | Proof |
|---|---|---|
| `extensions/pyrun/src/detached-evaluation.ts:328` | `readFileSync(path, "utf8")`: invalid artifact bytes replace with U+FFFD; complete following records survive; incomplete tail excluded | `detached_evaluation::utf8_tests::complete_artifact_records_replace_invalid_utf8`; RED `/tmp/utf8-pyrun-red.log`, GREEN `/tmp/utf8-pyrun-green.log` |

## Retained UTF-8 boundary (2026-10-26)

`detached_runner.rs:155,164` activation/checksummed-manifest reads remain strict (parent-approved machine-written corruption exclusion); `runner.rs:647` reads kernel `/proc/.../stat`, not user text. Frozen counterparts: `detached-runner.ts:366,370` and `runner.ts:113`. See the [complete file-read audit](../utf8-decoding-sweep.md).

## Re-pin 293fea626 (RPC/misc lane)
45e70ef48: `launch_detached_pyrun_runner` reads own cgroup and uses shared user-scope invocation, inheriting process.env. Real fake-systemd-run process receipt verifies PID, argv, bus and inherited extra variable. See [scope proof](detached-runner-scope.md).

Bug hunt 2026-11-28: captured CommandResult values show trimmed stdout/stderr plus a nonzero exit code like frozen formatResultValue (eval-tool.ts:65-92). Proof: `formats_result_values_like_the_tool_output`.

Delta audit 2026-11-29: tool text keeps an existing `Error:` prefix instead of doubling it (1a6c44bad). Proof: `error_results_keep_a_single_error_prefix`.

Bug hunt 2026-11-29: ported the frozen `agents.send_message`/`agents.steer` bridge (d28669073, in pin). It calls `send_agent_message`/`steer_agent`, throws the joined text on an error or a failed message status, and otherwise returns the details. Proof: `pyrun_agent_messages_call_the_messaging_tools_like_frozen` and the standalone guard case in `pyrun_dispatcher_supervisor_and_active_tool_guards_match_frozen`.

Bug hunt 2026-11-29: the session proxy treats an empty XDG_RUNTIME_DIR as unset and falls back to Node `tmpdir()`. `PI_PYRUN_SESSION_IDLE_MS` uses JS `Number(value) || default` (so `1e3` means one second). Proof: `idle_env_tests`. Unit tests cover the pure helpers. The old forms were integer parse only and an empty-directory join.

Bug hunt 2026-11-29: a failed or aborted session evaluation shuts down the socket write half, like frozen `fail` destroying the socket. A pending Pi reply no longer keeps the connection open, so the proxy cancels the Python evaluation. Proof: `abort_closes_the_connection_while_a_pi_request_is_pending`.
Gap 2026-11-29: the canonical runner request carries only code/session_id/pi/pi_bridge/stream_console. The frozen `...params` spread also forwards host/cwd/detach fields. The pyrun-jsonl runner ignores them (it reads only code, session_id, pi, pi_bridge, stream_console).

## W112 — frozen `0da55c1d3`

| Finding | Frozen behavior | Regression |
| --- | --- | --- |
| 2 | `index.ts:658–662`: shutdown disposes the first-party multi-agent handler, which removes its lifecycle mirror subscription and clears its context. | `production_pyrun_handler_disposes_on_session_shutdown` reaches the real handler before shutdown and observes its disposed error after it. |
| 3 | `detached-evaluation.ts:87–94`: an empty `session_id` bypasses the proxy; the canonical evaluation still receives the empty string. | `pyrun_detached_lifecycle` launches the blank ID as a separate evaluation with no socket in `launch.json`. |
| 4 | `runner.ts:270–285`: child exit text uses Node's signal name. | `runner_reports_sigxcpu_by_name` exits a real child with `SIGXCPU`; Pyrun uses the shared Linux signal-name table. |
| 5 | `index.ts:469–471`: a void command returns undefined; the bridge omits `result`, rather than writing JSON null. | `void_command_reply_omits_the_result` observes the command's effect and verifies the runner received `{}`. |
| 6 | `detached-evaluation.ts:351–387`, `detached-runner.ts:68–80`: foreground paths come first, and `cwd` follows the base runner options. The hash uses the unsigned JSON in that order. | `manifests_and_activations_match_the_typescript_bytes` supplies order independently to the frozen writer and compares complete `launch.json` bytes, including the checksum, and read-back. |
| 7 | `detached-evaluation.ts:607–621`: a foreground bridge error line writes `error` before `requestId`. | `foreground_bridge_ack_carries_current_observer_and_terminal_error` checks the accepting worker's identity in the claim and the exact error line. [Interrupted claims](../../specs/pyrun-sessions.md#detached-evaluation) gained optional observer identity on 2026-12-12. |
| 8 | `detached-evaluation.ts:439–465`: foreground completion and failure markers are created with mode `0600`. | `resumes_a_live_runner_and_reports_its_terminal_result` and the live/restored `.runner-error` tests assert marker text and permissions with umask `022`. |

RED and GREEN logs: `/tmp/pi-rust-fix-pyrun-w112-logs/`. Finding 1 is a shared TypeScript behavior and was not changed.
