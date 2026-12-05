# Native Sketchy wrapper

The native user extension provides interactive diagrams through the retained Sketchy Node engine, not a Rust port of its parser or renderer. Registration follows [native user extension identity](native-user-extensions.md). The [module trace](../porting/traceability/native-sketchy.md) records the dependency pin, test setup and evidence limits.

## What it must do

- [x] Discover the manifestless `extensions/sketchy/index.ts` entry through the hidden native factory, retaining its source path without executing the TypeScript wrapper or automatically enabling the extension.
- [x] Register `sketch(scene)`, `edit_sketch(changes)` and `sketch_search_parts(query)` with the reference schemas, descriptions and prompt guidance. Render complete compact scenes, apply incremental changes using the current scene and previous layout, and return part search results or exact-type pin/variant details. Report invalid or empty scenes and edits before the first successful sketch explicitly.
- [x] Save unchanged standalone HTML to `$XDG_STATE_HOME/pi/sketchy/<session-id>.html` (default state root `~/.local/state`, empty ID `sketch.html`). Replace the export on update. Return the summary, title when present, steps, up to six figure issues, viewer URL and file path; preserve reference error and state-transition behavior, including layout advancement before publication and scene advancement only after successful publication.
- [x] Serve the current HTML on a token-protected ephemeral loopback port, with live reload through authenticated SSE, a 25-second heartbeat, no-store headers and the reference content security policy. Open `browser-cli --session <session-id>:sketchy open <url>` (empty ID `default`) initially or when no client remains; update a connected viewer without opening another tab. Browser opening failure must leave a usable export and report the manual URL.
- [x] `/sketchy` reports no drawing before publication or forces the current viewer tab to open and reports the file path. Session shutdown closes the viewer and engine, retaining the export on disk. Drawing state is in memory, not restored from session history.

## How it works

- [Module trace and parity procedure](../porting/traceability/native-sketchy.md).

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/native_user_extensions/mod.rs`: hidden factory registration.
- `crates/pi-coding-agent-tools/src/core/extensions/loader.rs`: directory-entry identity resolution.
- `crates/pi-coding-agent-extensions/src/native_user_extensions/sketchy/`: `mod.rs` tools, export and lifecycle; `engine.rs` bounded Node bridge; `engine.mjs` engine adapter; `viewer.rs` loopback HTTP/SSE; three prompt text assets and their MIT license.

## Tests asserting this spec

See the [proof matrix](../porting/traceability/native-sketchy.md#proof-matrix) for exact test locations and status. The bounded comparator passed at `163a76e3d`; unchecked requirements include cases not certified by that fixture run.

## Verified limits (2026-12-05)

- [x] Production matches the reference: on 2026-12-05 aso reported `~/Repos/sketchy` at `c2fe8d5`, clean, with the recorded `parts.json`/`standalone.html` hashes, and the installed wrapper hash `843aef44…`. The comparator passed again against those inputs ([comparison proof](../porting/sketchy-comparison-proof.md)).
- [x] Real-browser proof 2026-12-05 (`live_viewer_child`): the token-protected viewer renders the stepped diagram in Chrome, an edit live-reloads the open tab without a second `browser-cli open`, shutdown closes the port, and the retained export renders offline. Production: aso's running pi-rust session exposes `sketch`/`edit_sketch` (VERIFIED by aso); that they come from the native factory is INFERRED (pi-rust does not run TypeScript extensions). HTTP transport differences and bridge limits are recorded in the trace.

## Out of scope

Replacing the Sketchy engine, installing or updating Node or Sketchy, exposing the viewer remotely, changing the browser workflow, and deploying the native wrapper.
