# Secret prompts

Match frozen `coding-agent/extensions/ask-secret/src/index.ts` at the [common pin](../porting/source-lock.json).

## What it must do

- [x] Accept exactly one of path/label or record/fields; validate strings and browser field types with frozen messages.
- [x] Require an interactive TUI or RPC session with a UI; mask file secrets and password fields, preserve field order, and return no secret values. RPC clients receive `secret: true` for masked input.
- [x] Provision browser credentials with `--fields-json` and a JSON values array on stdin.
- [x] When `authsudo` is missing, return `Secrets Broker provisioning failed` without a process crash or an `authsudo` child start.
- [x] Save file secrets with a trailing newline, owner-only directories/files, sync-before-rename and temporary-file cleanup. Reject symlink/non-regular destinations.
- [x] Match cancellation, unavailable results and errors; keep existing destination contents when persistence fails before rename.

## How it works

- [Module trace](../porting/traceability/ask-secret.md).

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/ask_secret.rs`: request validation, prompt, provision and file persistence.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/bundled_extensions_tools.rs`: current-pin tool/UI differential and actual file byte/permission differential.
- `crates/pi-coding-agent/tests/ask_secret_process.rs`: default-process protocol, cancellation, and missing-executable behavior.

## Known gaps (current cycle)

None. The current frozen-source and native missing-executable test passes.

## Out of scope

Wrong-typed/exotic JSON and OS-fault shapes follow the project parity exclusions; no live Secrets Broker test is permitted.
