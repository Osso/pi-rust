# coding-agent event-bus traceability

Pinned source baseline: `packages/coding-agent/src/core/event-bus.ts` at `258073c32`; re-pin target: `e731bb033`.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `createEventBus` and `safeHandler` | Emit to listeners for one channel; catch a failing listener, log it, and continue dispatch | `EventBusController::emit_request` snapshots listeners, reports each error, and continues. Existing tests cover channel delivery, failure isolation, unsubscribe, clear, and recursive dispatch. |
| `createExtensionEventBus` | Wrap one extension's `on`; when `runtime.reportError` exists, report `extensionPath`, `events:<channel>`, error message, and stack; otherwise rethrow to the shared bus logger | `ExtensionEventBus`, `ExtensionRuntime::report_error`, and the reporter bound by `ExtensionRunner::new`. `extension_event_bus_reports_listener_errors_and_continues_dispatch` and `extension_event_bus_uses_shared_logging_without_runtime_reporter` pass 2/2. |
| `createReloadableEventBus` / `renew` | Track listeners by extension generation; remove only the previous generation while preserving direct shared-bus listeners and the current generation | `ReloadableEventBus`, `create_reloadable_event_bus`, and `DefaultResourceLoader::reload_with`; unit and resource-loader tests below. |
| `await handler(data)` | Promise-returning handlers are awaited by the JavaScript source | NOT APPLICABLE: native `EventBus::Handler` is synchronous and cannot return promises. |
| `emitter.off` and `clear` | Unsubscribe one listener or remove all listeners | `Subscription::unsubscribe` and `EventBusController::clear`; existing `event_bus.rs` tests cover both. |

## Re-pin finding (258073c32)

VERIFIED: the source delta since `4f9e6f8a4` adds `createExtensionEventBus`; the shared `createEventBus` dispatch is unchanged. Before this change, native `ExtensionEventBus::on` passed each handler directly to the shared bus, so its errors were logged instead of being reported with the owning extension path and `events:<channel>` context.

## e731bb033 reload proof (2026-11-26)

VERIFIED (source diff): `createReloadableEventBus` adds a generation-scoped view of the shared bus; `DefaultResourceLoader.reload` renews before loading and removes previous extension listeners after publishing the new extension set.

Rust `ReloadableEventBus` tracks both ordinary and request subscriptions. `suite_core_2 event_bus::` passes 12/12, including prior-generation removal, direct-listener survival after manual unsubscribe, and request-listener renewal. Log: `/tmp/pi-rust-repin3/core-modes/event_bus-reload-9999d33b6.log`. `suite_core_4 resource_loader::` passes 35/35; `reload_replaces_extension_event_listeners_and_preserves_host_listeners` emits once to the current extension set after two reloads while the direct host listener survives. Log: `/tmp/pi-rust-repin3/core-modes/resource_loader-reload-9999d33b6.log`.

`rust-code-analysis-cli` is unavailable. Manual changed-line review found simple listener routing, generation ownership, and test flow with no warning suppressions. Current Clippy, source inventory, and the independent lane gate remain pending.

## Prior proofs

- The shared bus and extension error-reporter behavior were covered by `event_bus.rs` and the 32/32 `extensions` target before the reloadable-bus delta.
- The `258073c32` source delta added `createExtensionEventBus`; the shared `createEventBus` dispatch was unchanged.
