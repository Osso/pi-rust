# SDK examples

SDK demonstrations illustrate native SDK use. [Traceability](../porting/traceability/sdk-examples.md) separates program observer seams from actual SDK state proofs.

## What it must do

- [x] SDK13 replacement does not generate duplicate queue updates or stale output.

## How it works

- [Source mappings and proof](../porting/traceability/sdk-examples.md).

## Implementation inventory

- `crates/pi-coding-agent/examples/sdk/`: opt-in native programs.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/example_sdk_session_runtime.rs`: queue subscription replacement without duplicate or stale output.

## Known gaps (current cycle)

- [ ] SDK03 replaces the prompt, clears append files, then appends instructions in a second session. Preserve the date/cwd suffix, prompt/output order and disposal — no automated test since the TS oracle removal.
- [ ] SDK09 creates four sessions: default storage/registry, custom storage, shared ephemeral key override and a built-in-only registry sharing default storage. Preserve all labels and disposal order without persisting the override — no automated test since the TS oracle removal.
- [ ] SDK12 uses custom auth storage but an in-memory registry that ignores models.json, explicit Sonnet/off settings and read/bash tools — no automated test since the TS oracle removal.
- [ ] Console output matches Node formatting, including string arrays and diagnostic objects; JSON formatting is not a substitute. On a color-capable stdout, SDK02/04/13 color inspected values like Node — no automated test since the TS oracle removal.
- [ ] SDK13 queue-output callback failures report on stderr with the session-listener prefix and Error name/message, then continue. No deferred post-transition rejection; V8 stack text is omitted under the approved gap — no automated test since the TS oracle removal.
- [ ] SDK13 teardown does not call abort before disposal — no automated test since the TS oracle removal.

- [x] Final lane acceptance closes on the current workspace clippy, source inventory and full-suite evidence; inherited historical gaps stay recorded in the [traceability](../porting/traceability/sdk-examples.md).

## Out of scope

Live provider requests and remote SSH hosts are excluded from verification.
