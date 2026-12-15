# MCP client

Pi connects to remote MCP servers over Streamable HTTP and offers each server tool to the model as its own tool.

## What it must do

- [x] Read servers only from the global (per-user) setting `mcpServers`: `{"<name>": {"url": "https://…", "tokenFile": "/abs/path"}}`. Project settings cannot add servers. A name uses only letters, digits, `_` and `-`; the URL is `https://`; `tokenFile` is absolute. An invalid entry is reported and skipped.
- [x] Settings hold only the token file path. The token file must deny group and other access (mode `0600`), or the server is skipped. Pi trims the token and sends it as `Authorization: Bearer <token>` on every request. Errors and notices never contain the token or the response body.
- [x] Use protocol revision `2026-07-28` statelessly. Every request is a `POST` to the configured URL with `Accept: application/json, text/event-stream`, `MCP-Protocol-Version`, `Mcp-Method`, and, for `tools/call`, `Mcp-Name`. Its `params._meta` contains `io.modelcontextprotocol/protocolVersion`, `clientInfo` and an empty `clientCapabilities`. No `initialize` handshake and no `Mcp-Session-Id`.
- [x] Accept a JSON response body or an SSE stream. In an SSE stream, use the message whose `id` matches the request id.
- [x] An HTTP error or JSON-RPC error fails discovery or the call, with status, code and message. For `-32022` the error also lists the versions the server supports. Pi does not retry with an older revision or fall back to the legacy `initialize` flow. A result with `resultType: "input_required"` fails because Pi does not support interactive input.
- [x] At session start, list all tools with `tools/list` and follow `nextCursor`. Register each tool as `mcp__<server>__<tool>` with the server's `description` and unchanged `inputSchema`. Skip and report a tool when the full name is not a valid model tool name (`^[A-Za-z0-9_-]{1,64}$`). Also skip a tool whose schema uses `x-mcp-header`, because Pi does not send `Mcp-Param-*` headers.
- [x] A call sends `tools/call` with the remote tool name and the model's arguments. Text and image content blocks become tool result content, and other blocks become JSON text. `structuredContent` becomes the result details, and becomes the text when there is no content. `isError: true` marks the result as an error.
- [x] Discovery runs in the background after session start, so a slow or failed server does not delay or stop the session. The user sees one notice for each server.
- [x] No discovery in child-agent sessions or in sessions with `networkAccess: "disabled"`.

## How it works

- `crates/pi-coding-agent-tools/src/core/tools/mcp.rs`: `discover_tools` sends the requests through the injected `Fetch` and creates the tool definitions.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/mcp_servers/`: the first-party `mcp-servers` extension reads the settings and the token file and registers the tools when the session starts.

## Tests asserting this spec

- `pi-coding-agent-tools` `core::tools::mcp::tests`: headers, `_meta`, pagination, fragmented SSE, unchanged schema, names that are skipped, structured result, `isError`, `-32022`, and that a 401 response does not echo the token.
- `pi-coding-agent-extensions` `bundled_extensions::mcp_servers::tests`: parsing settings entries, rejecting invalid entries, a token file that is not private, and that errors do not echo the token.
- `pi-coding-agent` `suite_extensions` `mcp_servers_extension`: session-start registration with the original schema and bearer token, and no requests from child-agent or network-disabled sessions.
- `pi-coding-agent` `bundled_extensions_commands::registers_all_small_extensions_under_source_ids`: registration order.

## Known gaps

- The CERN ATLAS gateway URL and the protocol revision it deploys are UNVERIFIED. The `2026-07-28` revision comes from the AF MCP Platform design guide. A legacy-only server fails with an explicit error.
- The OAuth authorization flow, `x-mcp-header` parameters, `server/discover`, subscriptions and `input_required` multi-round requests are not supported.

## Out of scope

- stdio MCP servers, project-scoped servers and storing tokens in settings.
