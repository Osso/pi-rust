# extensions/factory-registrations.ts traceability

Pinned source: `packages/coding-agent/src/core/extensions/factory-registrations.ts` at `258073c32`.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `captureFactoryRegistrations` | Snapshot registered flag names, flag values, pending provider registrations, and listeners added while the factory runs | `FactoryRegistrationRollback::capture` snapshots runtime maps/vectors and the identities of existing tracked event subscriptions. |
| `rollback` | Remove factory listeners, remove newly registered flag names, restore flag values and pending providers, then rethrow | `FactoryRegistrationRollback::rollback` unsubscribes only listeners added by that factory and restores flag-name and runtime snapshots; `load_extension_from_factory` and the registry path-loader return the original error. Failed extension-local flag definitions are discarded with the failed `Extension`. |
| `loadExtensionFromFactory` | Successful factories retain their registrations | The success control test keeps the flag value, pending provider, and listener. |
| Pending-provider boundary | Only registrations waiting for runner binding are rolled back | Native immediate provider handlers match this boundary; they are not pending factory registrations. |

## Re-pin finding (258073c32)

VERIFIED: native `load_extension_from_factory` previously invoked `factory(&api).await?` without rollback. A failing factory could therefore leave a flag default, pending provider, or tracked event listener in shared state. The new checkpoint restores those states while retaining pre-existing registrations.

Registered flag-name ownership is captured and restored here. Final default reapplication belongs to `extensions/flag-defaults.ts`.

## Proof

- RED: `failed_factory_rolls_back_flags_providers_and_event_listeners` observed the failed factory's flag value still present.
- GREEN: focused factory tests pass 3/3, flag-name rollback passes, and the full `extensions` target passes 38/38. The path-loader test reproduced and closed a second bypass of the shared rollback helper.
- Focused Clippy, `cargo fmt --check`, and source inventory pass. The independent lane gate remains open.
