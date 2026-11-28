import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

type OwnedSession = { sessionId: string; cwd: string };
type RestoreApi = {
	readOwnedSessions(): OwnedSession[];
	rememberOwnedSession(session: OwnedSession): void;
	forgetOwnedSession(sessionId: string): void;
};

async function main() {
	const api = (await import(pathToFileURL(process.argv[2]).href)) as RestoreApi;
	for await (const line of createInterface({ input: process.stdin })) {
		const request = JSON.parse(line);
		const errors: string[] = [];
		const original = console.error;
		try {
			console.error = (message) => errors.push(String(message));
			if (request.op === "remember") api.rememberOwnedSession(request.session);
			if (request.op === "forget") api.forgetOwnedSession(request.sessionId);
			process.stdout.write(`${JSON.stringify({ sessions: api.readOwnedSessions(), errors })}\n`);
		} finally {
			console.error = original;
		}
	}
}

void main().catch((error) => {
	console.error(error);
	process.exitCode = 1;
});
