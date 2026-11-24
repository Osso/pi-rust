# Event bus

The event bus delivers channel events to matching listeners. Extension listeners report failures through the extension runtime. [Traceability](../porting/traceability/event-bus.md) maps the pinned source and proof.

## What it must do

- [x] Emit channel data to matching listeners in registration order.
- [x] Keep dispatching after a listener fails and report the failure through the shared bus logger.
- [ ] When an extension listener fails and a runtime reporter exists, report its extension path, `events:<channel>`, error message, and stack; do not send the handled error to the shared bus.
- [ ] When no runtime reporter exists, return the original extension-listener error to the shared bus logger.
- [x] Unsubscribe one listener without affecting others; clear all listeners when requested.

## How it works

- [Pinned-source and native mapping](../porting/traceability/event-bus.md).

## Implementation inventory

- `crates/pi-coding-agent-data/src/core/event_bus.rs`: shared channel dispatch, listener subscriptions, and error logging.
- `crates/pi-coding-agent-tools/src/core/extensions/types.rs`: per-extension event wrapper.
- `crates/pi-coding-agent-tools/src/core/extensions/extension_runtime.rs`: optional error reporter.
- `crates/pi-coding-agent-tools/src/core/extensions/runner.rs`: binds the reporter to extension error listeners.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/event_bus.rs`: channel delivery, failure isolation, unsubscribe, clear, and request listeners.
- `crates/pi-coding-agent/tests/extensions.rs`: per-extension reporting and shared-bus fallback tests (targeted verification pending).

## Known gaps (current cycle)

- [ ] Verify the new extension error-reporting tests.

## Out of scope

- Promise-returning listeners are NOT APPLICABLE: native event handlers are synchronous Rust functions and cannot return promises.
