# Pyrun named sessions

Pyrun evaluations use the frozen contract in `packages/coding-agent/extensions/pyrun/src/`. A named evaluation keeps one Python interpreter for its Pi session, session name, working directory and runner command. An unnamed evaluation uses a fresh interpreter. The transport and proof map are in [Pyrun traceability](../porting/traceability/pyrun-extension.md#session-proxy).

## What it must do

### Session identity and lifetime

- [x] Scope a named interpreter by session path, session name, cwd, runner command and runner arguments; exclude the environment from the key.
- [x] Reuse Python `ctx` for repeated calls with the same named identity and isolate different names.
- [x] Give unnamed calls fresh Python interpreters and separate runner processes.
- [x] Run Python in the evaluation context's cwd, including bwrap-wrapped runners.
- [x] Transfer proxy ownership to a live Pi process that resumes the session.
- [x] Exit a proxy after its owner exits or after the configured idle interval, and remove its socket and log.
- [x] Reject a second evaluation of a busy named session immediately with the supported wait, cancel or alternate-session guidance.
- [x] Cancel Python when the requesting socket disconnects, and do not connect for an already-aborted request.

### Runner and bridge protocol

- [x] Write at most one request to a runner until that request's final result, parse failure, callback failure or abort completes.
- [x] Preserve omitted fields, explicit JSON `null`, JavaScript number formatting and final-result key order across runner and proxy messages.
- [x] Relay progress messages and Pi bridge requests over the same connection.
- [x] Return explicit `null` as a handled Pi result, omit `result` for an unhandled request, and return bridge errors as error replies.
- [x] Keep runner startup serialized and share one proxy startup among concurrent ensures.

### Detached evaluation

- [x] Start or reuse a named proxy before launching a detached named evaluation; launch unnamed evaluations without a socket.
- [x] Write version-4 launch manifests with an optional `sessionSocketPath` and validate their checksum, version and required field shapes.
- [x] Match a restored tool call while ignoring only its volatile `params.pi` snapshot.
- [x] Dispatch foreground Pi bridge requests without blocking detached-job observation, and stop response polling when the evaluation has settled.

## How it works

- [Transport, lifecycle and proof map](../porting/traceability/pyrun-extension.md#session-proxy)
- [Native architecture placeholder](../wiki/systems/pyrun-sessions.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/session_proxy.rs` — named-session socket proxy and client.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/runner.rs` — JSONL runner client and wire types.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/detached_runner.rs` — launch manifest and detached settlement.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/detached_evaluation.rs` — durable launch, restore and foreground observation.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/eval_tool.rs` — result formatting and bounded console history.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/pyrun/index.rs` — extension registration and runner cwd selection.
- `crates/pi-coding-agent/src/bin/pi.rs` — internal proxy dispatch before Tokio startup.
- `crates/pi-coding-agent/src/cli_entry.rs` — asynchronous internal proxy dispatch for library callers.
- `crates/pi-coding-agent/src/internal_runner.rs` — internal mode constant and synchronous dispatch.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/pyrun_session_proxy.rs` — identity, reuse, isolation, cwd, startup, owner transfer, idle restart, busy rejection, cancellation and bridge relay.
- `crates/pi-coding-agent/tests/pyrun_extension.rs` — FIFO, cwd, JSON semantics, bridge replies and abort behavior.
- `crates/pi-coding-agent/tests/bin/pyrun_detached_lifecycle.rs` — real named and unnamed detached launches, cwd, context reuse and Pi bridge relay through production dispatch.
- `crates/pi-coding-agent/tests/differential_pyrun_detached.rs` — bidirectional version-4 manifest, runner wire and socket-key proof.
- `crates/pi-coding-agent/tests/detached_pyrun.rs` — manifest validation and invocation.
- `crates/pi-coding-agent/tests/detached_pyrun_evaluation.rs` — restore, replay, bridge and observation behavior.
- `crates/pi-coding-agent/tests/detached_pyrun_runner_process.rs` — process-boundary settlement and bridge behavior.

## Known gaps (current cycle)

- None for the named-session slice.

## Out of scope

- Windows named-pipe transport for the Unix-socket proxy. The existing Windows runner termination behavior is unchanged.
- OS-fault injection and scheduler-race proof beyond the repository's standing parity policy.
