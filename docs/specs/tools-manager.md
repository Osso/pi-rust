# Tools manager

Discover fd/ripgrep from PATH. [Module map](../porting/traceability/tools-manager.md).

## What it must do

See Known gaps.

## How it works

- [Symbol/branch mapping and proof](../porting/traceability/tools-manager.md).

## Implementation inventory

- `crates/pi-coding-agent-base/src/utils/tools_manager.rs`: closed native tool domain and PATH lookup/ensure functions.
- `core/tools/{find,grep}.rs`: silent lookup consumers.
- `modes/interactive/interactive_mode.rs`: concurrent non-silent startup lookup; HTTP dispatcher remains independent.

## Tests asserting this spec

None.
- Native Android hint unit test in `utils/tools_manager.rs`.

## Known gaps (current cycle)

- [ ] Try `fd` before `fdfind`; use `rg` for ripgrep. Run `--version`, suppress its stdout/stderr, and treat nonzero exit as available when spawning succeeds — no automated test since the TS oracle removal.
- [ ] Ignore old managed binaries and offline settings. Never configure/read an agent directory, fetch HTTP, install or extract a release, or print old download/offline messages — no automated test since the TS oracle removal.
- [ ] Return the command name when found; otherwise return no path. Silent lookup prints nothing; non-silent failure prints the missing-tool/package-manager hint — no automated test since the TS oracle removal.
- [ ] Preserve Android's fd/ripgrep package names and trailing punctuation — no automated test since the TS oracle removal.

No open module gap beyond the explicitly classified runtime/typed-input exclusions below. Own tools-manager source has zero primary clippy diagnostics; package-wide coding-agent lint debt remains parent-owned.

## Out of scope

Old managed-bin/download/install behavior is removed, not a compatibility path. Invalid JavaScript tool-name values are excluded by the approved typed native API boundary. Node spawnSync's implicit default maxBuffer is an approved runtime gap: a spawnable --version command printing over1MiB stays available natively; no implicit Node buffer-limit emulation.
