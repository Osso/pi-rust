# Native user extension identity

Rust loads registered native ports through existing settings extension paths, package manifest entries (`settings.packages` → `package.json` → `pi.extensions`), and auto-discovered extension paths. It does not execute TypeScript.

- Exact resolved-path and original-path factory registrations take precedence.
- Otherwise, inspect at most three directories, starting with the resolved entry file's directory, for the nearest `package.json`. Use its nonempty string `name`; if no usable name exists, use the entry file stem. Look up `<native:IDENTITY>`.
- For a file directly under a named project's `.pi/extensions/`, use `<native:PACKAGE/.pi/extensions/FILENAME>` so sibling extensions select different ports.
- Without a usable manifest identity, a directory entry at `extensions/NAME/index.ts` or `index.js` uses `<native:extensions/NAME/FILENAME>`. An unrelated `index.ts` does not select Sketchy.
- Register native ports with `ExtensionRegistry::register_hidden("<native:IDENTITY>", factory)`. `load_registered` must never load native ids, including ids registered through `register`.
- Native identity lookup does not replace the extension's original path, resolved path, or source metadata. Listings and diagnostics retain the real user path.
- An unmatched path retains `Extension does not export a valid factory function: <path>` and the existing command exit behavior.
- Tool approval follows the [AgentSession tool approval contract](agent-session-tool-approval.md).

- The `pi` binary passes the native-port registry to every resource loader it builds (startup and project-trust bootstrap), so settings `packages` and auto-discovered extension files select native ports. Proof: `native_user_extensions_process` real-startup test (RED reproduced the user-reported invalid-factory errors).
- The native [`regex_replace` tool](native-regex-replace.md) links its engine; package discovery does not require a separately installed replacement executable.
- The [native Sketchy wrapper](native-sketchy.md) retains the installed Node engine and uses the hidden directory-entry identity `<native:extensions/sketchy/index.ts>`.

## Bundled Claude bridge coexistence

- [x] When an explicit inline factory has path `<first-party:claude-bridge>`, omit extension paths whose nearest package manifest has the exact name `pi-claude-bridge`; keep unrelated extension paths. Preserve the first matching resolved entry available at factory activation for SDK discovery, without changing the built-in extension identity.
- [x] Without that inline factory, a configured package path with that manifest name can select the hidden native `<native:pi-claude-bridge>` factory. The native ID does not itself activate the bundled-package filter.

## Tests asserting this spec

- `crates/pi-coding-agent-tools/src/core/extensions/native_identity_tests.rs`: `native_settings_packages_resolve_manifest_entries_to_native_identity`.
- `crates/pi-coding-agent/tests/resource_loader.rs`: `bundled_claude_bridge_filters_package_and_direct_paths_in_both_load_phases`.
- `crates/pi-coding-agent/tests/main.rs`: `first_party_factories_load_and_register_agent_tools` loads the default first-party Claude bridge factory.
- `crates/pi-coding-agent/tests/native_user_extensions_process.rs`: `startup_resolves_native_ports_from_user_package_and_extension_paths`; `startup_claude_bridge_discovers_sdk_executable_from_installed_package` launches the SDK executable from a relative settings package path and also verifies discovery from the built-in install directory with no package setting.
