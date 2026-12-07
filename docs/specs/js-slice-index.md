# JavaScript slice index

`pi-js-compat::number::js_slice_index(index, length)` is used to select a prefix of read lines, RTK `ls` output, and `find` results. `find` first normalizes the supplied limit with `Math.max(1, Math.floor(limit))`; both its custom-glob and `fd` paths slice with that normalized value.

- [ ] Apply ToIntegerOrInfinity before testing sign. Negative fractions in (-1, 0) select zero.
  No native test covers this case.
- [x] NaN selects zero; positive infinity selects the length.
- [ ] Negative infinity selects zero. The native `find` test clamps this input to one before slicing.
- [ ] Negative integers count from the end. Clamp the index to the range from zero to the length.
  No native test covers negative indices and both clamp boundaries.

## Proof

- `crates/pi-coding-agent/tests/find_tool.rs::find_custom_binary64_limits_have_explicit_slice_and_notice_semantics`
  checks NaN, both infinities, and a large positive limit on the custom-glob path.
- `crates/pi-coding-agent/tests/find_tool.rs::find_custom_normalizes_limit_and_probes_one_extra_result`
  checks negative integer and positive fractional limits before slicing.
- `crates/pi-coding-agent/tests/find_tool.rs::find_fd_probes_extra_result_and_passes_anchored_pattern`
  checks an ordinary limit through `fd`, not non-finite or fractional limits.
- `crates/pi-coding-agent/tests/read_tool.rs::offset_and_limit_select_lines_and_report_remaining`
  checks ordinary read limits. The negative fraction and subnormal cases lack a native test.
- `crates/pi-coding-agent/tests/ls_rtk.rs::rtk_fast_path_limit_errors_and_fallback`
  checks an ordinary RTK limit. The fractional and non-finite RTK cases lack a native test.
