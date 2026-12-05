# Process cwd and chdir

One shared native working-directory authority with Node-compatible error records. Node cwd-cache semantics are explicitly excluded by the [2026-10-23 user decision](../../AGENTS.md). [Reference source](../porting/node-process-cwd-source-lock.json) and [branches/consumer inventory](../porting/traceability/process-cwd.md).

## What it must do

### Native process state


### Consumers

- [x] Use the authority in path resolution, SDK/settings/startup, executable lookup, restart, architect, bwrap worker, catalog generator and native examples; no cwd fallback to `/` or `.`.

## How it works

- [Process cwd traceability](../porting/traceability/process-cwd.md)
- [Shared Node error metadata](node-libuv-errors.md)

## Implementation inventory

- `crates/pi-js-compat/src/process_cwd.rs` — direct native cwd/chdir entry points; no cache or synchronization layer.
- [Consumer inventory](../porting/traceability/process-cwd.md#workspace-consumer-inventory) — production and example paths.
- `crates/pi-coding-agent/examples/sdk/error.rs` — source retained through sample entrypoint formatting.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/support/runtime_restart.rs::relocation_repairs_deleted_physical_cwd_child`: runs the deleted working-directory recovery case in an isolated child process.

## Known gaps

- [ ] Read actual process cwd on every call; do not emulate Node's cached previous directory — no automated test since the TS oracle removal.
- [ ] A removed cwd produces the native Node ENOENT/uv_cwd name/message/code/errno/syscall fields, including after an earlier successful read — no automated test since the TS oracle removal.
- [ ] Successful chdir changes actual process state; failures preserve actual cwd and retain Node error fields — no automated test since the TS oracle removal.
- [ ] Decode OS paths through the shared Node byte decoder; retain the existing UTF-8 OS boundary for chdir — no automated test since the TS oracle removal.
- [ ] Preserve chdir name/message/code/errno/syscall/path/dest for existing old cwd, including missing/file/empty destinations — no automated test since the TS oracle removal.
- [ ] Carry errors through native wrappers to real output/catch boundaries rather than converting them to text early — no automated test since the TS oracle removal.
- [ ] Absolute Architect project paths do not read process cwd; relative paths do — no automated test since the TS oracle removal.
- [ ] Isolate process-cwd mutation tests in child processes; fixture changes use the shared authority — no automated test since the TS oracle removal.

- [x] **Approved 2026-10-23** ([project rule](../../AGENTS.md)): after removing a warmed directory, Node may return its cached previous path; native reads the OS and reports ENOENT. Native therefore does not retain that cached previous path for a recovery notice. Runtime recovery hooks are a separate slice, not accepted here.
- [x] **Approved 2026-10-23** ([project rule](../../AGENTS.md)): failed chdir with a deleted old cwd uses an empty old path instead of Node's unstable buffer. Its message uses that same empty path; other error fields remain asserted.

## Out of scope

New runtime-oddity emulation and [working-directory recovery hooks](agent-session-runtime.md). Invalid JavaScript runtime input types and Windows gaps follow [project rules](../../AGENTS.md). Raw fixture OS snapshots and Command cwd setup are not process.cwd calls. The six independent SDK baseline failures were assigned to226; their current checkpoint status belongs to the proof ledger, not the cwd contract.
