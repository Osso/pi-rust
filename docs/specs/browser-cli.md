# Browser CLI batch tool

The bundled tool executes a batch of browser-cli commands. See [traceability](../porting/traceability/browser-cli.md).

## What it must do

- [x] Register only when browser-cli is executable; preserve tool metadata/schema and sequential execution mode.
- [x] Optional `host` routes the batch through the Pi server hub. The remote worker starts in the target's home directory; repeated calls from the same agent use the same tab key. An omitted or local host uses the ordinary local path.
- [x] Select the dedicated session/agent tab, pass it to the command runner and child environment, and remove inherited BROWSER_CLI_TAB.
- [x] Run batches in order, preserve argv and exact UTF-16 output, and stop before later commands on failure.
- [x] On failure, place failed stderr before the final exit-code line.
- [x] Reject aborted commands with the specified abort error text while allowing the runner to send SIGTERM and reap the real child.
- [x] On failure, retain output from completed commands and the failed command.

## How it works

- [Module traceability](../porting/traceability/browser-cli.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/browser_cli.rs` — factory, native runner, batching and formatting.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/bundled_extensions_tools.rs` — pre-aborted invocation.
- `crates/pi-coding-agent/tests/browser_cli_availability.rs` — executable availability.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/browser_cli.rs` — process, exit error and UTF-16 unit tests.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/browser_cli.rs::lossless_tests::batch_failure_retains_prior_output_and_stops_later_commands`: literal output from the successful and failed commands, with no execution after failure.

## Out of scope

No live browser automation is used. Pathological runtime/OS-fault shapes follow the shared parity bar.
