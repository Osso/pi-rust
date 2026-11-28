# Active agents in server summaries

Source: `packages/coding-agent/src/cli/server-session-agents.ts` at common pin `293fea626`; commits `66cd23341`, `f5f2cd34d`. Rust: `crates/pi-coding-agent/src/cli/server_session_agents.rs`.

| Frozen branch | Native mapping and proof |
| --- | --- |
| `readActiveSessionAgents`: empty paths; batched lookup of valid, nonterminal agent JSON; sort by session path, creation time, ID; sparse groups | `read_active_session_agents` queries the shared SQLite DB, groups only matching rows. `active_agent_summary_matches_frozen_control_db_queries_in_both_directions` reads native-written rows in TS, then TS-updated rows in Rust; it checks group and agent order, corrupt and terminal filtering, and empty paths. |
| `describeActivity`: thinking; current tool with/without detail; last activity; empty | `ActiveAgentRow::describe_activity`, tested through the same projection. |
| Optional model (`provider/modelId`, `modelId` alone, omitted) and nullable parent | `ActiveAgentRow::model_name`, `summary`; same paired proof. |
| `server-worker.ts` integration | `session_summaries` reads only live session paths, omits `agents` for ended/empty sessions, adds `supervisor:true` only for the configured ID. `session_summaries_and_path_lookup_match_frozen_source` verifies the summary field and fallback name. |
| `server-daemon.ts` updates | Keeps the last published summary and emits at most one update per session every two seconds; immediate removals clear the time record. Clients requesting a list see current state regardless of throttle. Node/Tokio timer races are an approved scheduling gap. |

**VERIFIED:** cross-reader DB fixture, real daemon live-agent updates and terminal omission, and exact 2-second revision boundary test pass.
