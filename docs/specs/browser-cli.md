# Browser CLI batch tool

The bundled tool follows the [common source pin](../porting/source-lock.json); see [traceability](../porting/traceability/browser-cli.md).

## What it must do

- [x] Register only when browser-cli is executable; preserve frozen metadata/schema and sequential execution mode.
- [x] Optional `host` routes the batch through the Pi server hub. The remote worker starts in the target's home directory; repeated calls from the same agent use the same tab key. An omitted or local host uses the ordinary local path.
- [x] Select the dedicated session/agent tab, pass it to the command runner and child environment, and remove inherited BROWSER_CLI_TAB.
- [x] Run batches in order, preserve argv and exact UTF-16 output, and stop before later commands on failure.
- [x] On failure, retain output from completed commands and the failed command; place failed stderr before the final exit-code line.
- [x] Reject aborted commands with the frozen text while allowing the runner to send SIGTERM and reap the real child.

## How it works

- [Module traceability](../porting/traceability/browser-cli.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/browser_cli.rs` — factory, native runner, batching and formatting.

## Tests asserting this spec

`crates/pi-coding-agent/tests/{bundled_extensions_tools,browser_cli_availability}.rs` and the browser module's process/UTF-16 unit tests. `browser_cli_matches_typescript` also checks preserved earlier output and the failed command's final exit-code line.

## Known gaps (current cycle)

None. The current-pin batch-failure source/native test passes.

## Out of scope

No live browser automation is used. Pathological runtime/OS-fault shapes follow the shared parity bar.
