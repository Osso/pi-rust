# server-command.ts

Source: `packages/coding-agent/src/cli/server-command.ts` at pin `4d836f6c5`.

## Partial port — worker and client state only

| Frozen type | Rust mapping | Proof / remaining work |
| --- | --- | --- |
| `Worker` | `cli::server_command::Worker` | Maps session/runtime identity, child process handle, RPC request state, client references, direct and answered question maps, and stderr. The question utility projection consumes its question maps through `WorkerQuestionView`. Command dispatch, worker lifecycle, and protocol behavior remain unported. |
| `Client`, `Attachment`, `Subscription` | `cli::server_command::{Client, Attachment, Subscription}` | Maps the send callback, attachment buffer, subscription set, and optional hub client. No command/transport behavior is wired yet. |
| `DirectQuestion`, answered direct question record | `cli::server_command::{DirectQuestion, AnsweredDirectQuestion}` | Their values are compared with the frozen question-update path in `server-question-utils.md`; worker-process ingress and answer delivery remain open. |

This row is partial. No command handler behavior is claimed by this type mapping.
