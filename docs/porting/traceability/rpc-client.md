# RPC client traceability

Frozen source: `packages/coding-agent/src/modes/rpc/rpc-client.ts` locked by [source-lock.json](../source-lock.json). [Contract](../../specs/rpc-client.md); [protocol declarations](rpc-types.md). The prior `4f9e6f8a4` and `258073c32` audits remain historical; the re-pin runtime changes and current tests are mapped below. [Checkpoint proof](../rpc-client-proof.md) records the earlier command scopes, accepted boundaries and integration evidence.

## Re-pin 4d836f6c5: expanded event union

**VERIFIED (pinned source diff):** `RpcEventListener`, `collectEvents`, and `promptAndWait` now use `RpcEvent` from `rpc-types.ts`, which includes `agent_updated` and `working_status` in addition to session events. This is a declaration-only client change; the line-dispatch logic is unchanged.

**Native mapping:** `RpcEventListener` receives the original `JsValue` event record. The client does not filter or project these event types.

**VERIFIED (Node + Rust):** `rpc_client_forwards_new_rpc_event_variants_as_raw_values` compares the pinned client and native client with both records in the collected event list.

## Re-pin e731bb033: signal-terminated child startup

VERIFIED: frozen `start()` and `send()` treat either a non-null `exitCode` or `signalCode` as an exited child (`rpc-client.ts:148, 667`). Native `verify_started` now rejects `ExitInfo` with either a code or signal; `validate_request_state` already caches any observed exit before a request write. `signal_only_startup_rejects_and_caches_send_error` compares startup and the subsequent command error with the frozen client for `SIGTERM`, `SIGUSR2`, and `SIGKILL`. Before the fix, the test failed because native returned `{ok:true}` while frozen returned the signal-specific process-exit error; it now passes 1/1 at `/tmp/pi-rust-repin3/modes/rpc-client-signal-only-startup-green.log`.

### Startup-signal oracle synchronization at 0da55c1d3

**VERIFIED:** `/tmp/pi-gate-69a151187-nextest.log:1637–1656` shows native startup rejecting with the SIGKILL process-exit error while the frozen start promise already resolved `{ok:true}`. Frozen `start()` checks the recorded child exit after its 100 ms timer (`rpc-client.ts:124–129, 152–163`); The Rust test polls `start()` once and holds its continuation until the child exits. Waiting for exit before awaiting an already-running JS promise did not impose that ordering.

**VERIFIED (Node 26.13.0):** Immediate real SIGKILL from the parent is not sufficient. A check-phase probe spawned the private child, sent SIGKILL immediately, and stalled the parent's event loop for 200 ms. Frozen `start()` returned `{ok:true}` before the observed real exit `{code:null,signal:"SIGKILL"}`. The oracle now gates only the existing 100 ms startup timer callback until that child has actually exited. It restores `globalThis.setTimeout` in `finally` immediately after synchronous timer registration, before awaiting exit. Both clients still run the real fixture and receive its real signal. Production code and timeouts are unchanged.

**VERIFIED (RED → GREEN):** `signal_only_startup_rejects_and_caches_send_error` adds a SIGKILL case with a 250 ms Node preload before the child script can signal itself. With the old oracle, the test failed at the startup comparison (`SIGKILL, slow startup: true`): Rust returned the signal-exit error, frozen returned `{ok:true}`. With the gated callback, the test passes the slow case and all three original signals, comparing both startup and cached send errors exactly (`Agent process exited (code=null signal=<signal>). Stderr: `). A slow startup, normal `send`, and another startup-signal request also succeeded in the same oracle process, with exact responses. All 11 RPC client library tests passed, and the regression passed alone under the gate's `cargo nextest` runner (1/1). The `suite_modes` RPC client filter passed 42/44 tests under `cargo test`; the two unchanged frozen-server getter/export tests timed out there and both passed (2/2) using the gate's per-test-isolated `cargo nextest` runner. Pinned `tsgo` typecheck, `cargo fmt --all -- --check`, and strict targeted Clippy (`-p pi-coding-agent --lib --test suite_modes -- -D warnings`) passed. Local proof logs: `target/startup-signal-red.log`, `target/startup-signal-green.log`, `target/startup-signal-nextest.log`, `target/startup-signal-frozen-server-nextest.log`.

