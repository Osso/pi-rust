import { join } from "node:path";
import { pathToFileURL } from "node:url";

const core = process.argv[2];
const input = process.env.PI_EDIT_EXPORT_INPUT;
const output = process.env.PI_EDIT_EXPORT_OUTPUT;
if (!input || !output) throw new Error("Expected input session and output HTML paths");
const load = (path: string) => import(pathToFileURL(join(core, path)).href);
const { SessionManager } = await load("session-manager.ts");
const { exportSessionToHtml } = await load("export-html/index.ts");
const { createToolHtmlRenderer } = await load("export-html/tool-renderer.ts");
const { createEditToolDefinition } = await load("tools/edit.ts");
const themes = await load("../modes/interactive/theme/theme.ts");
themes.initTheme("dark");
const session = SessionManager.openReadOnly(input);
const cwd = session.getCwd();
const edit = createEditToolDefinition(cwd);
const toolRenderer = createToolHtmlRenderer({
	getToolDefinition: (name: string) => name === "custom-edit" ? edit : undefined,
	theme: themes.theme,
	cwd,
});
await exportSessionToHtml(session, undefined, { outputPath: output, toolRenderer });
