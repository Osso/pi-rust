# coding-agent terminal-current-directory traceability

Pinned source: `packages/coding-agent/src/utils/terminal-current-directory.ts` at the [common pin](../source-lock.json) (`57306b4d8442e673e1ec8020da9bf534002983ef`). Rust: `crates/pi-coding-agent-base/src/utils/terminal_current_directory.rs`.

Differential proof: request `26006` in `crates/pi-coding-agent/tests/differential_terminal_current_directory.rs` compares the real pinned module across 15 absolute cwd cases. The expanded corpus includes spaces, percent signs, Unicode, punctuation, trailing slashes, duplicate slashes, dot segments, NUL/tab/LF/CR/DEL, and supplementary Unicode (including emoji with a literal percent escape and trailing slash). Focused tests: `crates/pi-coding-agent/tests/terminal_current_directory.rs`.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `terminal-current-directory.ts:9-12` | Emit `ESC ] 7 ; file://{hostname}{path} ESC \` | `utils::terminal_current_directory::format_terminal_current_directory_sequence`; focused and differential cases |
| `terminal-current-directory.ts:10` | Convert cwd with `pathToFileURL`, resolving relative paths and dot segments | `resolve_file_url_path` uses `node_resolve` and restores trailing separators; differential dot-segment and duplicate-slash cases |
| `terminal-current-directory.ts:11` | Set the URL hostname to `os.hostname()` | `gethostname::gethostname`, `file_url_hostname`; focused hostname assertions |
| Node `pathToFileURL` encoding | Percent-encode all bytes except alphanumerics and `-._/:@!$&'()*+,;=`; encode `~`; lone surrogates become U+FFFD | OSC 7 decodes resolved UTF-16 into scalars and appends their UTF-8 bytes directly to the sequence via `append_file_url_path_bytes`. The public `encode_file_url_path(&str)` used by OSC 8 tool path links retains the same signature and shares that byte encoder. Differential encoding corpus and focused lone-surrogate test. |

## Discrepancies

- None observed. A trailing separator is preserved for non-root paths, matching `pathToFileURL`.

## Proof inventory

- Focused cases: 6, including hostname normalization and lone-surrogate replacement.
- VERIFIED at `5ec3691e5`: request `26006` matched all 15 OSC 7 sequences exactly. The six native OSC 7 tests and the OSC 8 hyperlink checks also passed, as did strict library Clippy. See `target/verify-file-text-osc.log`.
- Bug-hunt fix (w29): OSC 7 hostname follows the WHATWG URL hostname setter (`localhost`/invalid → empty, lowercase, IDNA); test `hostname_is_normalized_like_the_url_hostname_setter`.
