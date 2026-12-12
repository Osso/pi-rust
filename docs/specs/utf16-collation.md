# Lossless UTF-16 collation

Shared `pi_js_compat::collator::locale_compare_utf16` reproduces host-locale Node `String.prototype.localeCompare` for raw JSON strings. [Traceability](../porting/traceability/utf16-collation.md).

## What it must do

- [x] Compare raw UTF-16 code units without replacing unpaired surrogates, including mixed valid/unpaired strings and valid surrogate pairs.
- [x] Match Node pair-order signs across high/low surrogates, replacement character, ASCII case/numeric IDs, emoji, and canonically equivalent accented strings.
- [x] Leave the existing UTF-8 collation backend unchanged; never select a lossy replacement backend on failure.

## How it works

- [API, prerequisites and proof](../porting/traceability/utf16-collation.md)
- [Pinned dependencies](../dependencies.md)

## Implementation inventory

- `crates/pi-js-compat/src/collator.rs` — Unix uses ICU4C for UTF-16. Windows uses ICU4X with a distinct encoding for each lone surrogate and the first private-use character. UTF-8 comparisons use ICU4X on both platforms.

## Tests asserting this spec

- `crates/pi-js-compat/tests/windows_native.rs` — Windows comparisons must distinguish lone surrogates, pairs, private-use characters and the replacement character.

- `crates/pi-js-compat/tests/locale_compare.rs::utf16_collation_distinguishes_raw_surrogates_in_en_us` — checks exact pair-order signs including raw surrogates, replacement, valid pairs, case, numeric IDs and accents, with valid UTF-8 comparison cases.
- `crates/pi-js-compat/tests/locale_compare.rs::utf16_collation_initialization_failure_does_not_replace_raw_units` — overlong locale provokes ICU4C initialization failure, no silent lossy comparison, and unchanged UTF-8 locale ordering.

## Known gaps (current cycle)


- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`. The deployed `pi-rust` links the host ICU (`libicui18n.so.78`) and runs on all three production hosts.

## Out of scope

- Replacing existing UTF-8 collation callers/backend; installing native packages or changing host services.
