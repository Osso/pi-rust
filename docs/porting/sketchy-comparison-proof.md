# Native Sketchy installed-wrapper comparison

Verified 2026-12-03. This is an external installed-extension comparison, not a module in the common Pi TypeScript source pin.

## Reference identity

| Input | Identity |
| --- | --- |
| Installed wrapper | `target/sketchy-reference/sketchy-installed.ts`, SHA-256 `843aef44635c5480d4afab4241bfae04f47fa6589e72ff899281193f9f3c9f01` |
| Engine | `@ddkbs/sketchy` 0.2.0, `target/sketchy-reference/engine`, git commit `c2fe8d53d0fbed92aa30be6585a18d3d8655b852` |
| Engine dependency lock | npm lockfile version 3, SHA-256 `6ec71cdfa65f42c2e24b3e8f048d53d3c4928c07d54a943c55696f5756d0ac33` |
| Runtime/build tools | Node v26.13.0, npm 12.2.2, TypeScript 7.0.2, Vite 8.3.5, vite-plugin-singlefile 2.3.4 |
| Catalog/layout tools | @wokwi/elements 1.9.2, sql.js 1.15.2, elkjs 0.12.1, happy-dom and @happy-dom/global-registrator 21.0.4 |
| Wrapper schema dependency | TypeBox 1.1.38 from the common Pi pin `57306b4d8442e673e1ec8020da9bf534002983ef` |

Prepared the clean engine tree in the local development checkout, not on the installed host. From `target/sketchy-reference/engine`:

```sh
npm ci --ignore-scripts --no-audit --no-fund --fetch-retries=0 --fetch-timeout=12000
npm run build:parts
npm run build:server
npm run build:viewer
```

Each command passed. The catalog contains 50 parts. The build generates `dist/`, `build/parts.json` (SHA-256 `170f56dd11bc94018089f1d1ec54a87bbf9b683104d5b9acefc76d51e7a514e8`) and `build/standalone.html` (SHA-256 `ea065b04787ec164eb3308905c8af074d69bb68a8a1cb797237a734194f003a1`). The engine's tracked tree remains clean. No raster, publish, install lifecycle, or other optional build scripts ran.

## Reproduce

```sh
cargo test -p pi-coding-agent --test sketchy_parity compare_installed -- --ignored --exact
```

The dedicated test requires the local inputs above, Node, curl, Python 3, and bubblewrap. The mandatory repository test runner supplies isolated network and private temporary state. An inner mount provides the same read-only engine at the wrapper's literal `/home/osso/Repos/sketchy` path in each process; the real home is not changed. The wrapper oracle resolves its TypeBox import from the common pin but executes the installed code without other changes in the comparison mount. The native test exercises real user-extension discovery via a temporary `agent/extensions/sketchy/index.ts` containing the installed source, then invokes the registered tools, command, and shutdown handler. Node's `pi.exec` fake records the browser call; the native fake is an executable named `browser-cli` on a private PATH. Neither opens a real tab. URL, output-file path, and native generated session ID are normalized for result comparisons; exported file bytes are not normalized.

## Results

The targeted test passed at `163a76e3d` (1 test passed, 1 child-only test filtered out). It ran the child test and the independent TypeScript oracle successfully. The oracle transcript was also identical across two relocated standalone runs and one run with the literal engine mount.

| Observable contract | Proof |
| --- | --- |
| Discovery and tools | Normal manifestless extension discovery; `sketch`, `edit_sketch`, `sketch_search_parts`, and `/sketchy` execute. All fixture tool content and details equal the TypeScript results. |
| Sketch and edit | A grouped three-node graph, two edges, and two navigation steps; edit adds a cache and dashed edge; bad removal fails and leaves the exact artifact unchanged; a subsequent edit retains the earlier valid scene and removes the cache. |
| Parts | Exact LED pin/variant and Arduino Uno pin/signal details; OLED keyword and ordered multiple-board search; explicit miss. A separate circuit uses Arduino pin aliases and the green LED SVG variant. |
| HTML | Exact standalone bytes for four renders, and edit artifact unchanged on failure; live GET returns exactly that HTML plus the expected token-bearing reload script. |
| Viewer and browser boundary | HTTP 200, content type, cache-control and CSP equal; missing token gets 403 and `Forbidden`; SSE sends the initial connection event and three reload events; fake browser receives exactly two open argument vectors (initial open and explicit `/sketchy`); command notifications equal. |

Independent oracle standalone SHA-256 values (the native test compares the complete bytes):

| Artifact | SHA-256 |
| --- | --- |
| Initial graph | `0501e447e74499a6a67d702f56833f2fa5a415e5d2be4f087596b44c7a3b7a17` |
| Edit and failed-edit unchanged | `aad5a24b05f61a92fdf9bcbd29b87126feebc4711fe6f5759e7727d43c639556` |
| Follow-up edit | `20dc622f49870b9b5de936af9c925c7d12327dd36690c53c90a053c9cff7fd8d` |
| Circuit | `02f1b3b4faca66fd6631fc786fa3e76c351c826c4033990e84eed929711e2f4a` |

Limits: the custom fixture suite does not exhaust the compact language, figures, scene-error shapes, editor links, browser-cli failure/timeout paths, or shutdown during an active render. It proves the server/reload protocol, not browser rendering, visual quality, browser automation, or deployment on aso. It does not claim a new Rust implementation of the external engine's algorithms.
