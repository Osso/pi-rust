# Tools manager

Discover fd/ripgrep from PATH. [Module map](../porting/traceability/tools-manager.md).

## What it must do

- [x] Try `fd` before `fdfind`; use `rg` for ripgrep. Run `--version`, suppress its stdout/stderr, and treat nonzero exit as available when spawning succeeds.
- [x] Ignore old managed binaries and offline settings. Never configure/read an agent directory, fetch HTTP, install or extract a release, or print old download/offline messages.
- [x] Return the command name when found; otherwise return no path. Silent lookup prints nothing; non-silent failure prints the missing-tool/package-manager hint.
- [x] Preserve Android's fd/ripgrep package names and trailing punctuation.

## How it works

- [Symbol/branch mapping and proof](../porting/traceability/tools-manager.md).

## Implementation inventory

- `crates/pi-coding-agent-base/src/utils/tools_manager.rs`: closed native tool domain and PATH lookup/ensure functions.
- `core/tools/{find,grep}.rs`: silent lookup consumers.
- `modes/interactive/interactive_mode.rs`: concurrent non-silent startup lookup; HTTP dispatcher remains independent.

## Tests asserting this spec

- `crates/pi-coding-agent-base/src/utils/tools_manager.rs::tests::android_install_hints_keep_the_frozen_package_and_punctuation`: exact Android package-manager hints.
- `crates/pi-coding-agent/tests/tools_manager.rs::path_lookup_probes_suppress_output_and_ignore_managed_binaries`: subprocess PATH probes, nonzero exit, stdout/stderr suppression, silent/non-silent missing hints and ignored managed binaries/offline setting.

## Out of scope

Old managed-bin/download/install behavior is removed, not a compatibility path. Invalid JavaScript tool-name values are excluded by the approved typed native API boundary. Node spawnSync's implicit default maxBuffer is an approved runtime gap: a spawnable --version command printing over1MiB stays available natively; no implicit Node buffer-limit emulation.
