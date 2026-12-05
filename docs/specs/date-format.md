# Shared local Date formatting

The sole `pi_js_compat::date::to_locale_string` authority formats the frozen consumers' JavaScript Dates. [Traceability](../porting/traceability/date-format.md) records the full-range Node proof.

## What it must do

- [x] Apply TimeClip at Date construction, including fractional milliseconds, invalid numbers and the inclusive ±8.64e15ms bounds.
- [x] Retain the original Gregorian year over the full JavaScript Date range; local calendar fields must not stop at Jiff's calendar bounds.
- [x] Format DateTimeEnUs, TimeEnUs and TimeEnGb from the same local-calendar authority; Invalid Date is a string, not an unavailable-calendar error.
- [x] Resolve historical second offsets, future DST and local day/year crossings; equivalent-year mapping changes only the offset lookup.
- [x] Route tool completion and example date displays through this authority, without a separate local formatter or early integer clamp.

## How it works

- [Date formatting proof](../porting/traceability/date-format.md)
- [Date parsing contract](date-parse.md)

## Implementation inventory

- `crates/pi-js-compat/src/date.rs`: sole parameterized locale formatter, local-calendar fields and shared Gregorian/equivalent-year authority.
- `crates/pi-coding-agent-ui/src/modes/interactive/components/tool_execution.rs`: completion display delegates to TimeEnGb.
- `crates/pi-coding-agent/examples/extensions/input_transform.rs`, `crates/pi-coding-agent/examples/extensions/message_renderer.rs`, `crates/pi-coding-agent/examples/extensions/entry_renderer.rs`, and `crates/pi-coding-agent/examples/extensions/overlay_qa_tests.rs`: mechanical date-display consumers.

## Tests asserting this spec

- `crates/pi-js-compat/tests/date.rs::date_construction_clips_fractional_milliseconds_and_inclusive_bounds` — asserts truncation, invalid values and inclusive endpoints.
- `crates/pi-js-compat/tests/date.rs::locale_date_formats_cover_wide_years_and_invalid_dates` — checks all three layouts across the Date range and invalid inputs.
- `crates/pi-js-compat/tests/date.rs::local_date_fields_preserve_gregorian_year_and_offset_at_range_edges` — asserts original years, second offsets, summer/winter offsets and local day/year crossings.

- `crates/pi-js-compat/tests/date.rs`: local date fields, DST transitions and UTC field conversion.

- Existing date parser and native calendar tests remain the regression gate.
- `crates/pi-coding-agent-ui/src/modes/interactive/components/tool_execution.rs::lossless_tests::completion_display_uses_time_clip_and_en_gb_clock` — time clipping and invalid dates under UTC.
- `crates/pi-coding-agent/tests/example_overlay_qa_tests.rs::example_date_displays_preserve_local_time_clip` — input clock, custom message and entry renderers with literal local time/date outputs.
- `crates/pi-coding-agent/tests/example_overlay_qa_tests.rs::overlay_streaming_renders_local_twelve_hour_timestamp` — actual streaming row uses a twelve-hour clock with seconds and AM/PM.

## Known gaps (current cycle)


- [x] Final gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` passes (2026-12-04) and the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

Locale layouts remain pinned to en-US and the source's explicit en-GB clock. The local time zone is not pinned. No new locale, parser grammar, platform restriction or dependency is introduced.
