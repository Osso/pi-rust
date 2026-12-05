# Orchestrator radius

Port of frozen `packages/orchestrator/src/radius.ts`. Native boundary decisions and proof scope: [Q3 proof](../porting/orchestrator-proof.md).

## What it must do
- [x] Successful heartbeat/disconnect (maybePost) validates status without consuming the response body; errors still read text and registrations still read JSON.
- [x] getRadiusUrl/getRadiusOrchestratorBaseUrl/getRadiusAccessToken/isRadiusEnabled: URL and credential precedence; use coding-agent AuthStorage.
- [x] RadiusPresence start/stop/registerPi/disconnectPi; registerMachine: frozen HTTP path/body and machine persistence; cached machine short-circuit; timers canceled on stop/disconnect.
- [x] machine/Pi heartbeats; backoff; reRegisterMachineAndPis/reRegisterPi: frozen fake-fetch and paused-time matrices: transient 500 backoff/reset, third 404 recovery, live-Pi coordinator update; no request before exact deadline.

## How it works
- [Module traceability](../porting/traceability/orchestrator-radius.md)

## Implementation inventory
- `crates/pi-orchestrator/src/radius.rs`: native module.

## Tests asserting this spec
- `crates/pi-orchestrator/tests/radius.rs`

## Known gaps (current cycle)

- [ ] Handle re-registration failure, coordinator disappearance and ignored disconnect 404, with the expected requests, deadlines and jitter — no automated test since the TS oracle removal.


## Out of scope
Live services, user state and real Radius network calls; native packaging follows the approved library boundary.

Machine and Pi registration request JSON retains frozen field insertion order, including optional machineId/label/sessionId positions, not only equal parsed values.

Retry and nested Pi re-registration diagnostics preserve HTTP status classification and the frozen HTTP-prefix text. Missing coordinator instances cancel their Pi heartbeat state; disconnect404 is ignored.
