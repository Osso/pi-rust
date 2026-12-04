# `.pi/extensions/tps.ts` → native TPS

Local source: `/syncthing/Sync/Projects/archive/pi/.pi/extensions/tps.ts`, Git blob `f19044b46473543394cd306f06d6cbd82dc67f8f`. This user extension is outside the locked `packages/` inventory. [Behavior contract](../../specs/local-tps.md).

| TypeScript behavior | Native replay evidence |
|---|---|
| Factory and `agent_start` | End before start, reset with active request and tool, shutdown and fresh instance |
| Request boundaries, `message_update`, `message_end` | Filter non-content events; first text/thinking/tool-call delta; ignore user messages, incomplete requests and unmatched ends; replace pending request on new start |
| `unionMs`, `formatStats` | Overlapping tools and requests; positive and zero-length requests; no content delta; even and odd TTFT; overhead below and at 500 ms |
| `agent_end` | Different request and end-message totals; en-US grouping; exact info level and time; zero elapsed, zero output, repeat end and headless end followed by UI end |

`sequence.json` contains native-deserializable event payloads and clock ticks. `oracle/local-tps.mjs` delivers them to the actual TypeScript listeners. The Rust test delivers the same events through `ExtensionRunner` and compares the complete ordered `(time, level, text)` notification list against `notices.json`.

From the repository root:

```text
LC_ALL=en_US.UTF-8 node oracle/local-tps.mjs /syncthing/Sync/Projects/archive/pi/.pi/extensions/tps.ts
cargo test -p pi-coding-agent-extensions --lib tps::tests::runner_replays_local_ts_sequence
```
