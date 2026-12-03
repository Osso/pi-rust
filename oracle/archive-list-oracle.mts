import { mkdirSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

const source = pathToFileURL(process.argv[2]);
const { handleCommand } = await import(new URL("./server-command.ts", source).href);
const { listVisibleSessionIdsAmong } = await import(new URL("./server-worker.ts", source).href);
const db = await import(new URL("../core/session-control-db.ts", source).href);
const archive = await import(new URL("../core/session-archive-storage.ts", source).href);
const controlDbPath = db.getControlDbPath();

type Frame = Record<string, unknown>;
type Seed = {
	metadata: { sessionPath: string };
	transcript: string;
	archive: boolean;
};
type Request =
	| { op: "seed"; rows: Seed[] }
	| { op: "command"; frame: Frame }
	| { op: "metadata"; path: string }
	| { op: "activeIds" }
	| { op: "resume"; options: { archived: boolean; cwd?: string; sessionPathPrefix?: string } }
	| { op: "visibleIds"; candidates: string[]; workers: { sessionId: string; toolSession: boolean }[] };

function seed(rows: Seed[]) {
	const release = db.retainControlDbConnection(controlDbPath);
	try {
		return rows.map(({ metadata, transcript, archive: compress }) => {
			const path = metadata.sessionPath;
			mkdirSync(dirname(path), { recursive: true });
			writeFileSync(path, transcript);
			db.writeSessionMetadata(controlDbPath, metadata);
			return compress ? archive.archivePersistedSession(controlDbPath, path) : path;
		});
	} finally {
		release();
	}
}

async function command(frame: Frame) {
	const responses: Frame[] = [];
	const client = {
		send: (response: Frame) => responses.push(response),
		attachments: new Map(),
		subscriptions: new Set(),
	};
	const state = {
		workers: new Map(),
		workerExecutables: new Map(),
		serverInstanceId: "server-instance",
		revisions: { sessions: 3, questions: 4 },
		publishUpdates() {},
		allowRemoteExecution: true,
	};
	await handleCommand(frame, client, state);
	return { responses, writes: [] };
}

async function probe(request: Request) {
	switch (request.op) {
		case "seed":
			return seed(request.rows);
		case "command":
			return command(request.frame);
		case "metadata":
			return db.readSessionMetadata(controlDbPath, request.path) ?? null;
		case "activeIds":
			return db.listActiveMainSessionIds(controlDbPath).sort();
		case "resume":
			return db.listResumeSessionMetadata(controlDbPath, request.options);
		case "visibleIds": {
			const workers = new Map(request.workers.map((worker) => [
				worker.sessionId,
				{ ...worker, turn: { busy: false, since: "2026-01-01T00:00:00.000Z" } },
			]));
			return [...listVisibleSessionIdsAmong(controlDbPath, workers, new Set(request.candidates))].sort();
		}
	}
}

for await (const line of createInterface({ input: process.stdin })) {
	console.log(JSON.stringify(await probe(JSON.parse(line))));
}
