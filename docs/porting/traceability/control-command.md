# Coding-agent control command traceability

Frozen: `packages/coding-agent/src/cli/control-command.ts` at `e731bb033` (re-pin from `258073c32`). The earlier re-pin makes `send --pid` verify a live Pi process, resolve its running session, queue for that session, then send SIGHUP; missing/dead targets fail without enqueue or signal. No PID still queues an unaddressed message. `ControlCommandDependencies::is_pi_process` defaults to `is_verified_pi_runtime_process` and lets tests use isolated fixtures. The e731bb033 delta also verifies the restart PID and adds the `questions` command to help. `suite_core_1 control_command::` passes 15/15 with the restart-PID regression and frozen help comparison. The questions handler dispatch remains open until the CLI questions handler is ported.

| Export / branches | Proof |
| --- | --- |
| `handleControlCommand`: non-control ignored; help/unknown output destination and exitCode | 17-case actual-source `suite_core_1::control_command::control_help_and_argument_rejections_match_frozen_without_side_effects`; exact complete writes and no DB creation |
| `send`: help takes precedence over invalid pid/message, stdout help/exit0, no queue/signal | Same differential; RED `/tmp/settings-models-control-red.log` shows old Rust queued `--help` as a message |
| `parseSendCommand`: iterate args, Number conversion/integer/positive validation, last pid wins, remaining words join and JS trim; empty rejected | Actual-source invalid/empty/missing/decimal pid cases; native enqueue/signaled pid/content fixture |
| `send`: no PID queues unaddressed; PID requires a verified live process and healthy session row; enqueue targets that session before stdout/SIGHUP | `queues_a_control_message_for_the_signaled_session`, `sends_messages_to_each_pid_session`, `queues_unaddressed_message_when_pid_is_absent`, `rejects_pid_without_a_running_session_without_side_effects`, and `rejects_a_healthy_session_when_its_process_is_not_live`; helper `read_running_session_id_by_pid` is covered by the existing control-DB differential |
| `restart`: exact flag/count/trim, health missing/dead rejection, verified live Pi process; healthy SIGHUP and success line; signal failure catch/exit1 | `suite_core_1 control_command::` 15/15; includes `rejects_restart_for_healthy_session_when_its_process_is_not_live`, malformed-restart source differential, and signal-failure test |
| `last`: optional last record, exact content plus newline | Native real DB `prints_the_last_assistant_reply`; empty branch has no output by inspection |
| `path`: state-root DB path plus newline | Native injected-state-root fixture |
| `printControlHelp`: exact multiline output, including `pi control questions <list|answer|ask|follow-up> ...` | All 17 differential scenarios compare full writes; the questions dispatch is still open |
| Default `process.kill`: syscall error text | `signaling_pid_above_linux_pid_max_preserves_node_error_text` compares the Rust signal effect with direct pinned-Node `process.kill` on a PID above `/proc/sys/kernel/pid_max`, avoiding CLI liveness/session preflight and PID reuse; exact test passes 1/1 at `/tmp/pi-rust-repin2/triage-tools/isolated/12_control_command_pid_above_max-after-1b77e61c2.log` |

The default Rust signal effect maps errno through the shared Node code authority, producing `kill <code>`. Known runtime/fault/numeric-extreme shapes remain outside the current parity bar; no additional carrier is introduced for out-of-range JavaScript pids. POSIX signal behavior is covered; Windows remains the approved platform gap. **VERIFIED:** the exact signal-error comparison ran with pinned Node v26.11.1 via `PI_TEST_NODE_DIR`.

Post-commit GREEN, warning-mode clippy and changed-line readability results are recorded in `/tmp/settings-models-proof-ledger.md`.

GREEN: 8617ea9dd: /tmp/settings-models-control-green.log (10 tests;17 source vectors). Targeted warning-mode clippy at69513786b: `/tmp/settings-models-checkpoint-clippy.log`, exit0; existing warnings at control_command.rs:55 and sessions_command.rs:136 are unchanged conversions, none on changed lines. Changed Rust/TS manually audited for readability; no in-scope violations.
