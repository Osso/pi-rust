# Built-in tool Promise observer

`core/tools/abortable` handles abort and producer completion for read, ls, and find.

- [x] An already-aborted read returns `Operation aborted`.
- [ ] Reject an already-aborted request without starting the producer. No native test asserts
  that the producer did not start.
- [ ] Subscribe before starting the producer. Settle only once, even if completion follows abort
  or the observer is dropped. No native test covers this full sequence.
- [x] Return `Operation aborted` before a gated find operation finishes and let that operation finish.
- [ ] Retain the producer through settlement and let its later operations run. No native test
  covers this sequence for gated read or ls operations.
- [ ] Remove the subscription when the producer finishes. Do not substitute the abort reason or
  use panic to return the error. No native test covers these cases together.

`crates/pi-coding-agent/tests/read_tool.rs::aborted_reads_return_the_source_error` checks the
error from an already-aborted read.
`crates/pi-coding-agent/tests/find_tool.rs::find_abort_settles_before_pending_exists_or_glob_finishes`
checks prompt rejection and completion of the gated operation after release.
