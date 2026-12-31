# Secret prompts

The tool prompts for secrets without exposing secret values to the model.

## What it must do

- [x] Accept exactly one of path/label or record/fields; validate strings and browser field types with the specified messages.
- [x] Require an interactive TUI or RPC session with a UI; mask file secrets and password fields, preserve field order, and return no secret values. RPC clients receive `secret: true` for masked input.
- [x] Provision browser credentials with `--fields-json` and a JSON values array on stdin.
- [x] When `authsudo` is missing, return `Secrets Broker provisioning failed` without a process crash or an `authsudo` child start.
- [x] Save file secrets with a trailing newline, owner-only directories/files and temporary-file cleanup. Reject symlink/non-regular destinations.
- [x] Preserve cancellation, unavailable results and errors; keep existing destination contents when persistence fails before rename.
- [x] Sync the secret temporary file before rename.
- [x] A closed prompt tells the agent if it was cancelled (Cancel or Esc) or if the turn was interrupted, and that nothing was saved.
- [x] A message that arrives while a prompt is open does not close it.
- [x] A session that stops while a prompt is open asks again with a new dialog after it reopens. The calls behind the prompt run after the new answer.

## How it works

- [Module trace](../porting/traceability/ask-secret.md).

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/ask_secret.rs`: request validation, prompt, provision and file persistence.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/rpc_mode_wire_a.rs::rpc_ask_secret_masked_request_and_transcript`: RPC masked file prompt, exact trailing newline, successful save, and no secret value in the transcript.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/ask_secret.rs::gap_ask_secret_tests::gap_ask_secret_request_validation`: request combinations and validation messages.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/ask_secret.rs::gap_ask_secret_tests::gap_ask_secret_file_permissions_cleanup_and_failed_rename`: concrete mode bits, bytes, symlink/directory rejection and cleanup after rename failure.
- `crates/pi-coding-agent/tests/main_process/restart_batches.rs::rpc_reopen_asks_for_a_pending_secret_again`: SIGTERM during an open prompt, new dialog after reopening, saved value and the following call's result.
- `crates/pi-coding-agent/tests/main_process/restart_batches.rs::rpc_steering_leaves_an_open_secret_dialog_answerable`: steering during an open prompt, then a saved answer.
- `crates/pi-coding-agent/tests/ask_secret_process.rs::gap_ask_secret_default_process_protocol_and_masking`: private fake provisioner, literal argument/stdin bytes, field order and masking, missing executable, process cancellation and failure.
- `crates/pi-coding-agent/tests/ask_secret_process.rs::gap_ask_secret_unavailable_and_prompt_cancellation`: unavailable modes, browser/file prompt cancellation without persistence, and the texts of a cancelled and an interrupted prompt.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/ask_secret.rs::gap_ask_secret_tests::secret_fsync_failure_prevents_rename_and_preserves_existing_file`: injected temporary-file fsync error prevents rename, preserves original bytes, and removes the temporary file.

## Out of scope

Wrong-typed/exotic JSON and OS-fault shapes follow the project parity exclusions; no live Secrets Broker test is permitted.
