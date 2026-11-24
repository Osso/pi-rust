import { createRequire } from "node:module";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

const source = process.argv[2];
if (!source) throw new Error("coding-agent source root required");
const require = createRequire(join(source, "../package.json"));
const lockfile = require("proper-lockfile") as typeof import("proper-lockfile");
const { archiveIdleSessionTranscripts } = await import(
	pathToFileURL(`${source}/core/idle-session-archive.ts`).href
);

let release: (() => Promise<void>) | undefined;
for await (const line of createInterface({ input: process.stdin })) {
	try {
		const request = JSON.parse(line);
		let output: unknown;
		if (request.op === "hold") {
			if (release) throw new Error("archive claim already held");
			release = await lockfile.lock(join(request.agentDir, "sessions"));
			output = { held: true };
		} else if (request.op === "release") {
			if (!release) throw new Error("archive claim not held");
			await release();
			release = undefined;
			output = { released: true };
		} else if (request.op === "archive") {
			output = await archiveIdleSessionTranscripts(request.db, {
				agentDir: request.agentDir,
				now: request.now,
			});
		} else {
			throw new Error(`unknown archive lock operation: ${request.op}`);
		}
		process.stdout.write(`${JSON.stringify({ id: request.id, ok: true, output })}\n`);
	} catch (error) {
		const message = error instanceof Error ? error.message : String(error);
		process.stdout.write(`${JSON.stringify({ id: null, ok: false, error: { message } })}\n`);
	}
}
