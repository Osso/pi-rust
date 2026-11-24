import readline from "node:readline";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

type Request = {
	id: number;
	messages: unknown[];
	toolNames: [string, string][];
};
type ConvertApi = {
	convertPiMessages(
		messages: unknown[],
		toolNames: Map<string, string>,
	): {
		anthropicMessages: unknown[];
		sanitizedIds: [string, string][];
		dropped: {
			thinking: number;
			abortedTurns: number;
			providers: string[];
			other: [string, number][];
		};
	};
};

async function main(): Promise<void> {
	const moduleDir = process.argv[2];
	if (!moduleDir) throw new Error("Usage: claude-bridge-convert-oracle.ts <bridge-src-dir>");
	const api = (await import(pathToFileURL(join(moduleDir, "convert.ts")).href)) as ConvertApi;
	const input = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
	for await (const line of input) {
		const request = JSON.parse(line) as Request;
		try {
			const { anthropicMessages, sanitizedIds, dropped } = api.convertPiMessages(request.messages, new Map(request.toolNames));
			const result = {
				anthropicMessages,
				sanitizedIds: [...sanitizedIds],
				dropped: {
					thinking: dropped.thinking,
					abortedTurns: dropped.abortedTurns,
					providers: [...dropped.providers],
					other: [...dropped.other],
				},
			};
			process.stdout.write(`${JSON.stringify({ id: request.id, ok: true, result })}\n`);
		} catch (error) {
			process.stdout.write(
				`${JSON.stringify({ id: request.id, ok: false, error: error instanceof Error ? error.message : String(error) })}\n`,
			);
		}
	}
}

void main().catch((error: unknown) => {
	process.stderr.write(`${error instanceof Error ? error.stack : String(error)}\n`);
	process.exitCode = 1;
});
