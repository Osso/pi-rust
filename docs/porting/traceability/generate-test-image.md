# Test image generator

Source: `packages/ai/scripts/generate-test-image.ts` at `258073c32`; baseline `4f9e6f8a4`. The script draws a 200×200 white PNG with a red circle through Node `canvas`, writes `packages/ai/test/data/red-circle.png`, and logs the output path. This row has no Rust mapping.

## Re-pin 258073c32

- VERIFIED: the complete source diff only reorders `dirname` and `join` in the `path` import and adds a final newline. Executable behavior is unchanged.
- VERIFIED: the current `packages/ai/package.json` scripts do not reference this generator; its publish allowlist contains only `dist` and `README.md`.
- GAP: the canvas fixture generator remains unported under the 2026-10-20 waiver carried to `4f9e6f8a4`. That prior approval remains pending user review for this pin; it is not current-pin parity evidence.
- No live script run: it writes a generated fixture into the source tree. No source or generated fixture was changed.
