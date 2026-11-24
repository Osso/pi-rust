# Child explore consultations — re-pin 258073c32

Pinned source: `packages/coding-agent/extensions/agents-core/src/{dispatch,dispatch-pipeline,session-factories,wait}.ts`, `packages/coding-agent/src/core/multi-agent-types.ts`, introduced by `df4a747ef`. Frozen integration test: `packages/coding-agent/test/suite/child-explore-consultation.test.ts`.

| Source behavior | Rust mapping | Proof |
| --- | --- | --- |
| `exploreConsultation?: true` survives snapshot persistence and recovery | `AgentNode.extra`; `shared::{is_explore_consultation,mark_explore_consultation}` | `explore_consultation_marker_round_trips_through_frozen_typescript` added; bidirectional run pending |
| Only an active, non-consultation child can request an explicit `agentType: "explore"`; a supplied `parentId` must match | `spawn_attach_runtime::require_consultation_parent` | `child_can_start_one_explore_consultation_and_retry_after_it_finishes` added; targeted run pending |
| One in-progress start and one active consultation per requester; the spawn call waits for consultation dispatch | `MultiAgentStore::reserve_explore_consultation`; `spawn_attach_runtime::spawn_agent` | Same admission test added; concurrent-start, active, and post-terminal cases; targeted run pending |
| Consultations default to fresh context, receive only `read`, `grep`, `find`, `ls`, `outline`, `symbol`, `references`, and `end_turn` as profile permits, and do not expand prompt templates | `session_factories::resolve_child_agent_tools`; `ChildAgentSession::prompt` | `explore_consultation_rejects_forced_write_and_process_tools` added; targeted run pending |
| Requester waits for consultation descendants and drains their runtime coordination before terminalization | `dispatch_runtime::prompt_child_and_wait_for_descendants` | `parent_child_drains_runtime_coordination_after_a_consultation_finishes` added; targeted run pending |
| Main `wait_agent` excludes active and terminal consultation notices | `wait_runtime::wait_notifications_runtime`, `list_pending_terminal_notifications` | `wait_agent_excludes_explore_consultations_before_and_after_completion` added; targeted run pending |
| Existing recovery reconstructs the persisted consultation marker and applies its restricted session policy | `spawn_attach_runtime::recover_agents`; `session_factories` | Marker cross-read and restricted-factory tests are added; restart-recovery proof remains open |

The pinned integration test covers spawned and attached requesters, one-at-a-time admission, forced disallowed tools, restart during an unresolved consultation, requester-only result delivery, and main-wait isolation. No live provider is required; the Rust proof uses local fixtures and a faux provider.
