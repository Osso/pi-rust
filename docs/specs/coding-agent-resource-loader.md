# Coding-agent resource loader

The resource loader discovers extensions, skills, prompts, themes, context files, rules, and system prompts for a coding-agent runtime. Frozen source: `packages/coding-agent/src/core/resource-loader.ts`. See the [resource-loader traceability](../porting/traceability/resource-loader.md).

## What it must do

### Context files

- [ ] Load context candidates only when they resolve to regular files; skip directories, missing paths, and non-directory parents without warnings.
- [ ] Warn for other context-candidate stat, read, and realpath errors.
- [ ] Exclude the global project-memory file before reading it through a project `docs/local/memory.md` path, including a symlink, while still loading instruction files from that ancestor.

### Rule files

- [ ] Load only regular `.md` files, follow symlinks to regular files, skip directories and broken symlinks, sort names by UTF-16 code units, trim contents, and omit empty files.
### Resource metadata

- [ ] Preserve resolved package metadata when extension-discovered resources are added after reload, so skills, prompts, and themes retain their package or extension source information.

## How it works

- [Resource-loader branch map and proof](../porting/traceability/resource-loader.md)
- [Prompt-template parsing and diagnostics](coding-agent-prompt-templates.md)
- [Native user-extension identity and bridge coexistence](native-user-extensions.md)
- [Runtime rule scopes](rules-scope.md)

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/resource_loader.rs` — context, rule, resource, and prompt discovery.
- `crates/pi-coding-agent-tools/src/core/rules_scope.rs` — shared and scoped rule-directory mapping.
- `crates/pi-coding-agent-tools/src/core/extensions/loader.rs` — extension path resolution and native factory lookup.
- `crates/pi-coding-agent/tests/resource_loader.rs` — focused context, rules, metadata, extension, and prompt-order behavior.
- `crates/pi-coding-agent-tools/src/core/extensions/native_identity_tests.rs` — native package identity behavior.
- `crates/pi-coding-agent/tests/native_user_extensions_process.rs` — real startup through configured native package paths.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/resource_loader.rs`
- `crates/pi-coding-agent-tools/src/core/extensions/native_identity_tests.rs`
- `crates/pi-coding-agent/tests/native_user_extensions_process.rs`

## Known gaps (current cycle)

- [ ] Run the focused regression tests and close the resource-loader coverage row only after the integration gate.

## Out of scope

- Executing arbitrary TypeScript extension modules; Rust resolves registered native ports through the [native user-extension contract](native-user-extensions.md).
- OS-specific race behavior outside missing-path, non-directory-parent, and ordinary read/stat errors.
