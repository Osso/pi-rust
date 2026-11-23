# grep-glob.ts — 258073c32 traceability

Frozen source: `packages/coding-agent/src/core/tools/grep-glob.ts` at `258073c32`. Rust: `crates/pi-coding-agent-tools/src/core/tools/grep_glob.rs`. Caller: [grep trace](grep.md).

| Exported symbol or branch | Rust mapping | Behavioral proof |
|---|---|---|
| `grepGlobArgs` | `grep_glob_args` | Real-rg glob cases in `suite_tools::differential_grep_tool`; argv assertions in `grep_rg` |
| `hasDirectoryPart` | `has_directory_part` | Top-level versus directory-qualified include/exclude cases |
| `withoutDotSlash` | `without_dot_slash` | `./` include and exclusion cases against the pinned source |
| `lastTopLevelSlash` | `last_top_level_slash`; skips escaped units and slash characters inside braces | Brace patterns with directory prefixes in the differential cases |
| `matchesGrepGlob` | `matches_grep_glob`; minimatch with dotfiles enabled; applies only to directory-qualified globs | Root-relative `src/*.ts`, brace, `**`, `./`, and exclusion cases inside and outside Git repositories |

Positive filename-only globs use ripgrep's `--type-add`/`--type` path so they do not override ignore rules. Filename-only exclusions use `--glob`. Directory-qualified patterns are applied after ripgrep emits an event, against the path relative to the search root. Ripgrep's parallel directory walk can return a different file order across oracle/native invocations; Rust preserves emitted order, while multi-file glob tests compare sorted paths, as the changed TS regression does. This is a runtime scheduling gap, not a Rust sorting deviation. No new dependency.
