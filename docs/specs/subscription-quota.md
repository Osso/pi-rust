# Subscription quota tool

The bundled `subscription-quota` extension registers the read-only `subscription_quota` tool: how much of each Claude and Codex subscription login is used (user decision 2026-12-22).

## What it must do

- [x] Return one row per login: `provider`, `name`, `priority`, `success`, `failed`, `state`, and either `quota` or `quota_error`. `plan` is the account type exactly as the provider sends it (for example `claude_max`, `claude_team`); it is absent when unknown. `quota` has `weekly` and `five_hour`; each is null or `{used_percent, resets_at}`. `resets_at` is an ISO time for Claude, Unix seconds for Codex, or null.
- [x] Accept an optional `provider`, `claude` or `codex`; reject any other value.
- [x] Work the same for host sessions, managed projects and sessions on a linked host. The session needs no network access and no key. Without a pi server or a hub, fail with a clear error.
- [x] Copy only the fields above. Any other field of the CLI is dropped, so a key cannot reach a session.
- [x] Return the rows that were read when some logins fail. When the CLI gives no list, fail; its error text goes only to the hub's pi server log.
- [x] Stop the CLI after 60 s and fail.
- [x] Answer a user client, such as Pi Desktop, on a hub connection, without `hostId` or with the hub's own. A linked server does not forward the command for a client.
- [x] Need no approval. A network-disabled session does not get the tool.

Login names contain account email addresses.

## How it works

The tool sends the `subscription_quota` worker request to its pi server, which sends `list_subscription_quotas` to the hub. The hub runs `~/.cargo/bin/cliproxy --json quota [--provider X]` with only `HOME` set. The CLI owns the provider queries, the retries and the management key. It exits with 1 both for a partial list and for a failure; a list on stdout tells them apart.

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/subscription_quota.rs` — tool definition.
- `crates/pi-coding-agent/src/cli/server_subscription_quota.rs` — request to the hub, CLI call, field list.
- `crates/pi-coding-agent/src/cli/server_daemon/worker_requests.rs` — `read_subscription_quota`, registered workers only.
- `crates/pi-coding-agent/src/cli/server_hub_requests.rs` — a spoke link may send the command.

## Tests asserting this spec

- `crates/pi-coding-agent/src/cli/server_subscription_quota.rs` — partial list, dropped fields, failure, timeout, arguments and environment.
- `crates/pi-coding-agent/tests/server_daemon/file_manager_pilot/subscription_quota.rs` — two real daemons: a managed worker on the hub and a session on a linked host.
