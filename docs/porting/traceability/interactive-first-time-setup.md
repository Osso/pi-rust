# components/first-time-setup.ts

Source: `coding-agent/src/modes/interactive/components/first-time-setup.ts`
Rust: `crates/pi-coding-agent-ui/src/modes/interactive/components/first_time_setup.rs`

Tests: `interactive_components_c.rs::first_time_setup_*`, differential cases in `differential_interactive_components.rs::interactive_leaf_helpers_match_the_pinned_typescript_source` / `firstTimeSetup`.

| Symbol / branch | Rust item | Proof |
|---|---|---|
| `FirstTimeSetupComponent` | `FirstTimeSetupComponent` | behavioral + differential |
| `FirstTimeSetupOptions` | `FirstTimeSetupOptions` | differential |
| `FirstTimeSetupResult` | `FirstTimeSetupResult` | differential submitted payloads |
| initial theme index (`Math.max(0, findIndex)`) | `position().unwrap_or(0)` | differential both detected themes |
| theme step -> analytics step on confirm | `SetupStep` | walkthrough test |
| `onThemePreview` on changed selection | `move_selection` | walkthrough + differential |
| analytics selection clamped | `move_selection` | differential `j` |
| cancel -> `onCancel` | `Component::handle_input` | cancel test |
| logo/welcome/hints | `Text` children | differential |

## Gaps

- No user-visible gaps found for realistic inputs. TypeScript uses `piConfig.name || "pi"`; Rust reads the same `package.json` setting and uses the same `pi` default. `

## Discrepancies

None found across the 258073c32 pin; no Rust behavior change is required.

## Q18 native UTF-16

Render/input, style composition and hint joins retain `JsString`; no internal encoding. Behavioral cases in `raw_error_consumer_components` cover unmatched input then selection; trust also retains unmatched path units in summary. This slice ran the first-time-setup native and frozen differential cases; it did not rerun the separate raw-error consumer cases. Trust construction propagates path failures with `Result`, rather than dropping them.

## Re-pin 258073c32

The whole-module audit found no user-visible source delta that requires a Rust change. The theme selection, detected-theme fallback, preview-on-change callback, transition to analytics, final result, cancellation, labels and hints match. The app name uses `piConfig.name` when nonempty and falls back to `pi` in both implementations.

Current proof: `interactive_leaf_helpers_match_the_pinned_typescript_source` 1/1, including the two `firstTimeSetup` frozen render/input cases; `first_time_setup_walks_theme_then_analytics` and `first_time_setup_cancel_skips` pass 2/2. Source inventory passes with 846 rows, done 530 / gap 23 / partial 10 / todo 283.
