import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

const source = pathToFileURL(process.argv[2]);
const db = await import(source.href);
const { sessionSummaries, sessionSummaryForId } = await import(new URL("../cli/server-worker.ts", source).href);

type Request =
	| { op: "metadata"; db: string; path: string }
	| { op: "writeModel"; db: string; path: string; provider: string; modelId: string }
	| { op: "summaries" }
	| { op: "summaryForId"; sessionId: string };

const worker = {
	sessionId: "s-owned",
	runtimeInstanceId: "r-owned",
	turn: { busy: false, since: "2026-01-01T00:00:00.000Z" },
};
const workers = new Map([[worker.sessionId, worker]]);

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
