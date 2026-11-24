# Disable broadcast native extension

The user decided on 2026-10-26 to remove the native `disable-broadcast` extension and the `broadcast` tool. The extension must not be registered or loaded. This is a deliberate removal, not parity with the former extension.

**VERIFIED:** Pinned source commit `f0e146cf8` also removes `broadcastToSessions` and its result type. The Rust port must not retain a storage-only broadcast API when the pinned source has no equivalent. Keep generic mailbox persistence, direct messaging, and `channel_post`.

Historical implementation and proof are recorded in [traceability](../porting/traceability/native-disable-broadcast.md) and the [former broadcast tool trace](../porting/traceability/broadcast.md).
