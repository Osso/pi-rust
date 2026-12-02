import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { selectApprovedModule } from "./approved-delta.mjs";

// Select the unique agent-session entry; server-worker.ts also exists in the archive delta.
const source = pathToFileURL(selectApprovedModule(process.argv[2], "packages/coding-agent/src/core/agent-session.ts"));
const db = await import(new URL("./session-control-db.ts", source).href);
const { sessionSummaries, sessionSummaryForId } = await import(new URL("../cli/server-worker.ts", source).href);

type Request =
	| { op: "metadata"; db: string; path: string }
	| { op: "writeModel"; db: string; path: string; provider: string; modelId: string }
	| { op: "summaries" }
	| { op: "summaryForId"; sessionId: string };

const workers = new Map([["s-owned", { sessionId: "s-owned", runtimeInstanceId: "r-owned" }]]);

function probe(request: Request) {
	switch (request.op) {
		case "metadata":
			return db.readSessionMetadata(request.db, request.path) ?? null;
		case "writeModel":
			db.writeSessionModel(request.db, request.path, request.provider, request.modelId);
			return db.readSessionMetadata(request.db, request.path) ?? null;
		case "summaries":
			return sessionSummaries(workers);
		case "summaryForId":
			return sessionSummaryForId(workers, request.sessionId) ?? null;
	}
}

for await (const line of createInterface({ input: process.stdin })) {
	console.log(JSON.stringify(probe(JSON.parse(line))));
}
