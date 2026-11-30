# components/daxnuts.ts

Source delta: `4f9e6f8a4..258073c32`, `coding-agent/src/modes/interactive/components/daxnuts.ts`
Rust: `crates/pi-coding-agent-ui/src/modes/interactive/components/daxnuts.rs`

Tests: `interactive_components_c.rs::daxnuts_reveals_image_and_text_over_time`.

| Symbol / branch | Rust item | Proof |
|---|---|---|
| 32x32 RGB hex decode | `parse_image` | rendered image |
| half-block image build (`▄`, fg/bg RGB) | `build_image` | rendered image |
| `DaxnutsComponent` | `DaxnutsComponent` | behavioral |
| 80ms ticks, 25 max | `poll`/`next_deadline` | due-poll count and stop-at-25 assertions, including a delayed callback |
| scanline reveal progress | `revealed_rows` | initial/final render |
| scanline highlight row | render branch | render path |
| text phases (accent/success/muted/dim/mdLink) | render branches | final render assertions |
| centering by visible width | `center` + `strip_terminal_sequences` | final render |
| render cache keyed by width + tick | `cached_*` | render path |
| `dispose` stops the timer | `dispose` | behavioral |

## Timer adapter

The source uses `setInterval`; Rust exposes deterministic `poll(now)` and `next_deadline` instead. One due poll represents one interval callback. The poll previously advanced every overdue interval in one call. It now advances once per call, preserves the 80ms schedule, and stops at tick 25.

## Re-pin 258073c32

The source adds explicit errors for missing top pixels, color channels and image lines. Rust's pixel type is `[u8; 3]`, and the fixed image parser builds all rows and render lines from the constant image data; those missing-slot states are not representable in the normal path, so the bounds checks need no runtime change.

The delayed-poll test waits three seconds after the first deadline, verifies that one `poll` advances one tick, then models subsequent due callbacks individually. It asserts that tick 25 stops the animation and later polls do not advance it.

Proof: `/tmp/pi-rust-repin2/interactive/daxnuts-timer-green.log` (2/2 animation tests) and `/tmp/pi-rust-repin2/interactive/daxnuts-cache-green.log` (1/1 cache test); UI/agent Clippy and `cargo fmt --all -- --check` pass. Source inventory passes with 846 rows, done 528 / gap 23 / partial 10 / todo 285.

## Q18 native UTF-16

Animation grids/images and render caches use native `JsString`. Native composition retains units until terminal output. Cache/invalidation regression `raw_error_consumer_components::animation_leaf_caches_native_render_output` passed 1/1 in `/tmp/pi-rust-repin2/interactive/daxnuts-cache-green.log`.

Bug hunt 2026-11-30: `InteractiveMode::poll_timers` drives retained Daxnuts animations to completion, with idle wakeups at their frame deadlines; `daxnuts_animation_reveals_art_and_text_from_mode_timer` covers terminal image and text reveals.
