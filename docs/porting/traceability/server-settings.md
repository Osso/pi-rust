# `core/server-settings.ts` traceability

Source: `packages/coding-agent/src/core/server-settings.ts` at common pin `057ff305b`. Rust: `crates/pi-coding-agent/src/cli/server_daemon.rs` (`load_server_settings`, `load_worker_executables`), `crates/pi-coding-agent-settings/src/core/settings_manager.rs` (`Settings`).

| Source export / branch | Rust mapping and proof |
|---|---|
| `ServerSettings` | Lossless manager `JsObject` preserves `hub`, `hubCommand`, `allowRemoteExecution` and `workerExecutables`; `load_server_settings` projects only the fields consumed by the daemon. `settings-manager.ts` changes only its type. |
| `parseWorkerExecutables(undefined)` | `None` returns empty `IndexMap`; existing unmapped/default daemon tests exercise no map. |
| Reject null, array, other non-object | `as_object` failure returns `server.workerExecutables must be an object`; `daemon_rejects_malformed_global_worker_executables_before_listening` verifies null/array, exact startup stderr, exit 1, no socket. |
| Reject non-string or relative/empty path | `as_string` and `PathBuf::is_absolute` return the exact error with losslessly JSON-quoted key; the same real daemon test verifies boolean and relative paths, including escaped key. |
| Accept opaque keys, strings with absolute lexical paths, including absent files | `object_entries_lossless` iterates own entries with the frozen key order, `JsString` IDs are not normalized, and `PathBuf::from(encode_node_utf8(...))` does not canonicalize or check existence. `daemon_selects_only_global_exact_worker_executables_on_resume_and_restore` verifies exact selection and global trust; `daemon_mapped_worker_executables_do_not_retry_with_shell_or_default_launcher` verifies unused absent paths do not prevent daemon startup. The `__proto__`/lexical-path cases in the frozen unit tests are covered by native map/path code audit, not a fresh differential. |

Existing native regressions from `f00c7672c`; no new persistence encoding or writer. Windows absolute-path behavior is outside the approved POSIX scope. Mapped launch failure text is covered in [server-launch](server-launch.md), not in the settings parser. See [re-pin audit](../repin-057ff305b-proof.md).