### Closed-stdin fixture at 0da55c1d3

**VERIFIED:** `/tmp/pi-gate-44828e535-nextest.log:5344–5352` records `write EPIPE` for both requests on each client, but only the Rust results include the libuv assertion in the stderr suffix. A direct Node v26.11.1 probe of the old fixture reproduced SIGABRT after readiness and a hang at stdin EOF.

The shared child reads one byte from fd 0 without opening the stdin stream, closes fd 0, then emits `stdin_closed`. The existing interval only keeps the child alive; it does not time either write. `rpc_client_stdin_error_uses_node_text_and_rejects_every_pending_request` checks both clients against two exact `Agent process stdin error: write EPIPE. Stderr: ` messages (empty stderr, including the trailing space). **VERIFIED (Node v26.11.1):** the second write returned EPIPE with empty child stderr, the child stayed alive until SIGTERM, and EOF and EBADF exited without readiness.

## Coverage matrix

| Frozen surface/lines | Native behavior | Proof level |
|---|---|---|
|26–43 options,80–155 start | Every option string stays JsString until Node's OS UTF-8 boundary; file/argv/cwd/env validation and JS own-key/inherited override ordering; executablePath;100ms check; original synchronous errors vs retained asynchronous failed-child identity | Actual-source/private-process RED→GREEN for missing executable, empty/NUL file, raw argv/cwd/env, mixed validation precedence, inherited/numeric env keys; native executable/argument-order proof. 258073c32 historical proof: startup accepted a signal-only child before a later send failure; the e731 delta above now rejects it during startup. Shared signal_name matches all31 Node Linux constant numbers, canonical alias spellings proven by private exits |
|158–181 stop | One owned shared completion, not mutex-serialized retries; detach callbacks while preserving/draining live stdout; reject pending, TERM→KILL→failure; failed stop retains child and next send reports previous failure | Actual-source concurrent-stop source2/native4 RED→GREEN; real writing child's EPIPE RED→GREEN; native lifecycle18/18 and11 client lib process/error cases GREEN |
|119–135 exit/error/stdin | Process identity guards; once-only child error observer; first error wraps message/rejects pending, repeated error uses original native uncaught authority; queued FIFO writes don't block stop and EPIPE rejects every pending request | Real non-reading2MiB stdin and closed-stdin actual-source RED→GREEN. Once EPERM/repeated-uncaught, ESRCH and native wait EIO GREEN at76b2e465; injected EINVAL/ENOSYS native Result GREEN |
|186–208 onEvent/stderr | Snapshot listener dispatch, synchronous unsubscribe; Result callbacks; raw JSON event values; per-chunk Node Buffer UTF-8 decoding | Current-pin differential verifies self-unsubscribe and callback failure against the source snapshot loop. Stderr descriptor proofs remain historical at the prior checkpoint. |
|549–580 handleLine | Ignore parse failures, arrays, non-objects, and frames without a string `type`; correlate matching string ids; return matched envelopes raw; snapshot listeners for other valid frames | `rpc_client_line_dispatch_ignores_non_object_or_untyped_frames`, `rpc_client_listener_throw_and_snapshot_unsubscribe_match_the_source_loop`; raw envelope differential remains covered |
|586–627 send | Request correlation, id appended last, 30s response timer, cached input errors; raw envelopes return without DTO conversion | Existing raw-envelope, timer and lifecycle actual-source proofs |
|`respondToExtensionUiRequest` | Send a typed UI response without an RPC id; resolve after the stdin write callback, with no server acknowledgment | `rpc_client_sends_extension_ui_responses_without_an_rpc_acknowledgement` compares all three response payloads to the pinned client |
|Void command wrappers | Call `getData` and reject when the response has `success: false`; successful void calls still return no data | `rpc_client_void_command_helpers_throw_server_errors` covers all 13 changed wrappers against the pinned client |
|631–639 getData | Boolean(success), new Error(error) with undefined/default and ToPrimitive TypeError; raw/undefined-aware data before declared decoding; exact nullable field-access errors | Actual-source success truthiness/error construction GREEN; explicit typed boundary and raw entry/leaf UTF-16 differentials GREEN |
|469–535 wait/collect/promptAndWait | Wait for `agent_settled`; remove the terminal subscription; preserve binary64 Node timeout normalization; observe timeout results before prompt acknowledgment and cancel collection if prompt rejects | `rpc_client_waits_for_agent_settled_after_agent_end`; `prompt_and_wait_observes_collector_timeout_and_cancels_after_prompt_error`; current-pin timer differentials |

