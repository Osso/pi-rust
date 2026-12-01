# `default-footer` extension traceability

## Native representation checkpoint

Render pipeline and helpers retain native pwd/branch/session-name/selected-agent/status/effort strings through style, truncation and final lines. Early `encode_node_utf8` on display/session names is removed. `raw_text_tests::selected_agent_label_retains_unmatched_units` runs the actual module for high/low/pair names. `/tmp/q18-default-footer-native-green1.log` is GREEN using narrowly documented context/store/theme fixtures; only helper behavior and module compilation are proven there, not live context, full render, store, registration or subscription semantics. Superseded by the whole-module re-pin and full-render proof below.

Source: `packages/coding-agent/extensions/default-footer/src/index.ts`. Rust:
`crates/pi-coding-agent-extensions/src/bundled_extensions/default_footer/mod.rs`.

| TypeScript symbol / branch | Rust item | Proof |
|---|---|---|
| `default` factory (`session_start` → `ui.setDefaultFooter`) | `default_footer_extension`, `register_small_extensions` | `default_footer_extension.rs::extension_registers_default_footer_factory_on_session_start` |
| `DefaultFooterExtensionOptions.multiAgentStore` | `DefaultFooterExtensionOptions.multi_agent_store` | `default_footer_factory_numbers_unpinned_agents_by_active_order`; selected-agent test |
| `DefaultFooterAgentLifecycleCounts` | `DefaultFooterAgentLifecycleCounts` | behavioral count test |
| `DefaultFooterComponentInput` | `DefaultFooterComponentInput` | behavioral and differential cases |
| `DefaultFooterSelectedAgent` | `DefaultFooterSelectedAgent` | behavioral selected-agent test; differential `selected_agent` |
| `createDefaultFooterComponent` (`dispose`, `render` 3-line layout) | `create_default_footer_component`, `DefaultFooterComponent` | behavioral `renders_stats_*`, `extension_status_lines_*`, `pwd_line_*`; differential all cases |
| `formatTokens` | reused `interactive::components::footer::format_tokens` | differential `full_stats`, `narrow` |
| `formatCost` (`cost $x.xx`, zero omitted) | `format_cost` | differential `full_stats`, `child_override`; zero usage case |
| `footerSession` (`getSessionOverride` precedence, ctx fallback) | `footer_session` | differential `child_override`; behavioral pwd override test |
| `formatContextUsage` (known percent, unknown percent, model window fallback) | `format_context_usage` | differential `full_stats`, `unknown_context`; behavioral unknown-context test |
| `formatAgentCounts` (sum > 0) | `format_agent_counts` | differential `full_stats`; behavioral zero-count test |
| `formatAgentLifecycle` (`_` → space) | `format_agent_lifecycle` | differential `selected_agent` |
| `formatSelectedAgent` (slot suffix + sanitize) | `format_selected_agent` | differential `selected_agent`; behavioral selected-agent test |
| `formatCwd` (`~` substitution, outside-home unchanged) | reused `format_cwd_for_footer` | differential pwd lines |
| `countMatchingLifecycle` | `count_matching_lifecycle` | behavioral count test |
| `countDefaultFooterAgents` | `count_default_footer_agents` | behavioral count test |
| `sessionUsage` (assistant cost.total only; current-pin incremental leaf cache) | `session_usage`, `SessionUsageCache`, `usage_since_leaf` | differential `full_stats`, `child_override`; current-pin large-session test |
| `formatStats` (executable, selected agent, counts, reply speed, cost, context; no input/output token totals) | `format_stats` | differential all; behavioral stats and reply-speed tests |
| `formatRightSide` (model id, effort suffix, provider prefix when >1 provider) | `format_right_side` | differential `provider_count`, `selected_agent`; behavioral effort test |
| `formatStatsLine` (drop provider prefix before truncating left stats) | `format_stats_line` | differential `narrow`; `drops_provider_prefix_before_truncating_the_left_stats_line` |
| `formatPwdLine` (override suppresses branch; pull request between branch and session name) | `format_pwd_line` | differential `full_stats`, `child_override`; pull-request footer tests |
| `selectedAgentForFooter` / `selectedAgentSlotIndex` | `selected_agent_for_footer`, `selected_agent_slot_index` | `default_footer_factory_numbers_unpinned_agents_by_active_order` proves active-order numbering after an earlier agent completes; factory wiring is exercised. |
| `extensionStatusLines` | `extension_status_lines` | differential `full_stats`; behavioral status grouping test |
| `dispose` unsubscribes branch listener and stops pull-request polling | `DefaultFooterComponent::dispose`, `PullRequestStatus::dispose` | subscription and polling disposal tests |
| `getExecutableName` present/absent | `FooterDataProvider::get_executable_name` formatting branch | behavioral `shows_configured_executable_name` (child process with `PI_EXECUTABLE_NAME`) |

