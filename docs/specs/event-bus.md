# Event bus

The event bus delivers channel events to matching listeners. Extension listeners report failures through the extension runtime. [Traceability](../porting/traceability/event-bus.md) maps the pinned source and proof.

## What it must do

- [x] Emit channel data to matching listeners in registration order.
- [x] Keep dispatching after a listener fails and report the failure through the shared bus logger.
- [x] When an extension listener fails and a runtime reporter exists, report its extension path, `events:<channel>`, error message, and stack; do not send the handled error to the shared bus.
- [x] When no runtime reporter exists, return the original extension-listener error to the shared bus logger.
- [x] Unsubscribe one listener without affecting others; clear all listeners when requested.
- [x] Removing a reload's previous extension-listener generation preserves listeners registered directly on the shared bus and listeners registered in the current generation.

## How it works

- [Pinned-source and native mapping](../porting/traceability/event-bus.md).

## Implementation inventory

- `crates/pi-coding-agent-data/src/core/event_bus.rs`: shared channel dispatch, reloadable listener generations, subscriptions, and error logging.
- `crates/pi-coding-agent-tools/src/core/extensions/types/actions.rs`: per-extension event wrapper (`ExtensionEventBus`).
- `crates/pi-coding-agent-tools/src/core/extensions/extension_runtime.rs`: optional error reporter.
- `crates/pi-coding-agent-tools/src/core/extensions/runner.rs`: binds the reporter to extension error listeners.
- `crates/pi-coding-agent-tools/src/core/resource_loader/reload.rs`: renews extension-listener generations after each successful extension-set load.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/event_bus.rs`: channel delivery, failure isolation, unsubscribe, clear, request listeners, and reload-generation ownership; 12/12 pass.
- `crates/pi-coding-agent/tests/resource_loader.rs::reload_replaces_extension_event_listeners_and_preserves_host_listeners`: extension listener replacement across repeated loader reloads; covered in the 35/35 `resource_loader` module tests.
- `crates/pi-coding-agent/tests/extensions.rs`: per-extension reporting and shared-bus fallback tests; 32/32 pass.

## Known gaps (current cycle)

- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

- Promise-returning listeners are NOT APPLICABLE: native event handlers are synchronous Rust functions and cannot return promises.
