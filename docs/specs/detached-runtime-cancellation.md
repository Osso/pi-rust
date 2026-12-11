# Detached runtime cancellation

- Read authoritative persisted snapshots when a persistence target exists, otherwise use memory.
- Identify active detached runtime agents by detached=true, worker adapter runtime, background type and a Bash/Pyrun output reference.
- Cancel active descendants in reverse store order. Suppress terminal notifications for identified detached descendants; omit the option for the requested root.
- Before child terminalization, cancel active direct detached runtime children with the cleanup reason and suppression=true, then wait for all active descendants.
- Missing ownership and rejected mutations remain explicit failures; successful cancellation publishes the coordinator snapshot and sends the canonical runtime mailbox command.
- (QA r135 F5) A job whose runner died does not keep running. Each runner records its payload process (the Bash payload, or the Pyrun process in the runner's group) as `payload.json` (`pid`, `pgid`, `startTimeTicks`) in the job artifact directory before the payload runs. Dead-runtime recovery SIGKILLs that process group, and the groups of its descendants that moved to their own session (Pyrun starts commands with setsid; QA r136 F1), before it reports `lost_runtime`, but only while the recorded pid still has the recorded start time and group; a reused pid is never signalled. Tests: `detached_bash_runner::part_2::recovering_a_killed_runner_stops_its_payload_before_reporting_lost_runtime`, `detached_pyrun_runner_process::pi_binary::recovering_a_killed_pyrun_runner_stops_its_evaluation_process`, `runtime_process::stops_a_payload_group_only_while_its_recorded_identity_matches`, `runtime_process::stopping_a_payload_group_also_stops_descendants_in_their_own_session`.

[Implementation, proof and open integration](../porting/traceability/detached-runtime-cancellation.md).
