# Version checks

[Contract](../../specs/version-check.md) · [Pi User-Agent](pi-user-agent.md)

The CLI, package manager and `crates/pi-coding-agent-base/src/utils/version_check.rs` use `utils::is_truthy_env_flag` for `PI_OFFLINE`. The automatic check still treats any nonempty `PI_SKIP_VERSION_CHECK` as a skip. No release caller uses that flag to suppress a manual request.

- `version_check_release::release_requests_follow_cli_offline_values_and_automatic_skip` uses `ScriptedFetch` to check return values and request counts for direct release, direct version and automatic checks. It does not contact a release server.
- `main::truthy_env_flags_match_javascript_lowercasing` covers the CLI predicate.
- `native_release_tests::release_json_preserves_unpaired_version_package_and_note` covers UTF-16 fields.

The historical source comparison suite was removed. Its counts are not current test coverage. The native User-Agent identifies the Rust runtime.
