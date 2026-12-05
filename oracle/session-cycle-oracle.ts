import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { writeFinalStdout } from "./final-output.mjs";

async function main(): Promise<void> {
	const { InMemorySessionStorage } = await import(
		pathToFileURL(process.argv[2]!).href
	);
	for await (const line of createInterface({ input: process.stdin })) {
		const input = JSON.parse(line);
		const storage = new InMemorySessionStorage({ entries: input.entries });
		writeFinalStdout(`${JSON.stringify({ pid: process.pid })}\n`);
		await storage.getPathToRoot("a");
		process.exit(0);
	}
}
void main().catch((error: unknown) => {
	console.error(error);
	process.exitCode = 1;
});
