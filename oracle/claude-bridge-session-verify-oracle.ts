import readline from "node:readline";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

type Request = { id: number; path: string; sessionId: string; recordCount: number };
type VerifyApi = { verifyWrittenSession(path: string, sessionId: string, recordCount: number): string[] };

async function main(): Promise<void> {
	const moduleDir = process.argv[2];
	if (!moduleDir) throw new Error("Usage: claude-bridge-session-verify-oracle.ts <bridge-src-dir>");
	const api = (await import(pathToFileURL(join(moduleDir, "session-verify.ts")).href)) as VerifyApi;
	const input = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
	for await (const line of input) {
		const request = JSON.parse(line) as Request;
		try {
			const result = api.verifyWrittenSession(request.path, request.sessionId, request.recordCount);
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
