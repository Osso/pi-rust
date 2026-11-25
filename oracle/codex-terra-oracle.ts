import { createInterface } from "node:readline";
import { dirname, resolve } from "node:path";
import { pathToFileURL } from "node:url";

async function main(): Promise<void> {
	const source = process.argv[2];
	if (!source) throw new Error("Codex Terra oracle requires a pinned catalog source");
	const directory = dirname(source);
	const [{ OPENAI_CODEX_MODELS }, { OPENAI_CODEX_GC_MODELS }, { OPENAI_CODEX_TEAM_MODELS }] = await Promise.all([
		import(pathToFileURL(resolve(directory, "openai-codex.models.ts")).href),
		import(pathToFileURL(resolve(directory, "openai-codex-gc.models.ts")).href),
		import(pathToFileURL(resolve(directory, "openai-codex-team.models.ts")).href),
	]);

	const catalogs = [OPENAI_CODEX_MODELS, OPENAI_CODEX_GC_MODELS, OPENAI_CODEX_TEAM_MODELS];
	createInterface({ input: process.stdin }).on("line", () => {
		console.log(JSON.stringify(catalogs.map(catalog => catalog["gpt-6.1-terra"])));
	});
}

void main().catch((error: unknown) => {
	console.error(error);
	process.exitCode = 1;
});
