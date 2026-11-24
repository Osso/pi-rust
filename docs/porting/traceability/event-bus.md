# coding-agent event-bus traceability

Pinned source: `packages/coding-agent/src/core/event-bus.ts` at `258073c32`.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `createEventBus` and `safeHandler` | Emit to listeners for one channel; catch a failing listener, log it, and continue dispatch | `EventBusController::emit_request` snapshots listeners, reports each error, and continues. Existing tests cover channel delivery, failure isolation, unsubscribe, clear, and recursive dispatch. |
| `createExtensionEventBus` | Wrap one extension's `on`; when `runtime.reportError` exists, report `extensionPath`, `events:<channel>`, error message, and stack; otherwise rethrow to the shared bus logger | `ExtensionEventBus`, `ExtensionRuntime::report_error`, and the reporter bound by `ExtensionRunner::new`. `extension_event_bus_reports_listener_errors_and_continues_dispatch` and `extension_event_bus_uses_shared_logging_without_runtime_reporter` pass 2/2. |
| `await handler(data)` | Promise-returning handlers are awaited by the JavaScript source | NOT APPLICABLE: native `EventBus::Handler` is synchronous and cannot return promises. |
| `emitter.off` and `clear` | Unsubscribe one listener or remove all listeners | `Subscription::unsubscribe` and `EventBusController::clear`; existing `event_bus.rs` tests cover both. |

## Re-pin finding (258073c32)

VERIFIED: the source delta since `4f9e6f8a4` adds `createExtensionEventBus`; the shared `createEventBus` dispatch is unchanged. Before this change, native `ExtensionEventBus::on` passed each handler directly to the shared bus, so its errors were logged instead of being reported with the owning extension path and `events:<channel>` context.

## Proof

- Existing shared-bus behavior: `crates/pi-coding-agent/tests/event_bus.rs`; `suite_core_2 event_bus::` passes 9/9.
- New extension wrapper behavior: `crates/pi-coding-agent/tests/extensions.rs`; run `cargo test -p pi-coding-agent --test extensions extension_event_bus_`.
- The full `extensions` target passes 32/32. Focused Clippy, `cargo fmt --check`, and source inventory pass. The independent lane gate remains open.