## Every declared command method

The old-only `get_available_thinking_levels` method/DTO is removed. Each row below sends the literal source body; optional properties are omitted, never null-defaulted.

| Methods | Wire/return contract | Proof |
|---|---|---|
|prompt, steer, followUp, abort, interrupt | Void wrappers reject when the server returns `success: false` | `rpc_client_void_command_helpers_throw_server_errors` covers these methods and the remaining void wrappers against the pinned source |
|newSession | parentSession?, `{cancelled}` | Actual frozen-server getter fixture, independent fresh session |
|getState | RpcSessionState with domain Model and all declared state fields | Actual frozen-server exact parsed wire-value comparison |
|setModel, cycleModel, getAvailableModels | Declared ModelReference/ModelInfo, not over-strict full Model; raw strings and ordered unknown model properties | Partial-model actual-source RED→GREEN plus actual frozen-server responses |
|setThinkingLevel, cycleThinkingLevel | Checked void level / nullable `{level}` | Void wrapper differential and actual frozen-server nullable getter |
|setSteeringMode, setFollowUpMode | Literal queue mode; unsuccessful responses reject | Void wrapper differential and RPC server matrix |
|compact, setAutoCompaction | customInstructions? / enabled; CompactionResult; unsuccessful auto-compaction responses reject | Native compact payload tests, void wrapper differential, and actual frozen-server compaction in its own persisted scenario |
|setAutoRetry, abortRetry | enabled / checked void commands | Void wrapper differential and RPC server matrix |
|bash, abortBash | command / BashResult; unsuccessful abort responses reject | Native payload test, void wrapper differential, and actual frozen-server bash response |
|getSessionStats | SessionStats | Native payload test and actual frozen-server response |
|exportHtml | outputPath?; raw `{path}` | Actual frozen server lone-surrogate outputPath RED→JsString GREEN; full getter matrix |
|switchSession, fork, clone | Literal paths/entry id; cancelled or text/cancelled records | Actual frozen-server success in independent fresh persisted scenarios; native clone wire assertion |
|getForkMessages, getEntries, getTree | `.messages` projection / entries/tree with nullable raw leaf ids; typed `get_tree` preserves `branchSummarySkipPrompt` | Actual frozen-server getter matrix compares decoded results with complete response data; raw entry/leaf actual-source RED→GREEN in final16-case client differential |
|getLastAssistantText, setSessionName | `.text` projection nullable raw text / checked void name update | Actual frozen-server getter, void wrapper differential, DTO/server matrix |
|getMessages, getCommands | `.messages` / `.commands` projection | Actual frozen-server getter values, including nonempty messages/commands |

## Stderr descriptor boundary

Frozen :119–122 appends each decoded chunk before mirroring it. Node's bundled createWritableStdioStream chooses TTY/FILE/PIPE/TCP or a dummy writable (local runtime source saved in the proof directory); libuv1.52.1 `src/unix/tty.c:370–447` supplies uv_guess_handle's categories. Native safe fstat/IsTerminal/SO_TYPE/getsockname matches those categories: regular/character FILE, tty or stream Unix/TCP, FIFO, otherwise discard. Closed/unrecognized descriptors discard only the mirror; getStderr still retains the original child data. No block device writes, new package/version, alternate sink or accepted semantic gap is added. The net feature on the existing rustix dependency is approved; Cargo.lock must remain unchanged.

Actual private-process proofs cover a broken peer socket (EPIPE), /dev/full (filesystem ENOSPC text), directory/datagram dummy sinks and fd2 closed before exec. Canonical default Node and native fatal statuses must match, even when the reporter cannot write to that same sink. No host stderr or resource limit changes; core limits are lowered only inside disposable crash probes.

