import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

type ServerDaemonApi = {
	defaultHubCommand: (hub: string) => string[];
};

type Request = { id: number; hub: string };

async function main(): Promise<void> {
	const sourcePath = process.argv[2];
	if (sourcePath === undefined) throw new Error("server daemon oracle requires a source module path");
	const api = (await import(pathToFileURL(sourcePath).href)) as ServerDaemonApi;
	const input = createInterface({ input: process.stdin });
	input.on("line", (line) => {
		const request = JSON.parse(line) as Request;
		process.stdout.write(`${JSON.stringify({ id: request.id, command: api.defaultHubCommand(request.hub) })}\n`);
	});
}

void main().catch((error: unknown) => {
	process.stderr.write(`server daemon oracle failed: ${error instanceof Error ? error.message : String(error)}\n`);
	process.exitCode = 1;
});
