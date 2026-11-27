import childProcess from "node:child_process";
import { syncBuiltinESMExports } from "node:module";
import { dirname, join } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

const sourceRoot = process.argv[2];
if (!sourceRoot) throw new Error("coding-agent source root required");
let operation = "";
let observed: string | undefined;
const savedSpawn = childProcess.spawnSync;
childProcess.spawnSync = ((program: string, args: string[]) => {
	if (program === "gh")
		return { status: 0, stdout: Buffer.alloc(0), stderr: Buffer.alloc(0) };
	if (program === "wslpath") {
		observed = args[1];
		return { status: 0, stdout: Buffer.alloc(0), stderr: Buffer.alloc(0) };
	}
	if (operation === "image" && program === "wl-paste")
		return {
			status: 0,
			stdout: Buffer.from(
				args[0] === "--list-types" ? "image/png\n" : "clipboard-image-bytes",
			),
			stderr: Buffer.alloc(0),
		};
	return { status: 1, stdout: Buffer.alloc(0), stderr: Buffer.alloc(0) };
}) as typeof childProcess.spawnSync;
syncBuiltinESMExports();
const { InteractiveMode } = await import(
	pathToFileURL(`${sourceRoot}/modes/interactive/interactive-mode.ts`).href
);
const { readClipboardImage } = await import(
	pathToFileURL(`${sourceRoot}/utils/clipboard-image.ts`).href
);
const { shareSessionAsGist } = await import(
	pathToFileURL(`${sourceRoot}/modes/interactive/share-gist.ts`).href
);
const { initTheme, loadThemeFromPath, setRegisteredThemes } = await import(
	pathToFileURL(`${sourceRoot}/modes/interactive/theme/theme.ts`).href
);
const fs = await import("node:fs");
for await (const line of createInterface({ input: process.stdin })) {
	try {
		const request = JSON.parse(line) as {
			operation: string;
			env: Record<string, string>;
		};
		operation = request.operation;
		observed = undefined;
		for (const key of ["TMPDIR", "TMP", "TEMP"]) delete process.env[key];
		Object.assign(process.env, request.env);
		if (operation === "powershell")
			await readClipboardImage({
				platform: "linux",
				env: { WAYLAND_DISPLAY: "fixture", WSL_DISTRO_NAME: "fixture" },
			});
		else if (operation === "image" || operation === "image-text") {
			process.env.WAYLAND_DISPLAY = "fixture";
			const receiver = Object.assign(Object.create(InteractiveMode.prototype), {
				editor: {
					insertTextAtCursor: (path: string) => {
						observed = path;
					},
				},
				clipboardTempFiles: { track() {} },
				ui: { requestRender() {} },
			});
			await InteractiveMode.prototype.handleClipboardImagePaste.call(receiver);
		} else {
			setRegisteredThemes([
				loadThemeFromPath(join(sourceRoot, "modes/interactive/theme/dark.json"), "256color"),
			]);
			initTheme("dark", false);
			const session = {
				exportToHtml: async (path: string) => {
					observed = path;
					throw new Error("path probe completed");
				},
			};
			await shareSessionAsGist({
				session,
				ui: {
					requestComponentRender() {},
					requestRender() {},
					setFocus() {},
				},
				editor: {},
				editorContainer: { clear() {}, addChild() {} },
				showStatus() {},
				showError() {},
			});
		}
		if (operation === "image-text") {
			console.log(
				JSON.stringify({
					ok: true,
					output: { unchanged: observed === undefined },
				}),
			);
			continue;
		}
		if (observed === undefined)
			throw new Error("actual source did not reach temp path consumer");
		const root = dirname(observed);
		if (operation === "image") fs.unlinkSync(observed);
		console.log(JSON.stringify({ ok: true, output: { root } }));
	} catch (error) {
		console.log(JSON.stringify({ ok: false, error: String(error) }));
	}
}
childProcess.spawnSync = savedSpawn;
syncBuiltinESMExports();
