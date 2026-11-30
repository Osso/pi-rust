# components/armin.ts

Source: `coding-agent/src/modes/interactive/components/armin.ts`
Rust: `crates/pi-coding-agent-ui/src/modes/interactive/components/armin.rs`

Tests: `interactive_components_c.rs::armin_animates_and_renders_message`.

| Symbol / branch | Rust item | Proof |
|---|---|---|
| XBM bit decode (31x36, LSB first) | `get_pixel`/`get_char`/`build_final_grid` | final-grid render assertion |
| `ArminComponent` | `ArminComponent` | behavioral |
| random effect selection | `random_index(EFFECTS)` | effect-name assertion |
| typewriter / scanline / fade / crt / glitch / dissolve | `EffectState` arms | convergence test |
| rain | `EffectState::Rain` | discrepancy test |
| 30 fps / 60 fps for glitch | `interval` | poll loop |
| render: 1-cell padding, clipped rows, accent color, `ARMIN SAYS HI` | `Component::render` | behavioral |
| cache keyed by width + grid version | `cached_width`/`cached_version` | render path |
| `dispose` stops the timer | `dispose` | behavioral |

## Gaps

- `setInterval` is exposed as `poll(now)`/`next_deadline`; a delayed due poll advances one
  callback tick and render, matching the source timer without a random-effect differential.

## Discrepancies

- `rain` never settles columns 0 and 30 because the source only settles a column when it
  finds a non-space target row; those columns are all background, so `allSettled` stays
  false and the animation never stops. The port preserves this behaviour and the test
  asserts it instead of fixing it.

## Q18 native UTF-16

Animation grids/images and render caches now use native `JsString`. Native composition retains units until terminal output. Cache/invalidation regression in `raw_error_consumer_components::animation_leaf_caches_native_render_output` was not rerun in this slice.

## Re-pin 258073c32

The source timer uses one `setInterval` callback per firing. Rust previously consumed every elapsed deadline inside one `poll`, which caused one late poll to advance several frames and request several renders. Rust now advances one effect step, updates the display, requests one render, and schedules the next interval once per due poll. The rain effect's source behavior remains unchanged.

Current proof: `armin_advances_once_per_due_poll_after_a_delay` and `armin_animates_and_renders_message` pass 2/2. The delayed test advances the clock by three seconds and asserts one render request and one frame interval of deadline progress. Source inventory passes with 846 rows, done 532 / gap 23 / partial 10 / todo 281.

Bug hunt 2026-11-30: `InteractiveMode::poll_timers` drives retained Armin effects and honors their 30/60fps deadlines even when idle (the frozen non-settling rain behavior remains); `armin_animation_changes_the_rendered_art_from_mode_timer` covers visible animation and redraw.
