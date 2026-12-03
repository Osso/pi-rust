// The installed Sketchy engine is the sole renderer and parser. Requests are
// JSON data; module paths come from the Rust-owned installation root.
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { createInterface } from "node:readline";

const root = process.argv[2];
const editorSetting = process.argv[3];
const load = (module) => import(pathToFileURL(join(root, "dist", module)).href);
let modulesPromise;
let partsPromise;
let templatePromise;

async function modules() {
  return (modulesPromise ??= Promise.all([
    load("figures/index.js"),
    load("layout/index.js"),
    load("layout/links.js"),
    load("parts/index.js"),
    load("scene/builder.js"),
    load("scene/compact.js"),
    load("scene/fill.js"),
    load("scene/patch.js"),
    load("standalone.js"),
  ]).then(([
    { figureIssues }, { layoutScene, previousLayout }, { parseEditor },
    { PartIndex }, { SceneBuilder }, { parseCompact }, { fillScene },
    { applyPatch }, { embedScene },
  ]) => ({
    figureIssues, layoutScene, previousLayout, parseEditor, PartIndex,
    SceneBuilder, parseCompact, fillScene, applyPatch, embedScene,
  })));
}

const getParts = ({ PartIndex }) => (partsPromise ??= PartIndex.load());
const getTemplate = () => (templatePromise ??= readFile(join(root, "build", "standalone.html"), "utf8"));
const errorResponse = (error, layout) => ({
  status: "error",
  message: error instanceof Error ? error.message : String(error),
  layout,
});

function summarizeScene(scene) {
  const counts = [
    [scene.nodes.length, "node"], [scene.edges.length, "edge"],
    [scene.groups.length, "group"], [scene.parts.length, "part"],
    [scene.wires.length, "wire"], [scene.labels.length, "label"],
    [scene.images.length, "image"], [scene.figures.length, "figure"],
    [scene.steps.length, "step"],
  ];
  return counts.filter(([count]) => count > 0)
    .map(([count, name]) => `${count} ${name}${count === 1 ? "" : "s"}`).join(", ");
}

async function render(scene, previous, engine) {
  const parts = await getParts(engine);
  const builder = new engine.SceneBuilder(parts);
  await engine.fillScene(builder, scene);
  if (builder.isEmpty()) {
    throw new Error("The scene is empty. Add nodes, parts, or figures first.");
  }
  const laidOut = await engine.layoutScene(builder.scene, parts, {
    editor: engine.parseEditor(editorSetting), previous: previous ?? undefined,
  });
  const layout = engine.previousLayout(laidOut);
  try {
    const html = engine.embedScene(await getTemplate(), laidOut);
    const { title, steps, figures } = builder.scene;
    return { status: "ok", result: {
      scene, layout, html, title, steps: steps.length,
      summary: summarizeScene(builder.scene),
      issues: engine.figureIssues(figures, steps).slice(0, 6),
    } };
  } catch (error) {
    // The reference advances layout before reading the template; the scene
    // does not advance until publishing succeeds.
    return errorResponse(error, layout);
  }
}

function search(parts, query) {
  const q = query.trim();
  const detail = parts.detail(q);
  if (detail) {
    const pins = detail.pinList.map((p) => p.signals.length
      ? `${p.name} (${p.signals.join(", ")})` : p.name).join(", ");
    const variants = detail.variants.length ? `\nVariants: ${detail.variants.join(", ")}` : "";
    return {
      text: `${detail.title} [${detail.type}], ${detail.category}\nPins: ${pins || "none"}${variants}`,
      details: { type: detail.type },
    };
  }
  const found = parts.search(q);
  return {
    text: found.length === 0 ? `No parts match "${q}". Draw it as a box instead.`
      : found.map((p) => `${p.type} — ${p.title} (${p.category}, ${p.pins} pins)`).join("\n"),
    details: { count: found.length },
  };
}

async function handle(request) {
  if (request.action === "describe") {
    const { COMPACT_INSTRUCTIONS, COMPACT_SYNTAX, EDIT_SYNTAX } = await load("patterns.js");
    return { status: "ok", result: { COMPACT_INSTRUCTIONS, COMPACT_SYNTAX, EDIT_SYNTAX } };
  }
  const engine = await modules();
  switch (request.action) {
    case "render":
      return render(engine.parseCompact(request.source), request.previous_layout, engine);
    case "patch":
      return render(engine.applyPatch(request.previous_scene, request.changes), request.previous_layout, engine);
    case "search":
      return { status: "ok", result: search(await getParts(engine), request.query) };
    default:
      throw new Error("Unknown Sketchy engine operation");
  }
}

for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
  let response;
  try {
    response = await handle(JSON.parse(line));
  } catch (error) {
    response = errorResponse(error);
  }
  // One complete JSON value per response. Backpressure is shared with Rust's
  // bounded reader; no requests execute concurrently.
  await new Promise((resolve, reject) => {
    process.stdout.write(`${JSON.stringify(response)}\n`, (error) => error ? reject(error) : resolve());
  });
}
