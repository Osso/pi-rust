# ACP agents

A sub-agent type can run in an external program through the Agent Client Protocol (ACP), for example
Google Antigravity (`agy acp`). The program runs its own agent loop with its own model, tools and login.
It is not a model provider: Pi never sends its own model requests to it and never reads its credentials.

## Configuration

An agent profile with an `acp` key starts that program, given as a list of program and arguments:

```json
{"agents": {"agy": {"acp": ["/home/user/.local/bin/agy", "acp"]}}}
```

Without the key nothing changes. `spawn_agent` with that `agentType` selects the program. The `foreman`
type cannot have the key, because a foreman needs messages after its first task.

## Behavior

- The program starts in the child's `cwd`, in its own process group, with a new ACP session.
- It gets one task: the spawn prompt. The context is always fresh, also when `inherit` is requested.
- Text and tool calls go to the child's transcript. A tool call is named by its ACP kind (`read`, `edit`,
  `execute`), with the title and input as arguments. The text after the last tool call is the report.
- `steer_agent` and `send_agent_message` to a running ACP agent fail with an explanation.
- `close_agent` sends `session/cancel`, waits at most 5 seconds, then kills the process group. The
  process also stops when the turn ends.

## Permissions

- Each `session/request_permission` asks the user with `Allow once`, `Allow for this pi session` and
  `Deny`, whatever the approval preset is. Pi selects only the program's one-time options, never an
  "always" option, so the program stores no lasting permission.
- (2026-12-29) `Allow for this pi session` allows every later request of the same program command in this
  Pi session without a dialog, also from other agents. It is kept in memory only: a Pi restart or another
  session asks again. The dialog states what it covers.
- (2026-12-29) The dialog shows a file change as path, old text and new text, then the other inputs.
- Without a user interface, or when the dialog is dismissed, the answer is a denial.
- The program itself decides which calls need a permission.
- Pi's sandbox does not contain the program. A session with a sandbox profile other than `full-access`,
  or with disabled network, cannot start an ACP agent.

## Failures

These fail the child with the exact cause: the program cannot start, no session within 60 seconds, a
missing login (the user logs in on that host), an exit before the end of the turn (with the end of
stderr), 30 minutes without a message, a stop reason other than `end_turn`, and (2026-12-29) a turn that ends
without text after its last tool call. (2026-12-29) Text that arrived before a failure stays in the transcript.

An ACP agent does not continue after a Pi restart, and `attach_session_agent` refuses the type.