## Typed return-boundary gaps (main ruling2026-10-24)

Every property emitted by the actual frozen server must decode without error or loss. `rpc_client_frozen_server` compares each typed result to its actual logged source response (the field selected by frozen first, where applicable). The first complete matrix passed atd8a1dc7e; the later raw export falsifier exposed/corrected client-only path String. No missing core response field was found in that matrix. The post-parent transport rerun passes both actual-source getter tests, including independent destructive sessions and raw export paths.

Foreign/malformed peer values that cannot inhabit the declared return type reject explicitly with Result. Successful decoding must reserialize to the same parsed value; unknown fields are never silently dropped. This approved(c) boundary is per getter:

| Getter | Explicitly rejected nonrepresentable values |
|---|---|
|newSession, switchSession, clone | Missing/non-boolean cancelled; extras no frozen server emits |
|getState | Missing/mistyped state fields, invalid shared enum/domain Model fields, foreign extras |
|setModel | Missing/non-string provider/id; other properties remain raw and ordered |
|cycleModel | Non-null malformed model reference/thinkingLevel/isScoped; foreign outer extras; model extras remain raw/ordered |
|getAvailableModels | Missing/non-array models or missing/mistyped declared ModelInfo fields; model extras remain raw/ordered |
|cycleThinkingLevel | Non-null malformed level or foreign extras |
|compact | Missing/mistyped CompactionResult fields or foreign extras |
|bash | Missing/mistyped BashResult fields or foreign extras |
|getSessionStats | Missing/mistyped SessionStats/context/token fields or foreign extras |
|exportHtml | Missing/non-string path or foreign extras; all UTF-16 string paths are represented |
|fork | Missing/non-string text or non-boolean cancelled; foreign extras |
|getForkMessages | Missing/non-array messages; malformed entryId/text items or foreign item extras |
|getEntries, getTree | Invalid entry/tree records, non-string/non-null leafId or foreign extras; all UTF-16 leaf ids are represented |
|getLastAssistantText | Missing text is rejected, not normalized to null; non-string/non-null text rejects |
|getMessages | Invalid AgentMessage declared fields or foreign extras, including unrepresentable nested typed image/domain metadata |
|getCommands | Missing/mistyped declared slash-command/sourceInfo fields or foreign extras |

Missing/null data followed by a frozen local property access raises the exact TypeError before this boundary; successful missing direct data instead reaches the explicit typed Result error. Void client wrappers call `getData` and reject unsuccessful responses; raw `send` still returns the envelope. The server's own JsValue ingress and unknown echoes are not narrowed by these DTO rules.

## Discrepancies and approved runtime/language boundaries

| Classification | Exact scope |
|---|---|
|Historical discrepancy, superseded by e731bb033 | At 258073c32 frozen startup checked exitCode only: a signal-only exit succeeded in start but its cached error rejected send. Current pinned startup checks exitCode and signalCode; synchronized real-exit proof above covers the changed behavior |
|Current-pin match | `handleLine` ignores parse failures, non-objects, arrays, and frames without a string `type`; it correlates string ids and snapshots listeners. A callback error stops dispatch for that line and stays inside the source-equivalent catch. | Current-pin cases `rpc_client_line_dispatch_ignores_non_object_or_untyped_frames` and `rpc_client_listener_throw_and_snapshot_unsubscribe_match_the_source_loop` |
|Approved language gap | Public Rust SDK futures start on first poll and dropping a caller-owned future cancels its continuation (main2026-10-24 ruling). A queued request is still sent FIFO and its response stays correlated/discarded, not misrouted. Current-pin `promptAndWait` observes collection timeout results before the prompt acknowledgment and cancels the collector after prompt failure; explicit caller cancellation aborts the owned worker |
|Approved runtime gap | Child envp order is std Command's sorted order rather than Node insertion order; names/values and pre-spawn validation order remain exact. See [accepted shared-spawn item](child-process.md#open-shared-spawn-item) and AGENTS user decision2026-10-24. No backend or test exclusion added |
|Approved timer gap | TimeoutOverflowWarning, TimeoutNegativeWarning and TimeoutNaNWarning are not emitted natively; normalization/error values match. Source warnings remain visible in proof logs; OS timer precision/interleavings retain the shared runtime boundary |
|Approved runtime-oddity gap | requestId uses native u64, not JS Number's stagnation after2^53 increments. Main2026-10-24 classified this unreachable private-state behavior as a runtime oddity; no collision-promise machinery is added |
|Approved injected-fault gap | EINVAL/ENOSYS for fixed valid TERM/KILL is unreachable on supported platforms without an injected/backend fault (main2026-10-24 ruling). Native stop returns the original immediate Result error and does not port Node's orphan termination timer after a synchronous throw |
|Native-only proof/gap | A Tokio child wait failure has no frozen child-process callback counterpart. It must reject pending explicitly as a process error rather than disappear. Fault-injected boundary proof, not a claim to have produced a real kernel wait failure |
|Permission proof limitation | Ordinary same-uid private children do not supply a real setuid-free EPERM setup here. Source Node handle-return injection and native KillFn EPERM injection prove once-error/repeated-uncaught behavior; no real-kernel permission-failure claim or ignored test is added |
|Shared approved boundaries | JS stacks omitted, owned return values instead of JS aliasing, opaque scalar domain metadata, and host/runtime-dependent independent producer interleavings follow AGENTS. Built-in collection/wait consumers rely on live unsubscribe and are implemented explicitly |

