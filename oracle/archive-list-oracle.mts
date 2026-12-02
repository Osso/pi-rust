import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { selectApprovedModule } from "./approved-delta.mjs";

const module = "packages/coding-agent/src/cli/server-session-admin.ts";
const root = dirname(dirname(selectApprovedModule(process.argv[2], module)));
const { handleCommand } = await import(pathToFileURL(join(root, "cli/server-command.ts")).href);
const { listVisibleSessionIdsAmong } = await import(pathToFileURL(join(root, "cli/server-worker.ts")).href);
const db = await import(pathToFileURL(join(root, "core/session-control-db.ts")).href);
const archive = await import(pathToFileURL(join(root, "core/session-archive-storage.ts")).href);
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
		case "visibleIds":
			return [...listVisibleSessionIdsAmong(
				controlDbPath,
				new Map(request.workers.map((worker) => [worker.sessionId, worker])),
				new Set(request.candidates),
			)].sort();
	}
}

for await (const line of createInterface({ input: process.stdin })) {
	console.log(JSON.stringify(await probe(JSON.parse(line))));
}
