# Coding-agent config-value references

Config values parse literals, environment templates, and shell commands, then resolve API keys and request headers for the coding-agent runtime. Frozen source: `packages/coding-agent/src/core/resolve-config-value.ts`. See the [config-value traceability](../porting/traceability/config-value-references.md) and [model-registry traceability](../porting/traceability/model-registry.md).

## What it must do

### Environment references

- [x] Recognize case-sensitive ASCII names beginning with a letter or underscore and continuing with letters, digits, or underscores.
- [x] Let unbraced references consume the longest valid prefix while requiring a complete valid name inside braces.
- [x] Return unique names in first-seen order across adjacent, repeated, bare, and braced references.

### Literal and malformed syntax

- [x] Interpret `$$` as literal `$` and `$!` as literal `!`.
- [x] Preserve unrecognized and lone dollars as literal text.
- [x] Preserve invalid braced segments through the first closing brace as literal text.
- [x] Rescan after an unterminated `${`, allowing later valid dollar references to be discovered.
- [x] Treat Unicode, supplementary scalars, NUL, and all non-name characters as literal data.

### Commands

- [x] Classify every value beginning with exact `!` as a command, including `!` alone.
- [x] Give command classification precedence over environment-reference parsing.
- [x] Keep escaped or non-leading exclamation marks as template literals.

### Resolved values and commands

- [x] Start `/bin/sh` on POSIX even when the scoped `PATH` does not contain `sh`.
- [x] Pass scoped environment values to command children, with scoped keys overriding inherited process values.
- [x] Read stdout while the command runs and discard stderr. Keep the 10-second timeout and reject stdout over 1 MiB before trimming. Return a value only when the command succeeds and the trimmed stdout is not empty.
- [x] Key command-cache entries by the command and explicit environment; cache success and failure until the cache is cleared.
- [x] Let uncached command resolution bypass the cache while still receiving the scoped environment.
- [x] Keep throwing resolution uncached and preserve source-specific command/environment errors.

### Environment status

- [x] Prefer nonempty explicit string-map values over the process environment.
- [x] Let empty explicit values fall through to process-environment lookup.
- [x] Treat empty or absent process values as missing and every nonempty process value as configured.
- [x] Preserve unique missing-name order inherited from reference parsing.
- [x] Treat literals and commands as configured because they require no environment names; do not execute commands.
- [x] Handle Unicode and non-Unicode process values through deterministic child-process proof without mutating global test environment state.

### Header resolution

- [x] Resolve headers through the throwing helper. Skip override-map keys by case-insensitive header name before resolving their values, name unresolved headers in errors, and return no map when no headers remain.

## How it works

- [Config-value reference traceability](../porting/traceability/config-value-references.md)
- [Model-registry consumer behavior](../porting/traceability/model-registry.md)

## Implementation inventory

- `crates/pi-coding-agent-models/src/core/config_value.rs` — private reference parser, environment resolution, command execution/cache, and throwing header helper.
- `crates/pi-coding-agent-models/src/core/mod.rs` — public core exports.
- `crates/pi-coding-agent/tests/config_value_references.rs` — focused parser/classification behavior.
- `crates/pi-coding-agent/tests/config_value_status.rs` — focused explicit-map and deterministic process-environment behavior.
- `crates/pi-coding-agent/tests/support/config_value_status_probe.rs` — shared self-spawned child-process probe.
- `oracle/config-value-reference-oracle.ts` — persistent adapter invoking the real pinned helpers.
- `crates/pi-coding-agent/tests/differential_config_value_references.rs` — direct comparison entry point.
- `crates/pi-coding-agent/tests/differential_config_value_references/fixtures.rs` — exact reference parser/classification fixtures.
- `crates/pi-coding-agent/tests/differential_config_value_references/status.rs` — explicit/process environment status fixtures, including Unix non-Unicode bytes.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/config_value_references.rs`
- `crates/pi-coding-agent/tests/resolve_config_value.rs`
- `crates/pi-coding-agent-models/src/core/auth_storage.rs::command_key_tests` — loads a stored key command that works with a scoped `PATH` containing no `sh`.
- `crates/pi-coding-agent-models/src/core/model_registry.rs::command_auth_tests` — resolves a complete 64 KiB `models.json` API key at request time.
- `crates/pi-coding-agent-models/src/core/config_value.rs::default_shell_status_tests` — checks exit status, trimming, and the `execSync` buffer boundary.
- `crates/pi-coding-agent/tests/model_registry_lossless_config.rs`
- `crates/pi-coding-agent/tests/config_value_status.rs`
- `crates/pi-coding-agent/tests/differential_config_value_references.rs`
- `crates/pi-coding-agent/tests/differential_config_value_references/fixtures.rs`
- `crates/pi-coding-agent/tests/differential_config_value_references/status.rs`

## Known gaps (current cycle)

None for the Unix-supported command path. Windows configured-shell execution remains the approved platform gap below.

## Out of scope

- Windows configured-shell execution remains the existing approved platform gap; this slice runs on Unix.
- JavaScript lone-surrogate strings and invalid runtime input types.
