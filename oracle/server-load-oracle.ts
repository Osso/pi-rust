import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

type MachineLoad = { cpu: number; memory: number };
type ServerLoadApi = { parseLoad: (value: unknown) => MachineLoad | undefined };
type Request = { id: number; value?: unknown };

async function main(): Promise<void> {
	const sourcePath = process.argv[2];
	if (sourcePath === undefined) throw new Error("server load oracle requires a source module path");
	const api = (await import(pathToFileURL(sourcePath).href)) as ServerLoadApi;
	const input = createInterface({ input: process.stdin });
	input.on("line", (line) => {
		const request = JSON.parse(line) as Request;
		const load = api.parseLoad(request.value);
		process.stdout.write(`${JSON.stringify({ id: request.id, load: load ?? null })}\n`);
	});
}

void main().catch((error: unknown) => {
	process.stderr.write(`server load oracle failed: ${error instanceof Error ? error.message : String(error)}\n`);
	process.exitCode = 1;
});
