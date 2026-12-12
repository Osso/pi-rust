# Version checks

## Contract

- Compare trimmed versions with strict node-semver precedence; invalid versions use trimmed inequality for the newer predicate.
- `PI_OFFLINE` blocks release requests only for `1`, `true` or `yes` (case-insensitive, no trimming), as in the CLI. `0`, `false`, `no`, empty and unset values permit requests. A nonempty `PI_SKIP_VERSION_CHECK` still skips only the automatic check (2026-12-12, `version_check_release::release_requests_follow_cli_offline_values_and_automatic_skip`).
- Fetch the latest-version endpoint once with the Pi User-Agent, JSON accept header and a reason-bearing timeout signal (default 10 seconds). Do not add retries or a separate race around a transport that ignores its signal.
- Non-2xx responses and absent/blank version fields yield no release. Trim version, package name and note. Keep existing UTF-16 carriers.
- Direct release/version APIs propagate fetch, body, JSON and timeout errors. Only the automatic newer-version helper catches failures.
- Decode response JSON as Fetch UTF-8, including removal of one leading BOM.
- Self-update errors use the source root message, not an aggregate cause/errno formatter.

## Runtime gap

The native User-Agent truthfully reports `rust` instead of Node/Bun runtime metadata; name, version, platform, architecture, separators and order remain exact (parent classification, 2026-10-25).
