# Orchestrator config

Source: `packages/orchestrator/src/config.ts` at the [common pin](../source-lock.json). Rust: `crates/pi-orchestrator/src/config.rs`.
Status: **done**. [Q3 proof and native approvals](../orchestrator-proof.md).

| Export/branch | Behavioral proof |
| --- | --- |
| isBunBinary, VERSION | native flag and exact `1.0.0` pinned package version in the differential config matrix |
| getOrchestratorDir; getAuthPath/getMachinePath/getInstancesPath/getSocketPath | default/empty/explicit precedence, relative dot-segment normalization and HOME-absent OS lookup: foundation + differential |

`VERSION` matches `packages/orchestrator/package.json`; Cargo's `0.0.0` crate version is an internal placeholder, not the source package version. Proof is bounded to the listed representable runtime/serialization cases; no exhaustive platform or mutation-coverage percentage is claimed.

Native UTF-16 integration: [lossless orchestrator proof](lossless-orchestrator.md).
