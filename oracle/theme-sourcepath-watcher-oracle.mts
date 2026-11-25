import { createInterface } from "node:readline";
import { writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const sourceModule = process.argv[2];
if (!sourceModule) throw new Error("theme source module path is required");
const api = await import(pathToFileURL(sourceModule).href);
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

for await (const line of createInterface({ input: process.stdin })) {
	const request = JSON.parse(line);
	try {
		for (const [file, value] of Object.entries(request.setup)) {
			writeFileSync(file, JSON.stringify(value));
		}

		api.stopThemeWatcher();
		api.setRegisteredThemes([api.loadThemeFromPath(request.sourcePath)]);
		const callbacks: string[] = [];
		api.onThemeChange(() => callbacks.push(api.theme.getFgAnsi("accent")));
		api.setTheme("watch", true);

		const snapshot = () => ({
			callbacks: [...callbacks],
			name: api.theme.name,
			accent: api.theme.getFgAnsi("accent"),
			registered: api.getThemeByName("watch")?.getFgAnsi("accent"),
		});
		const output = [snapshot()];

		writeFileSync(request.sourcePath, JSON.stringify(request.sourceUpdate));
		await sleep(350);
		output.push(snapshot());

		writeFileSync(request.namedPath, JSON.stringify(request.namedUpdate));
		await sleep(350);
		output.push(snapshot());

		api.stopThemeWatcher();
		console.log(JSON.stringify({ id: request.id, ok: true, output }));
	} catch (error) {
		api.stopThemeWatcher();
		console.log(JSON.stringify({ id: request.id, ok: false, error: String(error) }));
	}
}
