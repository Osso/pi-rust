# Defer automatic agent messages during a model-wide cooldown

Release: `57b57dc2bad0e002f9fe02ccb0d8a2548b0ecb8d`, 2026-12-03. [Previous release](b0a919857-deploy-proof.md) stopped retries inside one request; it did not stop subsequent idle mailbox wakes from making new requests against the same model.

| Check | Evidence |
|---|---|
| Direct agent mail | Before the fix, an initial failure and three agent messages caused four provider calls. After the fix there was one call, one error card and three pending rows. Selecting another model delivered the batch once. |
| Restored session | An isolated RPC worker reopened an assistant error with a future reset deadline. Two posts and two wake signals produced two further HTTP calls and two additional error cards with the previous installed binary. With the final installed agent-server binary: zero calls, one original error card, both posts pending, `get_state` responsive. This used loopback HTTP, not the real proxy. |
| Control and recovery | All 36 mailbox tests passed. New cases cover the same-model deadline expiring, an explicit user prompt during cooldown, a handled control envelope, and an unhandled control envelope. Three provider cases cover producing the reset string. [Spec](../specs/lossless-runtime-mailbox.md#automatic-idle-wake-during-anthropic-proxy-cooldown). |
| agent-server `osso` | Daemon PID `850610`, `NRestarts=0` at activation; installed SHA-256 `a08d71f6d9ca2890673d29bce34bc3a95f89f1e6af165a5843d30f957b6b6433`. All seven baseline sessions passed observer attach/get_state/detach with original UUID, cwd and transcript and new runtime IDs. The affected `wow-ui-sim` worker used the installed executable and retained `proxy/claude-opus-5-5`. |
| aso `osso` | Receipt confirms the exact release, daemon PID `2017943`, and host-specific binary SHA-256 `8b653a725d35e8047611009e3d82fb7762bb1814cd0a229af219537bc79d3e44`. All three baseline UUIDs passed observer attach/get_state/detach; attach by name also passed. Remote execution remained disabled. The host owner confirmed unchanged cwd and transcript paths, one writer per session, `NRestarts=0`, unchanged Desktop PID `1963455`, and no Allison changes. Rollback: `b0a919857`. |

Evidence: `/var/tmp/osso/pi-server-bughunt-cutover/activate-57b57dc2b.log`, `target/wake-mailbox-final.log`, and `/var/tmp/osso/pi-server-bughunt-cutover/aso-rust-57b57dc2b-receipt.json` (receipt SHA-256 `8456c240c5ad6d75f8cee9059cb55131fb0ea2d8dcb2fdaa8aec3485215ab9cc`). This release does not remove existing transcript entries or switch models automatically.
