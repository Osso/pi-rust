# Commands extension example

Opt-in Rust-native commands extension example. Native extension
embedding is approved; no automatic loading or default product behavior changes.

## What it must do

- [x] Register only `/commands`, with exact description and ordered source-prefix completions; no matches returns null.
- [x] Query commands at invocation time, JS-trim arbitrary source filters, and emit the exact empty-list information message.
- [x] Group extensions, prompts, skills in that order, retaining order within each group; format truthy descriptions and select under `Available Commands`.
- [x] Ignore cancellation, empty selection, and headers; split selected names at ` - `, remove one UTF-16 code unit, and find the first original command, even outside the filter.
- [x] Confirm truthy source paths with the exact prompt; notify the path only on acceptance.
- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## How it works

- [Embedding guide](../../crates/pi-coding-agent/examples/extensions/README.md)
- [Module proof and branch map](../porting/traceability/example-commands.md)

## Implementation inventory

- `crates/pi-coding-agent/examples/extensions/commands.rs`: explicitly embedded registration function and native handler.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/example_commands.rs::commands_registration_and_selection_transcript`: literal metadata/completions, grouped command lists, filter trimming, selection/cancellation, source path confirmation, and live list replacement.

## Out of scope

- Dynamic TypeScript loading, standalone executable, autoloading, default registry changes, live sessions/config/DB, provider/network calls.
- Invalid JavaScript runtime types and unpaired-surrogate strings cannot inhabit native typed inputs; valid scalar strings remain exact.
