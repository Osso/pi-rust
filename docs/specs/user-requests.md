# User requests of a managed project

The task tracker (`llm-tasks`) stores what the user asked for. A managed project sandbox reads and changes the requests of its own project through pi server. It gets no tracker token and sees no request of another project.

## Socket `project-models/requests.sock`

- [x] The peer UID selects the project through the launcher mapping. A UID that owns no project or several projects is refused. The host uses `lt` directly.
- [x] `trackerProjects` in the global settings adds tracker projects to a managed project: `{"world-of-osso":["vermintide-engine"]}`. Without an entry a project has only its own ID.
- [x] On a linked server, a process of the server's own user without a managed project gets the answer of the hub. The hub takes the host ID from the link, not from the message, and `trackerHosts` in the hub's global settings gives the project of the host: `{"agent-server-two":"wow-ui-sim"}`. A host without an entry is refused. The linked server needs no `lt` and gets no tracker token. This also works on a host-bound link (`pi server --link HOST_ID`), which checks the host ID. Test: `a_host_bound_link_admits_only_that_machine_and_starts_no_work_on_the_hub`.
- [x] A change that is lost with the link is not repeated; the error says that the outcome is not known.
- [x] One JSON line in, one JSON line out: `{"result":…}` or `{"error":"…"}`.
- [x] `{"action":"list"}` returns the requests of these projects. pi server filters the tracker's answer itself.
- [x] `{"action":"create","title","description"}` with optional `project`, `fulfillment` and `evidence`. `project` must be one of the caller's projects; the default is its own ID.
- [x] `{"action":"update","id"}` with `fulfillment`, `evidence` or `add_words`. An ID of another project and any other field are refused, so a request cannot move.
- [x] pi server runs `/usr/local/bin/lt api …`. It repeats a read without a complete answer up to three times. It never repeats a change; the error then says that the outcome is not known.

Tests: `server_user_requests::tests`, `linked_user_requests`.

## Command `pi server requests`

- [x] `list [--all]`, `show <ID>`, `create --title --words [--project] [--state] [--evidence]`, `update <ID> [--state] [--evidence] [--add-words]`. Wrong arguments are refused before a call.

## Reminder with the goal

- [x] A main session of a managed project gets its open requests in the same message as its goal: after a goal change and after a compaction. The message shows the count and the five oldest by the date of the user's words, with ID, state, title and the start of the evidence.
- [x] Sub-agents and foremen do not get it: the goal of a foreman is the assignment of its parent.
- [ ] A session on a linked host gets no reminder.
- [x] A failed read is stated in the message and does not stop the turn.
- [x] The reminder starts no turn and does not keep a session running.

Reason (2026-12-31): 122 requests were partial. Two sessions with 68 of them reported that they chose their next work from mail, reports, `PLAN.md` and the compaction summary, not from the open requests.

## Files

- `crates/pi-coding-agent/src/cli/server_user_requests.rs`, `server_user_requests_cli.rs`
- `crates/pi-coding-agent-extensions/src/user_requests.rs`, `lt_cli.rs`
