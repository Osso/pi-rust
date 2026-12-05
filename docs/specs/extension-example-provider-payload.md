# Provider payload extension example

Opt-in native counterpart of pinned `coding-agent/examples/extensions/provider-payload.ts`.

## What it must do

See Known gaps for the requirements that no longer have automated tests.

## How it works

- [Native embedding](../../crates/pi-coding-agent/examples/extensions/README.md)
- [Traceability](../porting/traceability/extension-example-provider-payload.md)

## Implementation inventory

- `crates/pi-coding-agent/examples/extensions/provider_payload.rs`: explicit registration and synchronous append handlers.

## Tests asserting this spec

None remain for this example.

## Known gaps (current cycle)

- [ ] Append pretty JSON request payloads and two newlines to `cwd/CONFIG_DIR_NAME/provider-payload.log`, without changing the payload: no automated test since the TS oracle removal.
- [ ] Append `[status] `, compact JSON response headers in observable record order, and two newlines to the same file: no automated test since the TS oracle removal.
- [ ] Preserve existing content; create the file but not its parent directory. Surface append errors through extension runtime error reporting: no automated test since the TS oracle removal.

## Out of scope

- Autoloading, live configuration or logs, dynamic TypeScript loading, network calls, invalid untyped inputs. Native opt-in embedding is the approved extension-loading deviation.