## Final proof and exclusions

The [checkpoint proof](../rpc-client-proof.md) is historical for the common pin. Current pin `258073c32` passes 18 `differential_rpc_client` cases, 2 actual frozen-server getter cases, 15 `rpc_types` cases, and the collector timeout/cancellation library test 1/1. Logs are under `/tmp/pi-rust-repin2/cli/logs/rpc-client-focused-*` and `rpc-client-collector-lifetime-current-pin-node-26.11.1.log`. The full mode suite and Clippy remain at the integration gate. No source test/assertion is weakened or ignored.

Broader legacy JSONL serializer/string-chunk exclusions are not revalidated by this client slice; its actual process transport is byte based. No push, deployment, live provider/state, new crate/version or spawned agent is part of this checkpoint.

## Re-pin 293fea626 (58ecce8b0)
`RpcClient::detach_running_tool` sends the new `detach_running_tool` command and returns the response data's `detached` boolean; `repin5_rpc_client_decodes_detachment_from_frozen_server` checks actual frozen bytes.

Bug hunt 2026-11-28: an abandoned or timed-out request releases its pending correlation (frozen timer deletes it, rpc-client.ts:645-677), so a late reply reaches listeners as an unmatched response. Proof: `abandoned_request_releases_its_correlation_so_a_late_response_is_an_event`. Recorded gap: stderr mirroring writes fd2 synchronously; pipe backpressure on fd2 can stall the reader task (Node queues writes).

Bug hunt 2026-11-30: `get_tree` decodes deep trees without recursion (see session-manager and js-json traces). Proof: `get_tree_round_trips_a_long_linear_session_through_the_real_rpc_server`.

Fixture setup 2026-12-01 (`67e5d95a7`): `/tmp/pi-gate-67e5d95a7-nextest.log` records `CollectTimeout` with empty stderr at the first getter seed, before wire comparison. The exact original stall point is not in that log. Temporary complete-frame and provider timing showed all 11 real seed prompts settling in 5–34 ms after prompt acknowledgement, with no observed faux workload block. Collection starts before acknowledgement and covers remaining server startup; use the existing `DEFAULT_EVENT_TIMEOUT` (60 s) for both getter and lone-surrogate export setup, with scenario and seed-step errors.

Delay proof: a temporary 12 s wait before the first actual faux response reproduced both setup failures with 10 s, then all three actual frozen-server tests passed with the normal default (six delayed responses at 12,005–12,007 ms and 11 `agent_settled` frames). The delay and timing instrumentation were removed. Fresh server/session setup for every scenario, seed content, all wire equality checks, and independent timeout tests are unchanged. Clean-harness nextest: 45/45 RPC-client tests, including the collector timeout/cancellation library test, with no retries. Proof logs in `target/proof-getter-setup/` (`baseline-complete-frames.log`, `delayed-red.log`, `delayed-green.log`, `nextest-focused.log`).
