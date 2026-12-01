# Coding-agent package-manager CLI

Frozen: `packages/coding-agent/src/package-manager-cli.ts` at `258073c32` (782 lines; prior full audit at `4f9e6f8a4`, 779 lines).
Native: `crates/pi-coding-agent/src/package_manager_cli.rs`.

**Done at the user-observable parity bar.** Whole-module audit plus existing tests. Native regressions cover each found discrepancy; no new frozen differential or matrix. [Contract](../../specs/package-command-errors.md).

## Re-pin audit — 258073c32

- **VERIFIED (pinned source diff):** positional lookup now uses `rest[index] ?? ""`; install/remove return handled when `source` is falsy after the earlier missing-source validation.
- **INFERRED (control-flow audit):** ordinary CLI argument lists are dense, so the indexed fallback does not change CLI behavior. The later install/remove guard is unreachable after the existing falsy-source validation. Only sparse direct arrays distinguish the fallback, and native CLI argument slices do not represent holes.
- **VERIFIED (Node v26.11.1 + Rust):** `suite_modes package_manager_cli::` passes 11/11, including current-source help/validation differentials. Log: `/tmp/pi-rust-repin2/cli/logs/package-manager-cli-current-pin-node-26.11.1.log`.
- No Rust runtime change is required for this pin delta. [Contract](../../specs/package-command-errors.md).

## Exports and branches

- `PackageCommand` maps to the native enum; parsing/alias/help/validation priority and update-target selection are tested in `tests/package_manager_cli.rs` and the existing `differential_package_manager_cli.rs` frozen output tests. `handlePackageCommand` maps to validation plus `execute_package_command`, preserving UTF-16 argv and diagnostic/output text.
- `PackageCommandRuntimeOptions` maps to the existing host effects' extension factories. Settings creation, saved trust for update, command trust override/default/extension decisions, warnings and local-write rejection use the real SettingsManager/ProjectTrustStore and production loader.
- `handleConfigCommand` maps to validation plus `execute_config_command`: non-config argv is unhandled; only trust flags affect config; old local/extra arguments are ignored. One package resolution result goes to the concrete TUI selector. Existing real-terminal proof is retained.
- Install/remove/list/update execution, progress filtering, error catch boundaries, user/project list order, extension-before-self ordering, current/newer/force/renamed release plans, unavailable installation instructions, notes, child steps, nonzero exit/signal/spawn errors and fallback instructions are covered by `tests/package_command_execution.rs`. Effects injection does not replace the real command settings/trust setup in those tests.
- Self-update reads global npmCommand, not merged project settings. It uses the existing release/config helpers and propagates the complete frozen release-lookup error. Windows-only quarantine/restriction paths remain the repository platform gap.

## Successor corrections

- List failures previously escaped the frozen package catch. Native raw-UTF-16 error test now observes `Error: <message>` and exit 1.
- Self-update previously read the project's npm override. A native fixture with two real executable probes now proves global-only selection.
- Spawn failures used OS descriptions and termination used numeric signals. Native missing-executable and SIGTERM regressions now require Node text.
- Empty install/extension values follow frozen truthiness, including a later nonempty positional source. Native argument test covers all three cases.
- DefaultPackageCommandEffects now reads live stdout winsize for notes rather than always using 80. A 37-column stdout PTY with non-TTY stdin proves the actual host adapter. The safe winsize operation is exposed through `pi_tui::terminal::stdout_columns`; no dependency was added.
- Interactive project-trust used no startup UI and silently became untrusted. The process-terminal adapter now displays the existing startup selector. Real package-list and main-startup PTYs assert the saved Trusted decision; errors propagate through Result. [Main wiring](main.md).

## Proof

- Initial native RED: `/tmp/settings-models-package-red.log`; final execution GREEN: `/tmp/settings-models-package-merged-native.log` (33 tests), including the empty-argument regression.
- Existing parser/help/validation proof: `/tmp/settings-models-package-parser-green.log` (11 tests, including two frozen differentials).
- Width RED: `/tmp/settings-models-package-width-red.log`; trust PTY RED/GREEN: `/tmp/settings-models-trust-pty-{red,green}.log`.
- Existing stale lookup assertion now requires `Could not determine latest pi version: offline`; no assertion was loosened.
- Final checkpoint/revision ledger: [successor proof](../settings-models-successor-proof.md).

## Gaps and source quirks

Frozen `config` ignores non-trust arguments, including help/local tokens; this is preserved, not replaced with extra validation. V8 stack text is omitted under the existing approval. Adversarial/wrong-typed JSON, numeric extremes, unsupported OS/runtime faults and scheduling races follow AGENTS.md. There is no remaining loader, startup UI, sorted-provider-error or model-refresh seam in this module: the latter old-only update target was already removed before the successor audit.

## Re-pin 293fea626 — b90f0bee3

`execute_config_command` rejects non-terminal stdin or stdout before settings resolution. `main_process::terminal_required_config` exercises a real piped process, status 1, empty stdout and the frozen error. Real-terminal selection and existing trust-flag behavior remain unchanged.

Bug hunt 2026-11-30 (VERIFIED with the debug binary: 5 of 15 runs lost the write): `pi install`/`remove`/`update` queued the settings write on the detached drain worker, and the process could exit first, losing the package entry. Package commands now flush the settings queue before returning. Proof: `install_persists_the_package_before_exit`.

Bug-hunt fix (w46/w47): package progress, warnings, extension-update completion, and self-update notes/announcements write to their frozen streams before subsequent operations; colored progress retains the newline inside `chalk.dim`. Proof: `main_process::package_progress_precedes_the_package_manager_output` and existing self-update boundary tests.

Bug-hunt fix (w97, `0da55c1d3`): parsing retains the first extra argument, but validation reports it only when it is nonempty (TS :280–285, :606–611). Proof: `main_process::install_accepts_an_empty_trailing_argument` checks exit status, output and saved settings.
