# Orchestrator radius

Port of frozen `packages/orchestrator/src/radius.ts`. Native boundary decisions and proof scope: [Q3 proof](../porting/orchestrator-proof.md).

## What it must do
- [x] Successful heartbeat/disconnect (maybePost) validates status without consuming the response body; errors still read text and registrations still read JSON.
- [x] getRadiusUrl/getRadiusOrchestratorBaseUrl/getRadiusAccessToken/isRadiusEnabled: URL/credential precedence native tests; actual fake-fetch frozen registration differential; coding-agent AuthStorage reused.
- [x] RadiusPresence start/stop/registerPi/disconnectPi; registerMachine: frozen HTTP path/body and machine persistence; cached machine short-circuit; timers canceled on stop/disconnect.
- [x] machine/Pi heartbeats; backoff; reRegisterMachineAndPis/reRegisterPi: frozen fake-fetch and paused-time matrices: transient 500 backoff/reset, third 404 recovery, live-Pi coordinator update; no request before exact deadline.
- [x] Re-registration failure, coordinator disappearance and ignored disconnect 404: `radius_failure_process::frozen_radius_failure_matrix`, an owned-process five-case frozen matrix with exact console bytes, requests, deadlines and jitter consumption.

## How it works
- [Module traceability](../porting/traceability/orchestrator-radius.md)

## Implementation inventory
- `crates/pi-orchestrator/src/radius.rs`: native module.

## Tests asserting this spec
- `crates/pi-orchestrator/tests/radius.rs`
- `crates/pi-orchestrator/tests/radius_failure_process.rs`

## Known gaps (current cycle)
None.

## Out of scope
Live services, user state and real Radius network calls; native packaging follows the approved library boundary.

Machine and Pi registration request JSON retains frozen field insertion order, including optional machineId/label/sessionId positions, not only equal parsed values.

Retry and nested Pi re-registration diagnostics preserve HTTP status classification and the frozen HTTP-prefix text. Missing coordinator instances cancel their Pi heartbeat state; disconnect404 is ignored.
