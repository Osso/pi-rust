# server-command.ts

Source: `packages/coding-agent/src/cli/server-command.ts` at pin `4d836f6c5`.

## Partial port — worker and client state only

| Frozen type | Rust mapping | Proof / remaining work |
| --- | --- | --- |
| `Worker` | `cli::server_command::{Worker, WorkerProcess, SharedWorker}` | Maps session/runtime identity, a termination handle for the supervised child, piped stdin, RPC request state, client references, direct and answered question maps, and stderr. The question utility projection consumes its question maps through `WorkerQuestionView`. Command dispatch and protocol behavior remain unported; worker process behavior is proved in [server-worker](server-worker.md). |
| `Client`, `Attachment`, `Subscription` | `cli::server_command::{Client, Attachment, Subscription}` | Maps the send callback, attachment buffer, subscription set, and optional hub client. No command/transport behavior is wired yet. |
| `DirectQuestion`, answered direct question record | `cli::server_command::{DirectQuestion, AnsweredDirectQuestion}` | Their values are compared with the frozen question-update path in `server-question-utils.md`; worker-process ingress and answer delivery remain open. |

This row remains partial. No command handler behavior is claimed by this type mapping.
