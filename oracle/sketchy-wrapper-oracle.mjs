import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
const reference = resolve(root, "target/sketchy-reference");
const frozen = process.env.PI_TS_SOURCE ?? "/home/osso/.worktrees/pi-rust-source-57306b4d8";
const output = resolve(process.argv[2]);
const sessionId = "sketchy-parity";
const stateHome = join(output, "state");
const artifact = join(stateHome, "pi/sketchy", `${sessionId}.html`);
const cases = JSON.parse(await readFile(join(root, "oracle/fixtures/sketchy-cases.json"), "utf8"));
const sha256 = (value) => createHash("sha256").update(value).digest("hex");

async function loadInstalledWrapper() {
  const installed = await readFile(join(reference, "sketchy-installed.ts"), "utf8");
  assert.equal(sha256(installed), "843aef44635c5480d4afab4241bfae04f47fa6589e72ff899281193f9f3c9f01");
  const require = createRequire(join(frozen, "package.json"));
  const typebox = pathToFileURL(require.resolve("typebox")).href;
  // Preserve the installed engine path in the comparison mount. Outside that
  // mount, relocate it for the standalone oracle. Always resolve TypeBox locally.
  const engine = process.env.SKETCHY_TEST_MOUNT === "1"
    ? "/home/osso/Repos/sketchy"
    : join(reference, "engine");
  const relocated = installed
    .replaceAll("/home/osso/Repos/sketchy", engine)
    .replace('from "typebox"', `from "${typebox}"`);
  const wrapper = join(output, "sketchy-wrapper.ts");
  await writeFile(wrapper, relocated);
  return (await import(pathToFileURL(wrapper).href)).default;
}

function fakeApi() {
  const tools = new Map();
  const commands = new Map();
  const events = new Map();
  const browserCalls = [];
  const notifications = [];
  const context = {
    sessionManager: { getSessionId: () => sessionId },
    ui: { notify: (text, level) => notifications.push({ text, level }) },
  };
  const pi = {
    registerTool: (tool) => tools.set(tool.name, tool),
    registerCommand: (name, command) => commands.set(name, command),
    on: (event, handler) => events.set(event, handler),
    exec: async (command, args, options) => {
      browserCalls.push({ command, args, timeout: options.timeout });
      return { code: 0, stdout: "", stderr: "" };
    },
  };
  return { pi, tools, commands, events, browserCalls, notifications, context };
}

async function invoke(api, name, params) {
  const tool = api.tools.get(name);
  assert(tool, name);
  try {
    return await tool.execute("call", params, undefined, undefined, api.context);
  } catch (error) {
    assert(error instanceof Error);
    return { error: error.message };
  }
}

async function fetchViewer(url) {
  const response = await fetch(url, { signal: AbortSignal.timeout(5000) });
  return {
    status: response.status,
    contentType: response.headers.get("content-type"),
    cacheControl: response.headers.get("cache-control"),
    csp: response.headers.get("content-security-policy"),
    html: await response.text(),
  };
}

async function captureArtifact(name, url) {
  const html = await readFile(artifact, "utf8");
  await writeFile(join(output, `${name}.html`), html);
  const viewer = await fetchViewer(url);
  const token = new URL(url).searchParams.get("token");
  const snippet = `<script>(function(){var es=new EventSource("/events?token=${token}");es.onmessage=function(e){if(e.data==="reload")location.reload();};})();</script>`;
  // Compare live HTML with the exact on-disk artifact plus the injected script.
  assert.equal(viewer.html, html.replace("</body>", `${snippet}</body>`));
  const { html: _html, ...headers } = viewer;
  return { sha256: sha256(html), ...headers };
}

async function subscribeViewer(url) {
  const endpoint = new URL(url);
  endpoint.pathname = "/events";
  const response = await fetch(endpoint, { signal: AbortSignal.timeout(5000) });
  assert.equal(response.status, 200);
  assert.equal(response.headers.get("content-type"), "text/event-stream");
  assert(response.body);
  return response.body.getReader();
}

async function readEvent(reader) {
  const { value, done } = await reader.read();
  assert.equal(done, false);
  return new TextDecoder().decode(value);
}

async function renderAndCapture(api, name, tool, params, url) {
  const result = await invoke(api, tool, params);
  assert(result.details, JSON.stringify(result));
  const view = await captureArtifact(name, url ?? result.details.url);
  return { result, view };
}

async function exerciseViewer(api, transcript, url) {
  const reader = await subscribeViewer(url);
  try {
    transcript.connected = await readEvent(reader);
    transcript.edit = await renderAndCapture(api, "edit", "edit_sketch", { changes: cases.edit }, url);
    transcript.reload = await readEvent(reader);
    transcript.badEdit = await invoke(api, "edit_sketch", { changes: cases.badEdit });
    transcript.unchanged = await captureArtifact("unchanged", url);
    transcript.nextEdit = await renderAndCapture(api, "next-edit", "edit_sketch", { changes: cases.nextEdit }, url);
    transcript.nextReload = await readEvent(reader);
    transcript.circuit = await renderAndCapture(api, "circuit", "sketch", { scene: cases.circuit }, url);
    transcript.circuitReload = await readEvent(reader);
    await api.commands.get("sketchy").handler("", api.context);
  } finally {
    await reader.cancel();
  }
}

async function runScenarios(api) {
  const transcript = {};
  await api.commands.get("sketchy").handler("", api.context);
  transcript.editBeforeSketch = await invoke(api, "edit_sketch", { changes: cases.edit });
  transcript.parts = [];
  for (const query of cases.partQueries) {
    transcript.parts.push(await invoke(api, "sketch_search_parts", { query }));
  }
  transcript.sketch = await renderAndCapture(api, "sketch", "sketch", { scene: cases.scene });
  const url = transcript.sketch.result.details.url;
  const forbidden = await fetchViewer(new URL("/", url));
  transcript.forbidden = { status: forbidden.status, text: forbidden.html };
  await exerciseViewer(api, transcript, url);
  transcript.browserCalls = api.browserCalls;
  transcript.notifications = api.notifications;
  return { transcript, url };
}

await mkdir(output, { recursive: true });
process.env.XDG_STATE_HOME = stateHome;
process.env.SKETCHY_EDITOR = "";
const api = fakeApi();
const register = await loadInstalledWrapper();
register(api.pi);
try {
  const { transcript, url } = await runScenarios(api);
  const normalized = JSON.stringify(transcript, null, 2)
    .replaceAll(url, "<VIEWER>")
    .replaceAll(artifact, "<HTML>");
  await writeFile(join(output, "transcript.json"), `${normalized}\n`);
} finally {
  await api.events.get("session_shutdown")();
}
