# Provider attribution headers

The coding agent merges provider attribution and OpenCode session headers into model requests. Frozen source: `packages/coding-agent/src/core/provider-attribution.ts`. See the [traceability record](../porting/traceability/telemetry-provider-attribution.md).

## What it must do

- [x] Merge attribution/session defaults before provider and request headers. Compare header names case-insensitively; a later source replaces the prior value and spelling, and the result contains one name per case-insensitive header.

## How it works

- [Traceability and behavior matrix](../porting/traceability/telemetry-provider-attribution.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/provider_attribution.rs` — builds default attribution/session headers and merges later provider/request headers.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/telemetry_provider_attribution.rs`

## Known gaps (current cycle)

- The SDK-level capture path is not ported here; this spec covers the pure header merge.

## Out of scope

- Live provider requests and SDK session-stream capture.
- [x] Requests to the provider `proxy` carry the name of Pi, `User-Agent: pi/<version> (<platform>; rust; <arch>)`, instead of the name of the SDK. This does not depend on the telemetry setting. A configured or request `User-Agent` replaces it. User decision 2027-01-01: “Repair it, all projects may use Vercel (Recommended)”, described to him as “Pi's own client name”. Test: `telemetry_provider_attribution::the_host_proxy_gets_the_name_of_pi_also_without_telemetry`.
