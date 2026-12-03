# `osso` / `aso`: Rust service and CLI

Verified 2026-12-03 from the host's independent activation receipt, copied to `agent-server:/var/tmp/osso/pi-server-bughunt-cutover/aso-rust-four-acddd2083-receipt.json`. This followed the [agent-server deployment](agent-server-acddd2083-proof.md).

| Check | Observed result |
| --- | --- |
| Local release | `./deploy.sh` installed `acddd208310b5de7b43c2e076eb91d5848d88044`, SHA-256 `a3d2e880518acbf23a47a5fdb97497f12db95128342b0b8188a4a46a2d811a31`. The normal login CLI and daemon PID `1627575` use `~/.local/bin/pi-rust`. The canonical source checkout advanced independently of the staged executable. |
| Session continuity | A new fourth session appeared during the build; the first preflight stopped **before** changing the default CLI or service. The second preflight included all four original UUIDs, working directories and transcripts. A separate systemd unit verified all restored worker images and observer attach / `get_state` / detach. |
| Supervisor | The restored Desktop session worker, PID `1627817`, received `SUP-ASO-7E30` unchanged from `ask_supervisor`. |
| Extension discovery | Staged binary, normal extension selection, isolated offline RPC: Atlas, regex-replace, and Sketchy loaded with no missing profile entries. `regex_replace`, `sketch`, `edit_sketch`, and `sketch_search_parts` were registered. This was a discovery check, not a live drawing test. |
| Desktop transport | The Desktop process and its own SSH stdio connection to `agent-server` survived. The host owner distinguished the earlier successful GUI attach from the four post-cutover observer attaches: no new selection in the physical GUI was forced or claimed. |

Remote tool execution stayed disabled. Allison was outside this deployment.
