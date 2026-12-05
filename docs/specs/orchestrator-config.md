# Orchestrator config

Port of frozen `packages/orchestrator/src/config.ts`. Native boundary decisions and proof scope: [Q3 proof](../porting/orchestrator-proof.md).

## What it must do
- [x] getOrchestratorDir and the four path getters: default/empty/explicit precedence, relative dot-segment normalization and HOME-absent OS lookup.

- [x] isBunBinary and `VERSION=1.0.0`.

## How it works
- [Module traceability](../porting/traceability/orchestrator-config.md)

## Implementation inventory
- `crates/pi-orchestrator/src/config.rs`: native module.

## Tests asserting this spec
- `crates/pi-orchestrator/tests/foundation.rs`
- `crates/pi-orchestrator/tests/foundation.rs::native_config_reports_packaging_version`: native executable reports non-Bun packaging and version 1.0.0.

## Known gaps (current cycle)

No current-cycle gap remains for the tested behavior.

## Out of scope
Live services, user state and real Radius network calls; native packaging follows the approved library boundary.
