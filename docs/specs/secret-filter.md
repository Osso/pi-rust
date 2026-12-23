# Secret filter

Secret values from the environment must not reach session files, tool logs or model requests through tool output or memory text.

## What it must do

### New output
- [x] A secret is the value of an environment variable whose name marks it as a secret (`crates/pi-coding-agent-base/src/utils/secret_filter.rs` holds the name rule). Values under 8 bytes and values that are existing paths are not secrets.
- [x] `secret-values` in the Pi state directory (`~/.local/state/pi/`) adds secrets that are not in the environment, such as an old value after a rotation. It has mode 600 and `NAME=VALUE` lines without quotes; the same rules for names and values apply, and a name can occur more than once. Each tool call and each memory text reads it again, so a change needs no restart. A bad line or a wrong mode is reported on stderr by line number, without its text; the usable lines still count.
- [x] Replace each value with `[secret:NAME]` cut or filled with `*` to the same number of bytes. Jobs write their logs directly and sessions keep byte offsets, so no byte may move.
- [x] Also find the JSON-escaped and the nested-JSON spelling of a value.
- [x] Mask the text, details, errors and live updates of every tool before the output limit cuts them. A cut through a value would leave a part that no longer matches.
- [x] Mask the text that `claude-memory enrich` adds to a prompt before it is saved and sent. It can repeat a value from an old session.
- [x] Mask streamed output when a value is split across chunks; hold back a possible start of a value until the next chunk.
- [x] Mask the log of a finished background job before its size and SHA-256 are recorded.
- [x] Delete the launch file of a Bash job, which holds the whole environment, before its command runs.
- [x] Create temporary tool, Bash and Pyrun logs with mode 600.

### Existing files
- [x] `pi sessions redact-secrets` counts matches and changes nothing; `--apply` overwrites them in place, without a backup. See [Sessions CLI](sessions-command.md).
- [x] Opening a control database removes the table `parent_requests` of a removed feature, which held copies of keys, and overwrites its data in the database file and the write-ahead log (user decision 2026-12-22).

## Tests asserting this spec

- `crates/pi-coding-agent-base/src/utils/secret_filter.rs`: unit tests for matching, filler, chunks and files.
- `crates/pi-coding-agent/tests/tool_definition_wrapper.rs::masks_the_values_in_the_host_file_and_sees_a_change_at_the_next_call`
- `crates/pi-coding-agent/tests/tool_definition_wrapper.rs::masks_secret_values_before_the_output_is_cut_and_saved`
- `crates/pi-coding-agent/tests/claude_memory_enrich_lifecycle.rs::memory_text_has_no_secret_values`
- `crates/pi-coding-agent/tests/output_accumulator.rs::masks_a_secret_split_across_chunks_in_the_text_and_the_private_spill_file`
- `crates/pi-coding-agent/tests/detached_bash_runner/part_1.rs::a_finished_job_log_has_no_secret_values`
- `crates/pi-coding-agent/tests/sessions_command.rs`: `redact_secrets_*`
- `crates/pi-coding-agent-storage/src/core/session_control_db/unused_table_tests.rs`

## Known gaps

- Tool call arguments are saved unmasked: the agent loop runs the same message that it saves, so a mask would change what runs.
- The log of a running background Bash job holds raw values until the job ends.
- A value that is encoded, split by other text or already cut is not found.
- A secret that is neither in the environment of the Pi process nor in `secret-values` is not known. A managed project sandbox does not see the host's `secret-values` file.
- Text that the user types or pastes is not masked.
- Databases and files that are not sessions or logs are counted, not changed.
- Data already sent to a provider cannot be recalled; only key rotation makes it harmless.
