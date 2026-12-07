# Built-in tool Promise observer

`core/tools/abortable` handles abort and producer completion for read, ls, and find.

- [x] An already-aborted read returns `Operation aborted`.
- [x] Reject an already-aborted request without starting the producer.
- [x] Subscribe before starting the producer. Settle only once, even if completion follows abort
  or the observer is dropped.
- [x] Return `Operation aborted` before a gated find operation finishes and let that operation finish.
- [x] Retain the producer through settlement and let its later operations run.
- [x] When the producer rejects, settle the observer with the producer's own error, not the abort
  reason (single settlement is the item above)
  (`abortable::tests::a_rejecting_producer_settles_the_observer_once_with_its_own_error`).
  Supervisor answer to an ask_questions request, 2026-12-07.

## Proof

- `crates/pi-coding-agent/tests/read_tool.rs::aborted_reads_return_the_source_error` checks the
  error from an already-aborted read.
- `crates/pi-coding-agent/tests/read_tool.rs::preaborted_read_rejects_before_polling_the_producer`
  checks immediate abort before input validation, without a Tokio runtime.
- `crates/pi-coding-agent/tests/read_tool.rs::read_abort_settles_before_gated_stat_then_reads_file`
  checks that an abort during `stat` returns `Operation aborted`, not the supplied reason, while
  `stat` is still pending. The producer reads the file after release.
- `crates/pi-coding-agent/tests/read_tool.rs::read_producer_continues_after_dropping_its_pending_observer`
  checks that dropping a pending observer does not stop the producer from reading the file.
- `crates/pi-coding-agent/tests/find_tool.rs::find_abort_settles_before_pending_exists_or_glob_finishes`
  checks prompt rejection and completion of the gated operation after release.
