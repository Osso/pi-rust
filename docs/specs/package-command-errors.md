# Package command errors

Package command execution follows frozen `packages/coding-agent/src/package-manager-cli.ts` at `4f9e6f8a4`. [Trace](../porting/traceability/package-manager-cli.md).

## What it must do

- [x] Report list failures as `Error: <message>` with exit code 1, preserving UTF-16.
- [x] Use global `npmCommand` for self-update, not a trusted project's override.
- [x] Report missing update executables as `spawn <command> ENOENT` and child termination with Node signal names.
- [x] Include the release lookup's original error message in its wrapper.

- [x] With offline mode on (`PI_OFFLINE`), `pi update` skips package updates and says so: `Skipped <source> (offline mode)` for one package, `Skipped package updates (offline mode)` for all; never `Updated` (`main_process::package_update_reports_the_offline_skip`).
- [x] `install` and `remove` succeed only when the selected settings file records the change. If that file could not be read, they fail before any change with `Error: Cannot change <scope> package settings: <reason>`; if the write fails, they print `Error: Could not save <scope> settings: <reason>` instead of `Installed`/`Removed`; both exit 1 (`main_process::package_commands_fail_when_settings_cannot_be_saved`, QA round 108).
- [x] Read stdout terminal width for update notes, independent of stdin. Empty source/option arguments follow frozen truthiness.

## How it works

- [Command trace](../porting/traceability/package-manager-cli.md).

## Implementation inventory

- `crates/pi-coding-agent/src/package_manager_cli/execute.rs`: command execution and diagnostics.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/package_command_execution.rs`.

## Known gaps (current cycle)

No open realistic-input item; whole-module audit and existing tests close this slice.

## Out of scope

Windows-only update behavior follows the repository's platform gap.

`pi config --help` and `-h` print the usage and exit 0, also without a terminal. An unknown argument is an error (exit 1). `pi config` requires a terminal on both stdin and stdout; otherwise it exits 1 with `pi config requires an interactive terminal`.
