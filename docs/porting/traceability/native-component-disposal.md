# Native component disposal through scoped chat

Frozen optional `Component & { dispose?: () => void }` dispatch is used by custom-entry.ts:81–88 and render-region-container.ts:89–97. Rust `Component::dispose` is the approved default no-op hook; existing native disposers must override it rather than silently inheriting that default.

## Complete existing-disposer inventory

| Native components | Trait dispatch |
|---|---|
| `ModelSelectorComponent`, `ToolExecutionComponent` | matching inherent disposer (close/refresh cleanup; timer retirement) |
| `BorderedLoader`, `ExtensionInputComponent`, `ExtensionSelectorComponent` | matching inherent disposer (loader/countdown retirement) |
| `ArminComponent`, `DaxnutsComponent`, `BashExecutionComponent` | matching inherent disposer (animation/loader retirement) |
| pi-tui `CancellableLoader` | matching inherent disposer (stop without inventing cancellation) |

`CustomEntryComponent` already implements the hook directly; `ExtensionComponentAdapter` already delegates the extension UI trait's disposer, including bundled/example components. Search of all crates for `fn dispose` also finds non-components (region/fixed-cell handles, countdown controller, session/process/runner/runtime/provider objects) and already-dispatched extension UI traits; these are not pi-tui Component implementations. Footer's frozen method is empty; Rust default no-op already matches (its separate legacy free function is not an inherent component method).
