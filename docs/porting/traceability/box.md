# components/box.ts traceability

## Q2 frozen revalidation

Pinned box.ts (139 lines) audited whole. Box children/add/remove-first/clear/setBgFn/invalidate/render, sampling `bgFn("test")`, width/child/cache checks and child invalidation map to box.rs. At narrow widths, horizontal padding shrinks to keep child content within the terminal width; `repin_components::box_shrinks_padding_at_narrow_widths` checks widths 1–3 and the visible content. Default padding1/1 and the existing cache/background lifecycle remain covered by native/frozen tests. [Q2 proof](../q2-tui-components-proof.md).


Source: `packages/tui/src/components/box.ts` (139 lines). Rust:
`crates/pi-tui/src/components/box.rs` (`BoxComponent`; `Box` collides with the
Rust prelude type).

Tests: `crates/pi-tui/tests/differential_components.rs::box_render_matches_typescript`.

## Exported symbols

| TypeScript export | Rust item | Tests |
|---|---|---|
| `class Box` | `BoxComponent` | differential |
| `constructor(paddingX = 1, paddingY = 1, bgFn?)` | `BoxComponent::new(padding_x, padding_y, bg_fn)` | differential |
| `children` | `children()` | differential |
| `addChild` / `removeChild` / `clear` | `add_child` / `remove_child` / `clear` | differential (add only) |
| `setBgFn` | `set_bg_fn` | differential background-change case |
| `invalidate` | `Component::invalidate` | not directly asserted |
| `render(width)` | `Component::render` | differential |

## Branches

| TypeScript branch | Rust branch | Tests |
|---|---|---|
| no children → `[]` | early return | differential empty-child case |
| horizontal padding clamps to `min(paddingX, floor((width - 1) / 2))` before child render | `render` | `box_shrinks_padding_at_narrow_widths`, differential |
| no child lines → `[]` | early return | empty-child case |
| cache match on width/child lines/bg sample | `render` compares child output before adding the left margin. The margin is identical for equal widths. | differential repeated render |
| `setBgFn` does not invalidate; sample detects change | `set_bg_fn` + `bg_sample` | differential background-change case |
| background padding vs plain padding | `apply_bg` | differential |
| top/bottom padding lines | `render` | differential |

## Behavioral notes

- The background callback is sampled with `"test"` and the sample participates
  in cache validation, matching the source.
- Differential cases compare plain and background boxes, vertical padding,
  empty children, and a background change after the first render.

## Gaps / exclusions

- `removeChild`/`clear`/`invalidate` are implemented but not directly covered by
  the listed tests.
- JavaScript callers passing negative padding are excluded by the typed API.

## Discrepancies

None found.
