# Common-pin re-pin: `59bd7eefb` → `440651182`

VERIFIED (2026-12-02, Git): the prepared source is clean at `440651182bd501c0b86e0a6df1d53e871bc4722b`, tree `6f2407409196b74ff37feeb54d4b6b8da07b544c`. Modes match all 2,366 tracked entries. Bytes match 2,364 blobs directly; `pi-test.bat` and `pi-test.ps1` match after their declared CRLF conversion. No manifest, dependency lock or model catalog changed. The retired provider patch still fails `git apply --check` for both files; no patch was applied.

## Dependency verification

VERIFIED (resolved paths and manifests): the root and `packages/{agent-core,ai,coding-agent}/node_modules` directories belong to this checkout. All 24 locked links resolve to their declared local targets. All 400 installed non-link versions match the lock; all 78 absent entries are optional. `tsx`, `tsgo` and `vitest` resolve to executables inside the checkout.

## Classification

VERIFIED (complete Git diff under `packages/orchestrator/`): one file was added and six changed. These are source observations, not Rust parity claims.

| Path | Matrix status | Change |
|---|---|---|
| `src/rpc-lines.ts` | Added, `todo` | Decodes UTF-8, joins chunk fragments, and emits trimmed nonempty records at LF and clean EOF. |
| `src/cli.ts` | Reopened, `todo` | Reads RPC stream stdin with the shared reader, including an unterminated final command. |
| `src/rpc-process.ts` | Reopened, `todo` | Drains child stdout through the reader. Marks the process exited at `exit`, but rejects outstanding requests and notifies listeners at `close`, after stdio drains. A process error finishes immediately and removes the close handler. |
| `test/rpc-process.test.ts`, `test/rpc-stream-cli.test.ts` | Excluded: tests | Upstream regression coverage for child stdout and CLI stdin. |
| `CHANGELOG.md`, `README.md` | Excluded: documentation | Describe the RPC stream change. |

VERIFIED (`scripts/source-inventory.py`): 905 rows, 210,648 lines; 873 done, 29 gap, 0 partial, 3 todo. The base matrix is `eba4c1c1a`; its [closed TUI rows](repin-59bd7eefb-proof.md#implementation-closure) and removed-row appendix carry forward.

## Infrastructure preflight

VERIFIED (protected `typecheck-reference.mjs check` and `session-name-reference.mjs`): both selected `/home/osso/.worktrees/pi-rust-source-440651182`. All 45 infrastructure tests passed: 26 Node oracle tests, 3 Python inventory tests and 16 Python sandbox tests. This verifies the re-pin infrastructure, not Rust RPC behavior or the workspace gate.

## Implementation closure

VERIFIED (canonical Git ancestry and source diff): `962f33142` is integrated and its orchestrator source and tests remain unchanged at `97c2c683e`. The implementation handoff reports 43 passing focused tests, including mixed TypeScript/Rust wire comparisons. The closure uses that existing test evidence; the tests were not rerun for this documentation checkpoint.

| Source | Status | Proof scope |
|---|---|---|
| `src/rpc-lines.ts` | done | [Line-reader trace](traceability/orchestrator-rpc-lines.md): split UTF-8, LF-only framing, ECMAScript whitespace, clean EOF and malformed final records. |
| `src/cli.ts` | done | [CLI trace](traceability/orchestrator-cli.md): actual pinned CLI/native stream peers in both directions; exact command bytes, one final LF, late replies after stdin EOF and process output. |
| `src/rpc-process.ts` | done | [Process trace](traceability/orchestrator-rpc-process.md): inherited pipes, final reply before close, pending rejection and final stderr at close, and disposal before pipe EOF. |

The existing OS pipe-fault and scheduling gaps remain. No workspace-wide test or parity claim follows from these three rows.

Post-closure matrix: 905 rows, 210,648 lines; 876 done, 29 gap, 0 partial, 0 todo.
