# Supervisor client

The client submits a decision request to the configured Supervisor session and returns its reply. Frozen source: `packages/coding-agent/src/supervisor/client.ts` at the [common pin](../porting/source-lock.json). See [Supervisor routing](../wiki/systems/supervisor.md) for runtime details.

## What it must do

### Startup and routing
- [x] Check an already-aborted signal before availability checks and again before submission.
- [x] Return a startup error without submitting when Supervisor configuration or relay availability fails.
- [x] Submit one durable request to the configured local or remote session. Route the reply to the sender session and optional agent ID.
- [x] Consume the reply from the sender's runtime mailbox. Do not poll the Supervisor request row for a response.

### Linux managed projects
- [ ] In a Linux managed project with the pilot enabled, send goal reviews, advisory requests and questions through `supervisor.sock` in the existing `project-models` mount, even when no proxy is configured. The host validates the project and session and uses its own Supervisor settings and control DB. See [Pi server](server.md#managed-project-supervisor-relay).
- [ ] Do not send approval requests through the relay. The project client does not need access to host settings or the host control DB.
- [ ] Keep the relay connection open while waiting for a reply. If the client disconnects before it receives a reply, the host cancels the pending request.

### Waiting and cancellation
- [x] Accept a reply from a local session during its restart grace. On grace expiry, return the not-running error and leave the request pending.
- [x] Accept a reply delivered through a remote relay. A remote not-running notice starts the same restart grace.
- [x] On request timeout, return an error and leave the durable request pending. Do not retry or create another request.
- [x] On abort, cancel the submitted request and return `Supervisor request cancelled`, regardless of the signal reason.
- [x] Reject a session-inspection reply as an invalid decision response.

### JavaScript timing
- [x] Timeout expiry does not cancel the request.
- [x] Build an ISO deadline from `Date.now() + timeoutMs`. Preserve invalid-date errors.

## How it works
- [Supervisor routing](../wiki/systems/supervisor.md)
- [Control database and mailbox](../wiki/systems/session-control-db.md)

## Implementation inventory
- `crates/pi-coding-agent-tools/src/supervisor/client.rs` — request lifecycle and reply handling.
- `crates/pi-coding-agent-tools/src/supervisor/ensure_running.rs` — resolve the configured session and availability.
- `crates/pi-coding-agent-tools/src/supervisor/mail.rs` — local mailbox and remote relay routes.
- `crates/pi-coding-agent-storage/src/core/session_control_db/requests.rs` — durable request lifecycle.
- `crates/pi-coding-agent-storage/src/core/session_control_db/mailbox/` — durable runtime-mailbox lifecycle.
- `crates/pi-coding-agent-tools/src/core/tools/ask_supervisor.rs` and `crates/pi-coding-agent-extensions/src/bundled_extensions/goal/supervisor_review.rs` — current callers.

## Tests asserting this spec
- `crates/pi-coding-agent/tests/supervisor_client.rs`
- `crates/pi-coding-agent/tests/supervisor_mail.rs`
- `crates/pi-coding-agent-tools/src/supervisor/client.rs::timing_gap_tests::supervisor_timing_clips_deadline_and_preserves_invalid_date` — fractional deadline clipping and exact RangeError for invalid dates.

## Known gaps (current cycle)
- [x] Normalize timeout values through the shared Node timer authority (`pi_js_compat::node_timers::normalize_timeout_delay`): out-of-range delays become 1 ms, fractional delays are kept. Node's sub-millisecond scheduling truncation is deliberately not modeled (`node_timers.rs`); `crates/pi-js-compat/tests/node_timers.rs` covers the range rules.

## Out of scope
- Launching, replacing, or stopping a detached Supervisor process. Availability checks must not start a process.
- Implementing the session-bound Supervisor server extension; that has a separate spec.