## Live palette at `0da55c1d3`

The footer keeps the [factory theme handle](extensions-types.md#live-themes-for-component-factories-at-0da55c1d3) and reads its palette for each render. The `mounted_default_footer_uses_new_theme_colors` test renders the same mounted footer on both sides of a dark-to-light switch and compares the exact ANSI cwd line (`102;102;102` → `118;118;118`).

## Discrepancies / gaps

- `FooterDataProvider` is a Rust type rather than a TypeScript structural
  interface; tests inject the same values through its setters and a git
  fixture. No production fallback differs.
- `Theme::fg` takes `ThemeColor::Dim` instead of the string `"dim"`; rendered
  ANSI output matches the TS theme.


Callable-status prerequisite (2026-10-24): extensionStatusLines calls the Result-bearing provider at the same frozen :244 read point. render_checked propagates callback/context errors; the ExtensionUiComponent adapter routes otherwise-unobserved render failure to the existing uncaught authority. Existing text fixtures only wrap Text; no layout/format change. [Contract](../../specs/extension-status.md).

## Whole-module re-pin audit (2026-10-25)

All exports/helpers above were compared to unmodified `4f9e6f8a4c0065d81b10e7177b28d5082f0bc30d`, including lifecycle selection/counting, current/override session stats and pwd, home formatting, model/effort/provider, width clipping, callable status failures, subscriptions/disposal and registration.

The frozen `setBackgroundCompactionStatus` and `registerBackgroundCompactionStatus` are now ported: start sets `background-compaction` to `compacting context`, end/shutdown/startup clear it; every update requests render before startup installs its footer. `background_compaction_status_lifecycle_matches_frozen` compares the exact ordered UI call trace against the actual TS extension; it failed before the implementation and passes after it. Event types/dispatch/emission come from parent commits 78a227f9d/60589c908, merged through 1a02ec893, not a lane-specific event API.

Proof: 13 behavioral tests including lifecycle source oracle and callback failure; original six-case full-render matrix; `footer_render_keeps_raw_session_and_selected_agent_text` compares complete rendered lines carrying high/low unmatched units. Current ledger: [bundled-ext-b](../bundled-ext-b-proof.md).

Gap: pathological inputs, OS/runtime faults, numeric extremes and platform-specific path semantics follow the approved parity bar. No live TUI deployment is claimed.

## Re-pin `258073c32` pull requests, reply speed, and stats layout

| Pinned source | Rust item | Behavioral proof |
|---|---|---|
| `index.ts::formatStats` | `format_stats`, `SessionUsage` | Input/output token totals are absent; reply speed is placed before cost and hidden for session overrides. `renders_stats_without_cache_or_auto_fields`, `reply_speed_is_shown_for_this_runtime_but_not_for_an_overridden_session` |
| `index.ts::formatStatsLine` | `format_right_side`, `format_stats_line` | Provider prefix is removed before left-side truncation. `drops_provider_prefix_before_truncating_the_left_stats_line` |
| `index.ts::formatPwdLine` | `format_pwd_line`, `format_pull_request` | Pull request appears between branch and session name; no branch, `detached`, and session override hide it. `shows_pull_request_between_branch_and_session_name`, `hides_pull_request_without_a_branch_or_on_detached_head`, `hides_pull_request_for_session_override` |
| `pull-request.ts::parsePullRequest` | `pull_request::parse_pull_request` | Safe integer counts, allowed state, exact GitHub host/path, and matching URL number. `pull_request::tests` |
| `pull-request.ts::formatPullRequest` | `pull_request::format_pull_request` | OSC 8 link and state/check colors with only nonzero groups. `shows_pull_request_between_branch_and_session_name` |
| `pull-request-status.ts::PullRequestStatus` | `pull_request_status::PullRequestStatus` | Five-minute polling, changed-display notifications, branch clearing, stale-read rejection, error retention, and disposal. `pull_request_status::tests` |
| `pull-request-status.ts::readPullRequestFromGitHub` | `GithubCliPullRequestReader`, `run_github_cli` | Exact `github pr branch <branch> --json` argv and cwd, 10-second timeout, and 1 MiB output cap. `github_reader_*` tests use a temporary fake executable. |
| `reply-speed.ts::ReplySpeed` | `reply_speed::ReplySpeed`, `register_reply_speed` | Speed begins at first assistant update, excludes failed/aborted/zero-duration/zero-output replies, and requests redraw only on a new value. `reply_speed::tests`; extension event registration test |
| `index.ts::sessionUsage` cache | `SessionUsageCache`, `usage_since_leaf` | Cost stays current after appends and branch moves; cached and fresh renders match when replies append without an intermediate frame; 100 renders remain below the pinned 100 ms bound on the large-session fixture. `cached_cost_matches_a_fresh_render_without_intermediate_frames`, `cached_cost_tracks_appends_and_branch_moves_in_a_large_session` |

VERIFIED (pinned source diff): `index.ts` removes input/output token totals and adds reply speed, pull-request rendering, the provider-prefix retry, and incremental session-cost caching. Rust behavioral tests cover these changes; the GitHub CLI boundary uses a temporary fake executable. UNVERIFIED-host: frozen TypeScript tests for rendering and the CLI contract require Node 26.11.1; this host has Node 26.13.0. INFERRED (AGENTS.md lighter-proof rule): these rows change no persistence, IPC, or provider-wire format, so source audit plus targeted native behavior tests closes them. No live GitHub call is claimed.

## Re-pin `81bc05660`: active selected-agent order

**VERIFIED:** Frozen source commit `81bc05660` filters `listAgents()` to active lifecycle states before `findIndex` for an unpinned selected agent. A pinned `slot.index` remains unchanged. Its regression completes First, selects Second through active slot 1, and expects `selected #1 Second waiting for input`.

**VERIFIED:** Rust filters `MultiAgentStore::list_agents()` with `is_active_lifecycle` before finding the selected ID. `default_footer_factory_numbers_unpinned_agents_by_active_order` passes 1/1 and renders `selected #1 Second waiting for input` after First completes. Strict all-targets Clippy passes for `pi-coding-agent-extensions` and `pi-coding-agent`; `cargo check -p pi-coding-agent --all-targets` passes.

## Re-pin 293fea626 (de7b1bf1a, 15b416232, 4f6811594)
- Session start clears compaction status, starts RPC PR publisher only in RPC mode and skips installing a TUI footer; shutdown stops it. See [RPC PR status](pull-request-rpc-status.md).
- `register_reply_speed` subscribes to model_request_start; `ReplySpeed::record_request_start` overwrites the timestamp. `measures_provider_wall_time_and_retains_the_last_speed_on_failure` and footer event tests cover 84 tokens over 2 seconds including hidden reasoning.
- `background_compaction_status_lifecycle_matches_frozen` now dispatches every registered handler in the frozen oracle.

Delta audit 2026-11-29: the footer redraws when agent lifecycle counts change (c22a79b33) and session_tree resets the cost cache (2f11e3bf6; module-global epoch mirrors the frozen module-level WeakMap). Proof: `footer_redraws_when_agent_counts_change`, `footer_cost_recounts_every_entry_after_tree_navigation`.

Bug hunt 2026-11-29: a branch change during a read no longer queues an extra read. Like frozen `refresh()`, only the finishing read retries when the branch differs. Proof: `returning_to_the_read_branch_during_a_read_does_not_queue_another_read`.
