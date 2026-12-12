# Node file URLs

## What it must do

- Preserve Node POSIX `fileURLToPath` output and native error names, messages and properties for the literal `file://` input accepted by coding-agent `normalizePath`.
- Apply WHATWG file-host and pathname states, separators, encoded dot segments, initial drive roots, query/fragment exclusion and strict UTF-8 percent decoding. Retain leading empty pathname segments.
- Convert input to USVString only at the URL boundary; match the USVString input on invalid-URL errors and serialized URL on encoded-slash errors.
- Keep one pathname authority in `pi_js_compat::node_url`. The base caller uses its existing `url::Url` dependency only for host validation/IDNA, never for pathname parsing. No new dependency.
- Classify tested IDNA verdict differences as gaps under main's 2026-10-24 approval; do not add an IDNA implementation.

## Tests asserting this spec

- `suite_core_4`: `paths::accepts_file_urls_and_rejects_malformed_ones` checks `%20`, single decoding of `%2520`, and rejection of malformed UTF-8 escapes.
- `suite_tool_data`: `edit_tool_preview::part_2::write_streaming_preview_keeps_output_and_native_path_error_across_callbacks` checks the error type, code, message and input for an encoded slash.

The [historical comparison](../porting/traceability/paths.md) no longer runs. `paths_boundaries` is for native Linux cloud-sync process coverage, not file URL coverage.

## Exclusions

Windows filesystem path conversion, URL object inputs and runtime argument types outside the typed string surface. This does not implement a general-purpose URL parser.
