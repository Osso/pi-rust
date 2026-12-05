# Secret prompts

The tool prompts for secrets without exposing secret values to the model.

## What it must do



## How it works

- [Module trace](../porting/traceability/ask-secret.md).

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/ask_secret.rs`: request validation, prompt, provision and file persistence.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/rpc_mode_wire_a.rs::rpc_ask_secret_masked_request_and_transcript`: RPC masked file prompt, exact trailing newline, successful save, and no secret value in the transcript.

## Known gaps (current cycle)

- [ ] Accept exactly one of path/label or record/fields; validate strings and browser field types with the specified messages — no automated test since the TS oracle removal.
- [ ] Require an interactive TUI or RPC session with a UI; mask file secrets and password fields, preserve field order, and return no secret values. RPC clients receive `secret: true` for masked input — the RPC file prompt and secret-free transcript are tested; UI availability, browser fields and field order are untested.
- [ ] Provision browser credentials with `--fields-json` and a JSON values array on stdin — no automated test since the TS oracle removal.
- [ ] When `authsudo` is missing, return `Secrets Broker provisioning failed` without a process crash or an `authsudo` child start — no automated test since the TS oracle removal.
- [ ] Save file secrets with a trailing newline, owner-only directories/files, sync-before-rename and temporary-file cleanup. Reject symlink/non-regular destinations — the trailing newline and successful file save are tested; permissions, sync, cleanup and rejection are untested.
- [ ] Preserve cancellation, unavailable results and errors; keep existing destination contents when persistence fails before rename — no automated test since the TS oracle removal.

## Out of scope

Wrong-typed/exotic JSON and OS-fault shapes follow the project parity exclusions; no live Secrets Broker test is permitted.
