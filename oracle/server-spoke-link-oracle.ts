import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

type SpokeLinkApi = {
	reconnectDelay: (attempt: number, random: () => number) => number;
};

type Request = { id: number; attempts: number[]; randomValue: number };

async function main(): Promise<void> {
	const sourcePath = process.argv[2];
	if (sourcePath === undefined) throw new Error("server spoke-link oracle requires a source module path");
	const api = (await import(pathToFileURL(sourcePath).href)) as SpokeLinkApi;
	const input = createInterface({ input: process.stdin });
	input.on("line", (line) => {
		const request = JSON.parse(line) as Request;
		const delays = request.attempts.map((attempt) => api.reconnectDelay(attempt, () => request.randomValue));
		process.stdout.write(`${JSON.stringify({ id: request.id, delays })}\n`);
	});
}

void main().catch((error: unknown) => {
	process.stderr.write(`server spoke-link oracle failed: ${error instanceof Error ? error.message : String(error)}\n`);
	process.exitCode = 1;
});
